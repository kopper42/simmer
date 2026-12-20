//! The AI model at add time (`docs/SHOPPING_LISTS.md`, section 5, "The AI at add time"; the
//! feature `[ai.features] shopping`, [`Feature::Shopping`]).
//!
//! A preview asks the model about what the rules do not know, and only what it has not been
//! asked before (see "What the server remembers" below):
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
//! what was accepted as `learned`. The preview stores nothing in the database. The commit sends
//! `learned` back; the server checks it exactly as it checks a model's answer ([`validate`]) against the
//! questions it computes again, and never calls the model. A tampered `learned` either fails the
//! checks (and is dropped, which changes the digest: 409 `preview_expired`) or changes the
//! digest the token covers. At commit the conversions are stored with source `ai` (offered as a
//! suggestion next time, never applied without asking) and the aisles with source `ai`.
//!
//! # What the server remembers
//!
//! [`SuggestCache`] (one per server process, shared by every clone of the service, gone at a
//! restart) keeps the model's checked answers: an aisle per store ([`store_key`]: its id and its
//! aisle names, so a renamed aisle asks again) and food key, a conversion per food key and the
//! question's units (sorted). What the model said is kept [`KEEP_KNOWN`]; "the model did not
//! know" (asked, nothing usable for that food, or an answer that is not JSON) is kept
//! [`KEEP_UNKNOWN`]. At most [`MAX_KEPT`] of each. A preview takes what is remembered, asks only
//! about the rest, and returns both in `learned`, in the order of the questions, exactly as if
//! the model had just said them. With everything remembered there is no call. The commit never
//! looks at this memory.
//!
//! # An add never waits long
//!
//! The call is skipped when the feature is switched off or not configured. It runs in a task of
//! its own, limited to [`SUGGEST_LIMIT`] (then dropped, which frees the model's slot), holding no
//! database connection; it writes its answer into the memory when it ends. The preview that
//! started it waits [`SUGGEST_WAIT`] at most; when the answer is not there by then, the preview
//! goes on with the rules and the memory and says `suggesting: true`, and a later preview finds
//! the answer remembered. One call runs at a time: a preview that finds one running does not
//! start another and does not wait (`suggesting: true` when something it needs is not
//! remembered). After a call that failed (a transport error, an error status of the model, or
//! the limit; not the busy answer of the server's own model slot) no call is made for
//! [`SUGGEST_BACKOFF`], and `suggesting` is false meanwhile. An answer that is not the JSON asked
//! for, or whose entries fail the checks, is ignored entry by entry. In every such case the
//! preview goes on without an error. The caller needs `shopping_write`, not `ai`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::models::{Learned, LearnedAisle, LearnedConversion};
use super::view;
use crate::db::shopping::AisleRow;
use crate::error::AppError;
use crate::features::Feature;
use crate::llm::LlmClient;
use crate::service::AppService;
use crate::shopping;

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

// ----- what the server remembers of the model's answers --------------------------------------

/// How long a preview waits for the model before it goes on without it (the call goes on).
pub const SUGGEST_WAIT: Duration = Duration::from_secs(2);

/// How long the call itself may take; then it is dropped, which frees the model's slot.
pub const SUGGEST_LIMIT: Duration = Duration::from_secs(30);

/// After a call that failed (the model could not be reached, answered with an error, or took
/// longer than [`SUGGEST_LIMIT`]), how long no preview calls the model.
pub const SUGGEST_BACKOFF: Duration = Duration::from_secs(60);

/// How long an answer the model gave (an aisle, accepted conversions) is remembered.
pub const KEEP_KNOWN: Duration = Duration::from_secs(24 * 60 * 60);

/// How long "the model did not know" is remembered for a food it was asked about.
pub const KEEP_UNKNOWN: Duration = Duration::from_secs(60 * 60);

/// Most answers remembered, aisles and conversions each. When full, the expired ones go; when
/// that is not enough, everything goes.
pub const MAX_KEPT: usize = 4000;

