//! The AI model at add time (`docs/SHOPPING_LISTS.md`, section 5, "The AI at add time"; the
//! feature `[ai.features] shopping`, [`Feature::Shopping`]).
//!
//! A preview asks the model **once at most**, and only about what the rules do not know:
//!
//! * the aisle of each food that would make a new line and has no learned aisle and no rule
//!   ([`crate::shopping::aisle_for`]). An answer counts only when it is the name of one of the
//!   aisles of the list's store;
//! * a conversion for each question of kind `conversion` that has no suggestion: "1 `from` of
//!   this food is `factor` `to`", with the units of the question. An answer counts only when
//!   [`crate::shopping::fit_conversion`] accepts it (positive, finite, the question's units, two
//!   classes).
//!
//! The model's text is never shown: the preview shows the aisle (`aisle_source: "ai"`) and the
//! suggestion the merge rules make with the conversion (`suggestion.source: "ai"`), and returns
//! what was accepted as `learned`. Nothing is stored by the preview. The commit sends `learned`
//! back; the server checks it exactly as it checks a model's answer ([`validate`]) against the
//! questions it computes again, and never calls the model. A tampered `learned` either fails the
//! checks (and is dropped, which changes the digest: 409 `preview_expired`) or changes the
//! digest the token covers. At commit the conversions are stored with source `ai` (offered as a
//! suggestion next time, never applied without asking) and the aisles with source `ai`.
//!
//! **An add never waits long.** The call is skipped when the feature is switched off or not
//! configured; the client's busy answer (429) and every transport error are ignored; the call is
//! given [`SUGGEST_TIMEOUT`], after which it is dropped (which also frees the model's slot); an
//! answer that is not the JSON asked for, or whose entries fail the checks, is ignored entry by
//! entry. In every such case the preview goes on with the rules alone and says nothing is wrong.
//! The caller needs `shopping_write`, not `ai`.

use std::time::Duration;

use serde_json::Value;

use super::models::{Learned, LearnedAisle, LearnedConversion};
use super::view;
use crate::db::shopping::AisleRow;
use crate::features::Feature;
use crate::service::AppService;
use crate::shopping;

/// How long a preview waits for the model.
pub const SUGGEST_TIMEOUT: Duration = Duration::from_secs(4);

/// Most foods asked about in one call (aisles and conversions each).
pub const MAX_ASKED: usize = 40;

/// A question the model may suggest a conversion for.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConversionAsk {
    pub food_key: String,
    pub name: String,
    /// The units of the question's amounts (`""` is a count).
    pub units: Vec<String>,
}

/// What a preview would ask the model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Asks {
    /// `(food key, name)` of the foods with no known aisle.
    pub aisles: Vec<(String, String)>,
    pub conversions: Vec<ConversionAsk>,
}

impl Asks {
    pub fn is_empty(&self) -> bool {
        self.aisles.is_empty() && self.conversions.is_empty()
    }
}

/// The instructions of the call.
pub const SYSTEM: &str = "You help a household sort a shopping list. Answer with one JSON object and nothing else. \
Leave out any food you are not sure about. Never invent foods, aisles or units that were not given.";

fn unit_word(u: &str) -> &str {
    if u.trim().is_empty() {
        "piece"
    } else {
        u
    }
}

/// The question of the call.
pub fn prompt(asks: &Asks, aisle_names: &[String]) -> String {
    let mut s = String::from("Answer with this JSON shape:\n{\"aisles\": [{\"food\": \"<food as given>\", \"aisle\": \"<one of the aisles>\"}],\n \"conversions\": [{\"food\": \"<food as given>\", \"from_unit\": \"<unit>\", \"factor\": <number>, \"to_unit\": \"<unit>\"}]}\n");
    if !asks.aisles.is_empty() {
        s.push_str(&format!("\nThe aisles of the store: {}.\nWhich aisle is each of these foods sold in?\n", aisle_names.join(", ")));
        for (_, name) in asks.aisles.iter().take(MAX_ASKED) {
            s.push_str(&format!("- {name}\n"));
        }
    }
    if !asks.conversions.is_empty() {
        s.push_str("\nFor each food, how many of the second unit is 1 of the first unit? \"piece\" is one whole item as sold. Use only the units given.\n");
        for c in asks.conversions.iter().take(MAX_ASKED) {
            let units: Vec<&str> = c.units.iter().map(|u| unit_word(u)).collect();
            s.push_str(&format!("- {}: {}\n", c.name, units.join(", ")));
        }
    }
    s
}

