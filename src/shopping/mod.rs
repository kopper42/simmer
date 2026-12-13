//! Shopping lists: the rules about amounts and foods. Pure code: no database, no network, no
//! async. The service stores lists, items and sources and calls these functions; everything it
//! knows about a food (densities, conversions, confirmations) it passes in. The design is
//! `docs/SHOPPING_LISTS.md`; the section numbers below are its sections.
//!
//! # The same food ([`food_key`], section 4.2)
//!
//! Merging, staples, aisles and conversions all use one key: the words of the name as weight
//! conversion reads them ([`crate::density::words`]: lower case, accents folded, each word
//! singular) without its preparation, size and quality words ([`crate::density::IGNORABLE`]);
//! if nothing is left, the trimmed lower-cased name. One word list serves weights and lists.
//!
//! What follows from that, and is meant:
//!
//! * "Onions, chopped" and "onion" are one food ("onion"); "large eggs" and "eggs" are one
//!   food ("egg").
//! * A word that changes the food is kept: "almond flour" is not "flour", "brown sugar" is not
//!   "sugar", "celery salt" is not "salt", "red onion" is not "onion".
//! * The density table's aliases do NOT make one food. The table groups names that weigh the
//!   same per cup (chicken and beef stock, red and white wine, the cooking oils), and a shop
//!   sells those apart. The density of a food is still found by its name
//!   ([`crate::density::resolve`]), so "chicken stock" is weighed as stock.
//! * "hot", "cold", "warm" and "raw" are ignored by the weight matcher but can name another
//!   product, so they stay in the key ("hot sauce" is not "sauce") unless the rest of the name
//!   is a food the density table knows ("cold butter" is butter, "hot water" is water).
//!
//! # Reading a recipe ([`offered_lines`], section 3.1)
//!
//! Every ingredient occurrence of the parsed recipe, in order, becomes a line "Add to list"
//! offers: name, food key, the **unscaled** amount (a range keeps both ends; a quantity that is
//! not a number has no amount and its words go into the note), `fixed` for Cooklang `=`,
//! `optional` for `?` (offered unticked), and the note. Hidden ingredients (`-`) and
//! references to an earlier ingredient (`&`, which use part of it) are left out. An ingredient
//! that names another recipe (`@./sauces/pesto{2%tbsp}`) is offered as a recipe, with its path
//! and the amount asked, never as a food.
//!
//! # Free text ([`parse_free_text`], [`split_pasted`], sections 3.2 and 6.3)
//!
//! A typed or pulled line is read by the drafts' ingredient-line parser. When it reads as an
//! amount and a food ("2 lemons", "500 g flour") it has an amount; otherwise ("paper towels",
//! "2x AA batteries", "salt") it keeps the text exactly as typed and has none. A number that
//! runs into a word other than a unit ("2x", "3rd") is not an amount.
//!
//! # Sources and the line they make ([`combine`], sections 4.1 and 4.3)
//!
//! A line has sources. Each has an unscaled base amount, a `fixed` flag, the scale factor of
//! its recipe on the list (1 when added by hand), a note and the raw text. Its share is
//! base × factor (fixed: the base), computed from the base every time, never from an earlier
//! result. The shares of one food are then put together:
//!
//! 1. **The same class adds.** Masses add with masses and volumes with volumes through the unit
//!    table of scaling; the total is in the unit of the first source. Counts add with counts
//!    ("2 onions + 1 onion"), and a count word with the same word ("3 cloves + 2 cloves"; head,
//!    bunch, sprig, slice, ...), as do package words with the same word ("1 can + 2 cans"). A
//!    range plus a number stays a range ("1–2 cloves + 3 cloves" is 4–5 cloves).
//! 2. **Volume and mass** of the food add through its density into grams, marked as an
//!    estimate (≈). Without asking when the density comes from the built-in table or an
//!    administrator's cache entry, or from an AI cache entry a person has accepted
//!    (`density_confirmed`). An AI density nobody has accepted keeps the two apart and asks, with
//!    the gram total as the suggestion. With no density, or a cache entry saying the food is not
//!    weighed by volume, they are kept apart and nothing is asked. Lists never start a density
//!    lookup of their own.
//! 3. **Counts and count words against anything else** ("2 onions + 1 cup chopped onion",
//!    "3 onions + 200 g", "16 g garlic + 3 cloves + 1 head") are never added silently. A stored
//!    conversion (`food_conversion`: 1 from-unit = factor to-units) a person confirmed (`user`)
//!    is applied without asking and makes an estimate; one from the AI is only the suggestion.
//!    A conversion is used as stored first (its to-unit is the unit the result is wanted in),
//!    the other way round only when nothing fits as stored. Without a confirmed conversion the
//!    amounts are kept apart and the line asks, with a suggestion when an AI conversion fits.
//! 4. **Package words** (bottle, can, jar, package, ...) against a volume, a mass, a count or
//!    another package word are kept apart and nothing is asked ("2 cups BBQ sauce + 1 bottle").
//! 5. A source with no amount: from a recipe it is "to taste", noted beside the total
//!    ("1 tsp salt (and to taste)"); added by hand, the line shows its text as typed when nothing
//!    else has an amount.
//! 6. Notes are kept, each once ("chopped", "sliced").
//!
//! Same-class sums come first, then merges across classes, pair by pair in source order, until
//! none applies. What is left is one total or several groups, shown joined by " + "
//! ("2 + 1 cup onions (chopped)"), with the reasons they were kept apart ([`ApartReason`]).
//! A line asks ([`Question`]) when a reason is an unaccepted AI density or a missing
//! conversion; the suggestion is the result with the AI's density and conversions allowed,
//! offered when it leaves fewer groups. An answer ([`apply_answer`]) takes the suggestion
//! (its confirmations are to be stored, so the same merge happens without asking next time),
//! keeps the amounts apart, or gives a text that becomes the line's `override_text`.
//!
//! # Display
//!
//! Totals are shown in a larger unit where the smaller one makes a long number, following the
//! thresholds of scaling: 1000 g is 1 kg, 1000 ml 1 l, 16 oz 1 lb, 12 tsp or 4 Tbsp a quarter
//! cup and up; never to a smaller unit. Kitchen units use the fractions of scaling
//! ([`crate::scale::format_qty`]: "1 1/2 cups"); metric units use decimals ("1.5 kg", "250 g").
//! An estimate in grams is rounded as weight conversion rounds one (to the gram below 50, to 5
//! from 50). Unit words take a plural above one ("1 cup", "2 cups"). Nothing rounded is ever
//! stored as a base: rounding happens only in text.
//!
//! # Ticked lines ([`ticked_state`], section 4.4)
//!
//! A ticked line means "bought". What it said then ([`Bought`]) is compared with what its
//! sources need now: more needed gives the amount of an extra unticked line; less gives
//! "bought 4 cups, now needed 3 cups"; no source left gives "no longer needed"; amounts that
//! cannot be compared (another dimension with no usable density, groups kept apart) are shown
//! side by side.
//!
//! # References and proposed conversions ([`reference_factor`], [`fit_conversion`])
//!
//! The scale factor of an expanded recipe reference, and the check of a conversion the AI model
//! proposed at add time; see `learn.rs`.
//!
//! # Staples, aisles, hints, text
//!
//! A staple ([`Staple`]) covers an ingredient whose whole food key is the staple's or one of
//! its synonyms' (section 3.5). [`aisle_for`] guesses an aisle from a built-in table and word
//! rules. [`unit_hint`] gives the shop-unit hint within mass or within volume (section 3.6).
//! [`list_text`] and [`item_title`] are the text of a list for copy and print and an item's
//! title for a destination.