/// The waits of [`SuggestCache`]: [`SUGGEST_WAIT`], [`SUGGEST_LIMIT`] and [`SUGGEST_BACKOFF`]
/// unless a test sets others ([`SuggestCache::set_times`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SuggestTimes {
    pub wait: Duration,
    pub limit: Duration,
    pub backoff: Duration,
}

impl Default for SuggestTimes {
    fn default() -> Self {
        SuggestTimes { wait: SUGGEST_WAIT, limit: SUGGEST_LIMIT, backoff: SUGGEST_BACKOFF }
    }
}

struct Kept<T> {
    value: T,
    until: Instant,
}

/// Aisle answers: (store key, food key) → the aisle's name, or `None` when the model did not
/// know. Conversion answers: (food key, the question's units sorted) → the accepted
/// conversions (empty when the model did not know).
#[derive(Default)]
struct Memory {
    aisles: HashMap<(String, String), Kept<Option<String>>>,
    conversions: HashMap<(String, Vec<String>), Kept<Vec<LearnedConversion>>>,
    in_flight: bool,
    resting_until: Option<Instant>,
    times: Option<SuggestTimes>,
}

/// What the model said at add time, in memory, for the life of the server process (shared by
/// every clone of the service; see the module documentation). It also holds whether a call is
/// in flight and the back-off after a failed one.
#[derive(Default)]
pub struct SuggestCache {
    memory: Mutex<Memory>,
}

impl std::fmt::Debug for SuggestCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SuggestCache").finish_non_exhaustive()
    }
}

/// What a preview may do about the model now.
enum Begin {
    /// Call it; the call holds the in-flight mark until it ends.
    Start(Flight),
    /// Another preview's call is running.
    InFlight,
    /// A call failed a short while ago.
    Resting,
}

/// The in-flight mark of one call: released when dropped, however the call ends.
struct Flight(Arc<SuggestCache>);

impl Drop for Flight {
    fn drop(&mut self) {
        self.0.lock().in_flight = false;
    }
}

fn kept_insert<K: std::hash::Hash + Eq, T>(map: &mut HashMap<K, Kept<T>>, key: K, value: T, keep: Duration) {
    let now = Instant::now();
    if map.len() >= MAX_KEPT && !map.contains_key(&key) {
        map.retain(|_, v| v.until > now);
        if map.len() >= MAX_KEPT {
            map.clear();
        }
    }
    map.insert(key, Kept { value, until: now + keep });
}

/// The key of a store's aisles: its id and its aisle names, so a renamed, added or removed
/// aisle asks again.
fn store_key(aisles: &[AisleRow]) -> String {
    let mut names: Vec<&str> = aisles.iter().map(|a| a.name.as_str()).collect();
    names.sort_unstable();
    let store = aisles.first().map(|a| a.store_id.to_string()).unwrap_or_default();
    format!("{store}\u{1f}{}", names.join("\u{1f}"))
}

/// The units of a conversion question as a key: sorted, each once.
fn units_key(units: &[String]) -> Vec<String> {
    let mut u = units.to_vec();
    u.sort();
    u.dedup();
    u
}

