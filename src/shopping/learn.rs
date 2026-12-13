//! Two small rules "Add to list" needs beside the merge rules: the scale factor of an expanded
//! recipe reference (section 3.1), and the check of a conversion proposed by the AI model
//! (section 5, "The AI at add time").
//!
//! # The factor of a reference ([`reference_factor`])
//!
//! `@./sauces/pesto{2%tbsp}` asks for 2 tbsp of the pesto recipe. That amount becomes a scale
//! factor only when it can be compared with what the referenced recipe makes:
//!
//! * a plain number against the recipe's numeric servings: `@./dough{2}` of a recipe with
//!   `servings: 4` is 0.5;
//! * a mass, a volume or the same count word against the recipe's yield text (`servings: Makes
//!   500 ml`, `yield: 2 cups`, `servings: 12 rolls`), through the unit table: 2 tbsp of a recipe
//!   that makes 1 cup is 0.125. A range takes its upper end on both sides.
//!
//! Anything else (no amount, a package word, a mass against a volume, no yield) cannot be
//! compared: the caller has to give the servings. Densities are never used here; a recipe is
//! not a food.
//!
//! # A proposed conversion ([`fit_conversion`])
//!
//! The model is asked "1 `from` of this food is how many `to`" for the units of a question. Its
//! answer is used only when the factor is a positive finite number below a million, both units
//! are units of the question (a mass or a volume in another unit of the same dimension is
//! converted to the question's unit through the unit table; a count may be written `piece`,
//! `count`, `each` or left empty), and the two are of different classes. The result is in the
//! question's own unit spellings, so the merge rules apply it as they apply a stored one.

use super::units::{convert_measure, unit_class, Amount, UnitClass};
use crate::cooklang::strip_yield_word;

/// The largest factor a proposed conversion may have.
pub const MAX_CONVERSION_FACTOR: f64 = 1_000_000.0;

/// What a recipe makes, read from its yield text: a number and the unit after it ("Makes 500
/// ml" is 500 ml, "2-3 cups" is 2–3 cups, "12 rolls" is 12 roll). `None` without a leading number.
pub fn yield_amount(text: &str) -> Option<Amount> {
    let t = strip_yield_word(text.trim()).trim();
    let num: String = t.chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '/' | '-' | '–' | ' ')).collect();
    let rest = t[num.len()..].trim();
    let unit = rest.split_whitespace().next().unwrap_or("").trim_end_matches([',', '.', ';']);
    let num = num.trim().trim_end_matches(['-', '–']).trim();
    if num.is_empty() {
        return None;
    }
    Amount::parse(num, Some(unit)).or_else(|| Amount::parse(num.split_whitespace().next().unwrap_or(""), Some(unit)))
}

/// The scale factor of an expanded reference: the amount asked for over what the referenced
/// recipe makes (see the module documentation), or `None` when the two cannot be compared.
/// `servings` is the referenced recipe's numeric servings, `yield_text` its servings or yield
/// text as written.
pub fn reference_factor(asked: Option<&Amount>, servings: Option<f64>, yield_text: Option<&str>) -> Option<f64> {
    let asked = asked?;
    // rounded to four significant digits: the unit table is not exact (a cup is 236.588 ml, 16
    // of its tablespoons 236.5888 ml, so 4 tbsp over 1 cup is 0.250001), and a factor a hair
    // over a whole number makes "1 cups"
    let ok = |f: f64| (f.is_finite() && f > 0.0).then(|| round_sig(f, 4));
    if asked.class() == UnitClass::Count && asked.unit.trim().is_empty() {
        if let Some(n) = servings.filter(|n| *n > 0.0) {
            return ok(asked.max / n);
        }
    }
    let y = yield_amount(yield_text?)?;
    let (ca, cy) = (asked.class(), y.class());
    if ca != cy || matches!(ca, UnitClass::Package(_)) {
        return None;
    }
    let made = if ca.is_measure() { convert_measure(y.max, &y.unit, &asked.unit)? } else { y.max };
    if made <= 0.0 {
        return None;
    }
    ok(asked.max / made)
}

/// `f` rounded to `digits` significant digits.
fn round_sig(f: f64, digits: i32) -> f64 {
    let scale = 10f64.powi(digits - 1 - f.abs().log10().floor() as i32);
    (f * scale).round() / scale
}

/// The words a count may be written with in an answer.
fn is_count_word(u: &str) -> bool {
    matches!(u.trim().to_lowercase().as_str(), "" | "piece" | "pieces" | "count" | "each" | "whole" | "item" | "items" | "pc" | "pcs")
}