/// The food of an answer: by its name as asked or by its food key.
fn food_of<'a>(food: &str, foods: impl Iterator<Item = (&'a str, &'a str)>) -> Option<String> {
    let f = food.trim();
    let key = shopping::food_key(f);
    for (k, name) in foods {
        if name.eq_ignore_ascii_case(f) || k == key {
            return Some(k.to_string());
        }
    }
    None
}

/// Read a model's answer into what it proposed (not yet checked; see [`validate`]).
pub fn parse_answer(asks: &Asks, v: &Value) -> Learned {
    let mut out = Learned::default();
    let aisle_foods = || asks.aisles.iter().map(|(k, n)| (k.as_str(), n.as_str()));
    match v.get("aisles") {
        Some(Value::Array(a)) => {
            for e in a {
                let (Some(food), Some(aisle)) = (e.get("food").and_then(Value::as_str), e.get("aisle").and_then(Value::as_str)) else { continue };
                if let Some(k) = food_of(food, aisle_foods()) {
                    out.aisles.push(LearnedAisle { food_key: k, aisle: aisle.trim().to_string() });
                }
            }
        }
        // {"leek": "Produce"} is understood too
        Some(Value::Object(m)) => {
            for (food, aisle) in m {
                if let (Some(k), Some(a)) = (food_of(food, aisle_foods()), aisle.as_str()) {
                    out.aisles.push(LearnedAisle { food_key: k, aisle: a.trim().to_string() });
                }
            }
        }
        _ => {}
    }
    if let Some(Value::Array(a)) = v.get("conversions") {
        for e in a {
            let food = e.get("food").and_then(Value::as_str).unwrap_or("");
            let Some(k) = food_of(food, asks.conversions.iter().map(|c| (c.food_key.as_str(), c.name.as_str()))) else { continue };
            let from = e.get("from_unit").and_then(Value::as_str).unwrap_or("");
            let to = e.get("to_unit").and_then(Value::as_str).unwrap_or("");
            let factor = match e.get("factor") {
                Some(Value::Number(n)) => n.as_f64(),
                Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
                _ => None,
            };
            let Some(factor) = factor else { continue };
            out.conversions.push(LearnedConversion { food_key: k, from_unit: from.to_string(), to_unit: to.to_string(), factor });
        }
    }
    out
}

/// Keep what may be used of a proposal, as the model's answer or as a commit's `learned`: an
/// aisle of a food asked about that names an aisle of the store (in the store's spelling), a
/// conversion of a food asked about that fits its question's units. The first of each food (and
/// each food and pair of units) counts.
pub fn validate(asks: &Asks, aisles: &[AisleRow], proposed: &Learned) -> Learned {
    let mut out = Learned::default();
    for a in &proposed.aisles {
        if !asks.aisles.iter().any(|(k, _)| *k == a.food_key) || out.aisles.iter().any(|x| x.food_key == a.food_key) {
            continue;
        }
        if let Some(found) = view::aisle_named(aisles, &a.aisle) {
            out.aisles.push(LearnedAisle { food_key: a.food_key.clone(), aisle: found.name.clone() });
        }
    }
    for c in &proposed.conversions {
        let Some(ask) = asks.conversions.iter().find(|x| x.food_key == c.food_key) else { continue };
        let Some((from, to, factor)) = shopping::fit_conversion(&c.from_unit, &c.to_unit, c.factor, &ask.units) else { continue };
        if out.conversions.iter().any(|x| x.food_key == c.food_key && x.from_unit == from && x.to_unit == to) {
            continue;
        }
        out.conversions.push(LearnedConversion { food_key: c.food_key.clone(), from_unit: from, to_unit: to, factor });
    }
    out
}

