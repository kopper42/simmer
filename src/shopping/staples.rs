//! Staples (section 3.5): what is left out when a recipe is added, unless a person adds it back.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::food_key;
use crate::density::is_reference;

/// A staple: a food key, the name shown, and synonyms (names, each made into a food key the
/// same way when matched).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Staple {
    pub food_key: String,
    pub name: String,
    #[serde(default)]
    pub synonyms: Vec<String>,
}

impl Staple {
    /// A staple named `name`, its key made with [`food_key`].
    pub fn new(name: &str, synonyms: &[&str]) -> Staple {
        Staple { food_key: food_key(name), name: name.trim().to_string(), synonyms: synonyms.iter().map(|s| s.trim().to_string()).collect() }
    }

    /// True when the staple covers an ingredient with this food key: the whole key equals the
    /// staple's or a synonym's key. "kosher salt" with the synonym "salt" covers both, and
    /// neither covers "celery salt".
    pub fn covers(&self, key: &str) -> bool {
        let key = key.trim();
        !key.is_empty() && (self.food_key == key || self.synonyms.iter().any(|s| food_key(s) == key))
    }
}

/// The first staple that covers a food key.
pub fn staple_for<'a>(staples: &'a [Staple], key: &str) -> Option<&'a Staple> {
    staples.iter().find(|s| s.covers(key))
}

/// The staples a server starts with: what nearly every kitchen has and nobody wants on every
/// list. Short on purpose; the collection's own suggestions do the rest. Keys come from
/// [`food_key`], so a staple covers every name the density table files under the same entry:
/// "vegetable oil" also covers sesame, peanut and avocado oil, and "black pepper" white pepper.
pub fn default_staples() -> Vec<Staple> {
    vec![
        Staple::new("salt", &["kosher salt", "sea salt", "fine sea salt", "flaky sea salt", "table salt"]),
        Staple::new("black pepper", &["pepper", "ground black pepper", "black peppercorns", "peppercorns"]),
        Staple::new("olive oil", &["extra virgin olive oil"]),
        Staple::new("vegetable oil", &["oil", "neutral oil", "canola oil", "sunflower oil", "cooking oil"]),
        Staple::new("water", &[]),
        Staple::new("ice", &["ice cubes"]),
        Staple::new("cooking spray", &["nonstick cooking spray"]),
    ]
}

/// A suggested staple: a food the collection uses often.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StapleSuggestion {
    pub food_key: String,
    /// The name used by the most recipes.
    pub name: String,
    pub recipes: u32,
}

/// Suggest staples from the collection's ingredient usage: `(name as written, number of
/// recipes that use it)`. Names are put together by food key (their counts added, so a recipe
/// that writes the food two ways counts twice), references to other recipes are left out, and
/// so are foods a staple already covers and keys in `dismissed` (names or keys, made into food
/// keys). Only foods in at least `min_recipes` recipes; most used first, then by name; at most
/// `limit`.
pub fn suggest_staples(usage: &[(String, u32)], staples: &[Staple], dismissed: &[String], min_recipes: u32, limit: usize) -> Vec<StapleSuggestion> {
    let dismissed: Vec<String> = dismissed.iter().map(|d| food_key(d)).collect();
    let mut by_key: HashMap<String, (u32, Vec<(String, u32)>)> = HashMap::new();
    for (name, n) in usage {
        if is_reference(name) || name.trim().is_empty() {
            continue;
        }
        let key = food_key(name);
        let e = by_key.entry(key).or_default();
        e.0 += n;
        e.1.push((name.trim().to_string(), *n));
    }
    let mut out: Vec<StapleSuggestion> = by_key
        .into_iter()
        .filter(|(k, (n, _))| *n >= min_recipes.max(1) && !dismissed.contains(k) && staple_for(staples, k).is_none())
        .map(|(k, (n, names))| {
            let name = names.iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map(|x| x.0.clone()).unwrap_or_else(|| k.clone());
            StapleSuggestion { food_key: k, name, recipes: n }
        })
        .collect();
    out.sort_by(|a, b| b.recipes.cmp(&a.recipes).then_with(|| a.name.cmp(&b.name)));
    out.truncate(limit);
    out
}