impl SuggestCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The waits in force.
    pub fn times(&self) -> SuggestTimes {
        self.lock().times.unwrap_or_default()
    }

    /// Other waits (for tests: a short wait, limit and back-off).
    pub fn set_times(&self, times: SuggestTimes) {
        self.lock().times = Some(times);
    }

    /// Whether a call is running now.
    pub fn in_flight(&self) -> bool {
        self.lock().in_flight
    }

    /// Forget every answer and the back-off.
    pub fn clear(&self) {
        let mut m = self.lock();
        m.aisles.clear();
        m.conversions.clear();
        m.resting_until = None;
    }

    /// What is remembered for `asks` (unchecked; the caller checks it), and what is not.
    fn lookup(&self, store: &str, asks: &Asks) -> (Learned, Asks) {
        let now = Instant::now();
        let m = self.lock();
        let mut found = Learned::default();
        let mut rest = Asks::default();
        for (food, name) in &asks.aisles {
            match m.aisles.get(&(store.to_string(), food.clone())).filter(|k| k.until > now) {
                Some(k) => {
                    if let Some(a) = &k.value {
                        found.aisles.push(LearnedAisle { food_key: food.clone(), aisle: a.clone() });
                    }
                }
                None => rest.aisles.push((food.clone(), name.clone())),
            }
        }
        for c in &asks.conversions {
            match m.conversions.get(&(c.food_key.clone(), units_key(&c.units))).filter(|k| k.until > now) {
                Some(k) => found.conversions.extend(k.value.iter().cloned()),
                None => rest.conversions.push(c.clone()),
            }
        }
        (found, rest)
    }

    /// Remember the model's checked answer `got` to `asked`: a food asked about and not in
    /// `got` is remembered as not known.
    fn remember(&self, store: &str, asked: &Asks, got: &Learned) {
        let mut m = self.lock();
        for (food, _) in &asked.aisles {
            let a = got.aisles.iter().find(|a| &a.food_key == food).map(|a| a.aisle.clone());
            let keep = if a.is_some() { KEEP_KNOWN } else { KEEP_UNKNOWN };
            kept_insert(&mut m.aisles, (store.to_string(), food.clone()), a, keep);
        }
        for c in &asked.conversions {
            let v: Vec<LearnedConversion> = got.conversions.iter().filter(|x| x.food_key == c.food_key).cloned().collect();
            let keep = if v.is_empty() { KEEP_UNKNOWN } else { KEEP_KNOWN };
            kept_insert(&mut m.conversions, (c.food_key.clone(), units_key(&c.units)), v, keep);
        }
    }

    fn begin(self: &Arc<Self>) -> Begin {
        let mut m = self.lock();
        if m.in_flight {
            return Begin::InFlight;
        }
        if m.resting_until.is_some_and(|t| t > Instant::now()) {
            return Begin::Resting;
        }
        m.resting_until = None;
        m.in_flight = true;
        Begin::Start(Flight(self.clone()))
    }

    fn failed(&self) {
        let mut m = self.lock();
        let backoff = m.times.unwrap_or_default().backoff;
        m.resting_until = Some(Instant::now() + backoff);
    }
}

impl Asks {
    /// The first [`MAX_ASKED`] of each kind: what one call asks.
    fn first_asked(mut self) -> Asks {
        self.aisles.truncate(MAX_ASKED);
        self.conversions.truncate(MAX_ASKED);
        self
    }
}

/// `found` checked against `asks`, in the order of the questions (so the same answers give the
/// same `learned`, whether they came from the model now or from memory).
fn in_order(asks: &Asks, aisles: &[AisleRow], found: &Learned) -> Learned {
    let mut ordered = Learned::default();
    for (food, _) in &asks.aisles {
        if let Some(a) = found.aisles.iter().find(|a| &a.food_key == food) {
            ordered.aisles.push(a.clone());
        }
    }
    for c in &asks.conversions {
        ordered.conversions.extend(found.conversions.iter().filter(|x| x.food_key == c.food_key).cloned());
    }
    validate(asks, aisles, &ordered)
}

/// What the model knows for a preview.
#[derive(Debug, Default)]
pub(super) struct Suggested {
    /// Checked, in the order of the questions.
    pub learned: Learned,
    /// A call that may still answer some of the questions is running.
    pub suggesting: bool,
}

/// One call, in a task of its own: its checked answer goes to memory and back to the preview
/// that started it, if that one still waits.
async fn ask_model(llm: Arc<LlmClient>, memo: Arc<SuggestCache>, flight: Flight, store: String, asks: Asks, aisles: Vec<AisleRow>, limit: Duration) -> Learned {
    let _flight = flight;
    let names: Vec<String> = aisles.iter().map(|a| a.name.clone()).collect();
    let user = prompt(&asks, &names);
    match tokio::time::timeout(limit, llm.chat_json(SYSTEM, &user)).await {
        Ok(Ok(Ok(v))) => {
            let got = validate(&asks, &aisles, &parse_answer(&asks, &v));
            memo.remember(&store, &asks, &got);
            got
        }
        Ok(Ok(Err(why))) => {
            tracing::info!(reason = %why, "the shopping suggestion was not JSON; going on with the rules alone");
            memo.remember(&store, &asks, &Learned::default());
            Learned::default()
        }
        Ok(Err(AppError::Busy(_))) => {
            tracing::info!("the model is busy; no shopping suggestion this time");
            Learned::default()
        }
        Ok(Err(e)) => {
            tracing::info!(error = %e, "no shopping suggestion; going on with the rules alone");
            memo.failed();
            Learned::default()
        }
        Err(_) => {
            tracing::info!(secs = limit.as_secs(), "the shopping suggestion took too long; going on with the rules alone");
            memo.failed();
            Learned::default()
        }
    }
}