mod aisles;
mod combine;
mod free_text;
mod learn;
mod recipe;
mod staples;
mod text;
mod ticked;
mod units;

pub use aisles::{aisle_for, DEFAULT_AISLES, FOODS as AISLE_FOODS, LAST_WORD as AISLE_LAST_WORD};
pub use combine::{
    apply_answer, combine, Answer, Answered, ApartReason, Confirm, Conversion, ConversionSource, DensityOrigin, FoodDensity, FoodKnowledge,
    Group, LineAmount, Question, QuestionKind, Source, SourceKind, Suggestion,
};
pub use free_text::{parse_free_text, split_pasted, FreeText};
pub use learn::{fit_conversion, reference_factor, yield_amount, MAX_CONVERSION_FACTOR};
pub use recipe::{offered_lines, offered_lines_of, Offered, OfferedFood, OfferedRecipe};
pub use staples::{default_staples, staple_for, suggest_staples, Staple, StapleSuggestion};
pub use text::{item_title, list_text, TextLine, MAX_TITLE_CHARS};
pub use ticked::{ticked_state, Bought, TickedState};
pub use units::{promote, unit_class, unit_hint, Amount, HintSetting, UnitClass};

use crate::density;

/// Words the density matcher ignores that can name another product ("hot sauce", "cold brew"):
/// they stay in the key unless the rest of the name is a food the density table knows ("cold
/// butter" is butter, "hot water" is water).
const PRODUCT_WORDS: &[&str] = &["hot", "cold", "warm", "raw"];

/// The key that says two names are the same food; see the module documentation.
pub fn food_key(name: &str) -> String {
    let words = density::words(name);
    let plain: Vec<&str> = words.iter().map(String::as_str).filter(|w| !density::IGNORABLE.contains(w)).collect();
    let has_product_word = words.iter().any(|w| PRODUCT_WORDS.contains(&w.as_str()));
    let k = if has_product_word && density::lookup(&plain.join(" ")).is_none() {
        words
            .iter()
            .map(String::as_str)
            .filter(|w| PRODUCT_WORDS.contains(w) || !density::IGNORABLE.contains(w))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        plain.join(" ")
    };
    if !k.is_empty() {
        return k;
    }
    name.trim().to_lowercase()
}

#[cfg(test)]
mod tests;