/// A unit of the answer as one of the question's units, with the factor that turns an amount in
/// the answer's unit into the question's unit.
fn match_unit(answer: &str, units: &[String]) -> Option<(String, f64)> {
    let ca = if is_count_word(answer) { UnitClass::Count } else { unit_class(answer) };
    for u in units {
        let cu = unit_class(u);
        if cu != ca {
            continue;
        }
        if cu.is_measure() {
            if let Some(f) = convert_measure(1.0, answer, u) {
                return Some((u.clone(), f));
            }
            continue;
        }
        return Some((u.clone(), 1.0));
    }
    None
}

/// Check a conversion the model proposed for a question whose amounts have the units `units`
/// (as the question writes them; `""` is a count): `1 from = factor to`. Returns
/// `(from, to, factor)` in the question's units, or `None` when the answer is not usable.
pub fn fit_conversion(from: &str, to: &str, factor: f64, units: &[String]) -> Option<(String, String, f64)> {
    if !factor.is_finite() || factor <= 0.0 || factor >= MAX_CONVERSION_FACTOR {
        return None;
    }
    let (fu, ff) = match_unit(from, units)?;
    let (tu, tf) = match_unit(to, units)?;
    if unit_class(&fu) == unit_class(&tu) {
        return None;
    }
    // 1 from = factor to; with from = ff question-from units per answer unit:
    // 1 question-from = factor / ff answer-to = factor * tf / ff question-to
    let f = factor * tf / ff;
    (f.is_finite() && f > 0.0).then_some((fu, tu, f))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Option<f64>, b: f64) -> bool {
        a.is_some_and(|a| (a - b).abs() < 1e-9)
    }

    #[test]
    fn a_reference_is_scaled_by_servings_or_by_a_comparable_yield() {
        assert!(close(reference_factor(Some(&Amount::one(2.0, "")), Some(4.0), None), 0.5));
        assert!(close(reference_factor(Some(&Amount::one(2.0, "tbsp")), None, Some("Makes 1 cup")), 0.125));
        assert!(close(reference_factor(Some(&Amount::one(250.0, "ml")), None, Some("500 ml")), 0.5));
        assert!(close(reference_factor(Some(&Amount::one(6.0, "rolls")), Some(12.0), Some("12 rolls")), 0.5));
        // a range takes its upper end
        assert!(close(reference_factor(Some(&Amount::range(1.0, 2.0, "cups")), None, Some("2-4 cups")), 0.5));
        // not comparable: the caller must give servings
        assert_eq!(reference_factor(None, Some(4.0), None), None);
        assert_eq!(reference_factor(Some(&Amount::one(2.0, "tbsp")), Some(4.0), None), None);
        assert_eq!(reference_factor(Some(&Amount::one(200.0, "g")), None, Some("Makes 1 cup")), None);
        assert_eq!(reference_factor(Some(&Amount::one(1.0, "jar")), None, Some("1 jar")), None);
        assert_eq!(reference_factor(Some(&Amount::one(2.0, "")), None, Some("Serves a crowd")), None);
    }

    #[test]
    fn yield_text_is_read_after_a_yield_word() {
        assert_eq!(yield_amount("Makes 500 ml"), Some(Amount::one(500.0, "ml")));
        assert_eq!(yield_amount("2 cups, about"), Some(Amount::one(2.0, "cups")));
        assert_eq!(yield_amount("enough"), None);
    }

    #[test]
    fn a_proposed_conversion_must_use_the_questions_units() {
        let units = vec!["".to_string(), "cup".to_string()];
        assert_eq!(fit_conversion("piece", "cup", 1.0, &units), Some(("".into(), "cup".into(), 1.0)));
        assert_eq!(fit_conversion("", "cups", 0.5, &units), Some(("".into(), "cup".into(), 0.5)));
        // another volume unit is put in the question's unit
        let f = fit_conversion("piece", "ml", 240.0, &units).unwrap();
        assert_eq!((f.0.as_str(), f.1.as_str()), ("", "cup"));
        assert!((f.2 - 240.0 * convert_measure(1.0, "ml", "cup").unwrap()).abs() < 1e-9, "{f:?}");
        let g = vec!["g".to_string(), "clove".to_string()];
        assert_eq!(fit_conversion("cloves", "g", 5.0, &g), Some(("clove".into(), "g".into(), 5.0)));
        assert!((fit_conversion("clove", "kg", 0.005, &g).unwrap().2 - 5.0).abs() < 1e-9);
        // unusable
        assert_eq!(fit_conversion("piece", "cup", 0.0, &units), None);
        assert_eq!(fit_conversion("piece", "cup", f64::NAN, &units), None);
        assert_eq!(fit_conversion("piece", "cup", 2e6, &units), None);
        assert_eq!(fit_conversion("head", "cup", 1.0, &units), None);
        assert_eq!(fit_conversion("cup", "ml", 240.0, &units), None, "the same class is no conversion");
        assert_eq!(fit_conversion("piece", "g", 150.0, &units), None, "a unit the question does not have");
    }
}