impl AppService {
    /// Ask the model (see the module documentation). Never fails: an empty proposal when the
    /// feature is not available, the model is busy, slow or unreachable, or its answer is not
    /// usable.
    pub(super) async fn shopping_suggest(&self, asks: &Asks, aisles: &[AisleRow]) -> Learned {
        if asks.is_empty() || !matches!(self.feature_ready(Feature::Shopping), Ok(true)) {
            return Learned::default();
        }
        let names: Vec<String> = aisles.iter().map(|a| a.name.clone()).collect();
        let user = prompt(asks, &names);
        match tokio::time::timeout(SUGGEST_TIMEOUT, self.llm.chat_json(SYSTEM, &user)).await {
            Ok(Ok(Ok(v))) => parse_answer(asks, &v),
            Ok(Ok(Err(why))) => {
                tracing::info!(reason = %why, "the shopping suggestion was not JSON; going on with the rules alone");
                Learned::default()
            }
            Ok(Err(e)) => {
                tracing::info!(error = %e, "no shopping suggestion; going on with the rules alone");
                Learned::default()
            }
            Err(_) => {
                tracing::info!(secs = SUGGEST_TIMEOUT.as_secs(), "the shopping suggestion took too long; going on with the rules alone");
                Learned::default()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    fn aisles() -> Vec<AisleRow> {
        let store = Uuid::new_v4();
        ["Produce", "Spices", "Other"].iter().enumerate().map(|(i, n)| AisleRow { id: Uuid::new_v4(), store_id: store, name: n.to_string(), position: i as i64 }).collect()
    }

    fn asks() -> Asks {
        Asks {
            aisles: vec![("sumac".into(), "sumac".into()), ("yuzu".into(), "yuzu".into())],
            conversions: vec![ConversionAsk { food_key: "onion".into(), name: "onions".into(), units: vec!["".into(), "cup".into()] }],
        }
    }

    #[test]
    fn an_answer_is_read_and_checked() {
        let v = json!({
            "aisles": [{"food": "Sumac", "aisle": "spices"}, {"food": "yuzu", "aisle": "Exotic fruit"}, {"food": "bread", "aisle": "Produce"}],
            "conversions": [{"food": "onions", "from_unit": "piece", "factor": 1, "to_unit": "cup"}, {"food": "onions", "from_unit": "piece", "factor": -1, "to_unit": "cup"}]
        });
        let got = validate(&asks(), &aisles(), &parse_answer(&asks(), &v));
        assert_eq!(got.aisles, vec![LearnedAisle { food_key: "sumac".into(), aisle: "Spices".into() }], "a store aisle only, in its spelling; foods not asked about are dropped");
        assert_eq!(got.conversions, vec![LearnedConversion { food_key: "onion".into(), from_unit: "".into(), to_unit: "cup".into(), factor: 1.0 }]);
        // an object form of the aisles is understood; garbage is nothing
        let got = validate(&asks(), &aisles(), &parse_answer(&asks(), &json!({"aisles": {"yuzu": "Produce"}})));
        assert_eq!(got.aisles.len(), 1);
        assert_eq!(parse_answer(&asks(), &json!("nonsense")), Learned::default());
        assert_eq!(parse_answer(&asks(), &json!({"aisles": [1, 2], "conversions": [{"food": "onions"}]})), Learned::default());
    }

    #[test]
    fn the_prompt_names_the_aisles_foods_and_units() {
        let p = prompt(&asks(), &["Produce".into(), "Spices".into()]);
        assert!(p.contains("Produce, Spices") && p.contains("- sumac") && p.contains("- onions: piece, cup"), "{p}");
    }
}