impl AppService {
    /// What the model knows about `asks` (see the module documentation): remembered answers,
    /// and a call about the rest when one may be made. Never fails: nothing when the feature
    /// is not available or the model is busy, slow, resting or unusable.
    pub(super) async fn shopping_suggest(&self, asks: &Asks, aisles: &[AisleRow]) -> Suggested {
        if asks.is_empty() || !matches!(self.feature_ready(Feature::Shopping), Ok(true)) {
            return Suggested::default();
        }
        let memo = self.shopping_suggestions.clone();
        let store = store_key(aisles);
        let (mut found, rest) = memo.lookup(&store, asks);
        let mut suggesting = false;
        if !rest.is_empty() {
            match memo.begin() {
                Begin::InFlight => suggesting = true,
                Begin::Resting => {}
                Begin::Start(flight) => {
                    let times = memo.times();
                    let call = ask_model(self.llm.clone(), memo.clone(), flight, store, rest.first_asked(), aisles.to_vec(), times.limit);
                    match tokio::time::timeout(times.wait, tokio::spawn(call)).await {
                        Ok(Ok(got)) => {
                            found.aisles.extend(got.aisles);
                            found.conversions.extend(got.conversions);
                        }
                        Ok(Err(e)) => tracing::warn!(error = %e, "the shopping suggestion stopped"),
                        Err(_) => suggesting = true,
                    }
                }
            }
        }
        Suggested { learned: in_order(asks, aisles, &found), suggesting }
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
    fn memory_answers_by_store_food_and_units() {
        let memo = SuggestCache::default();
        let (rows, a) = (aisles(), asks());
        let store = store_key(&rows);
        let (found, rest) = memo.lookup(&store, &a);
        assert_eq!((found, rest.clone()), (Learned::default(), a.clone()), "nothing remembered yet");
        let got = Learned {
            aisles: vec![LearnedAisle { food_key: "sumac".into(), aisle: "Spices".into() }],
            conversions: vec![LearnedConversion { food_key: "onion".into(), from_unit: "".into(), to_unit: "cup".into(), factor: 1.0 }],
        };
        memo.remember(&store, &a, &got);
        let (found, rest) = memo.lookup(&store, &a);
        assert!(rest.is_empty(), "yuzu is remembered as not known: {rest:?}");
        assert_eq!(in_order(&a, &rows, &found), got);
        // the units in another order are the same question; other units are not
        let mut b = a.clone();
        b.conversions[0].units = vec!["cup".into(), "".into()];
        assert!(memo.lookup(&store, &b).1.conversions.is_empty());
        b.conversions[0].units = vec!["".into(), "g".into()];
        assert_eq!(memo.lookup(&store, &b).1.conversions.len(), 1);
        // a renamed aisle is another store key
        let mut renamed = rows.clone();
        renamed[1].name = "Herbs".into();
        assert_eq!(memo.lookup(&store_key(&renamed), &a).1.aisles.len(), 2);
        memo.clear();
        assert_eq!(memo.lookup(&store, &a).1, a);
    }

    #[test]
    fn the_prompt_names_the_aisles_foods_and_units() {
        let p = prompt(&asks(), &["Produce".into(), "Spices".into()]);
        assert!(p.contains("Produce, Spices") && p.contains("- sumac") && p.contains("- onions: piece, cup"), "{p}");
    }
}
