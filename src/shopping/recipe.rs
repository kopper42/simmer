//! Reading a recipe for "Add to list" (section 3.1).

use serde::{Deserialize, Serialize};

use super::combine::Source;
use super::food_key;
use super::units::Amount;
use crate::cooklang::{self, humanize_slug, IngredientRef};
use crate::density::is_reference;

/// A food line "Add to list" offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OfferedFood {
    /// The ingredient's occurrence in the recipe (`IngredientRef::index`).
    pub index: usize,
    pub name: String,
    pub food_key: String,
    /// The unscaled amount; `None` for "to taste" or a quantity that is not a number.
    pub base: Option<Amount>,
    /// Cooklang `=`: never scaled.
    pub fixed: bool,
    /// Cooklang `?`: offered, but unticked in the dialog.
    pub optional: bool,
    /// The ingredient's note; a quantity that is not a number ("some") comes first in it.
    pub note: Option<String>,
    /// The ingredient as written, in words ("2 cups flour"), for `item_source.raw_text`.
    pub raw_text: String,
}

impl OfferedFood {
    /// The source this line makes on a list, with the factor of its recipe there.
    pub fn source(&self, factor: f64) -> Source {
        let mut s = Source::recipe(self.base.clone(), self.fixed, factor, self.note.clone());
        s.raw_text = Some(self.raw_text.clone());
        s
    }
}

/// An ingredient that is a reference to another recipe (`@./sauces/pesto{2%tbsp}`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OfferedRecipe {
    pub index: usize,
    /// The reference as written (`./sauces/pesto`), relative to the recipe's folder.
    pub path: String,
    /// A readable name made from the path ("Pesto").
    pub name: String,
    /// The amount asked for (unscaled); `None` when there is none or it is not a number.
    pub asked: Option<Amount>,
    pub fixed: bool,
    pub optional: bool,
    pub note: Option<String>,
}

/// One line "Add to list" offers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Offered {
    Food(OfferedFood),
    Recipe(OfferedRecipe),
}

fn words_of(i: &IngredientRef) -> String {
    let q = i.quantity.as_deref().map(|q| q.trim().trim_start_matches('=').trim()).unwrap_or("");
    let u = i.unit.as_deref().map(str::trim).unwrap_or("");
    [q, u, i.name.trim()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// The lines "Add to list" offers for a parsed recipe, in recipe order. Hidden ingredients
/// (`-`) and references to an earlier ingredient (`&`, whose amount is a part of the earlier
/// one) are left out; a reference to another recipe is returned as [`Offered::Recipe`], never
/// as a food. `+` (a new ingredient) changes nothing here.
pub fn offered_lines(recipe: &cooklang::Recipe) -> Vec<Offered> {
    let mut out = vec![];
    for i in recipe.ingredients() {
        if i.modifiers.contains('-') || i.modifiers.contains('&') || i.name.trim().is_empty() {
            continue;
        }
        let optional = i.modifiers.contains('?');
        let quantity = i.quantity.as_deref().map(str::trim).filter(|q| !q.is_empty());
        let base = quantity.and_then(|q| Amount::parse(q, i.unit.as_deref()));
        let mut note = i.note.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
        if base.is_none() {
            if let Some(q) = quantity {
                // "some", "a handful": no number, but worth keeping
                let words = [q.trim_start_matches('=').trim(), i.unit.as_deref().unwrap_or("").trim()].join(" ").trim().to_string();
                note = Some(match note {
                    Some(n) => format!("{words}, {n}"),
                    None => words,
                });
            }
        }
        if is_reference(&i.name) {
            let path = i.name.trim().to_string();
            let stem = path.rsplit('/').next().unwrap_or(&path).to_string();
            out.push(Offered::Recipe(OfferedRecipe {
                index: i.index,
                name: humanize_slug(stem.strip_suffix(".cook").unwrap_or(&stem)),
                path,
                asked: base,
                fixed: i.fixed,
                optional,
                note,
            }));
            continue;
        }
        out.push(Offered::Food(OfferedFood {
            index: i.index,
            name: i.name.trim().to_string(),
            food_key: food_key(&i.name),
            base,
            fixed: i.fixed,
            optional,
            note,
            raw_text: words_of(&i),
        }));
    }
    out
}

/// [`offered_lines`] of a recipe's Cooklang text.
pub fn offered_lines_of(source: &str) -> Vec<Offered> {
    offered_lines(&cooklang::parse(source))
}
