//! Amounts and units of the shopping list: reading a quantity, the class of a unit, adding
//! within one dimension, the unit a total is shown in, the display text and the shop-unit hint.
//!
//! The unit table is the one of scaling ([`crate::scale::unit_info`]); this file only adds the
//! spellings the free-text parser recognises and `unit_info` does not (`dl`, `cl`,
//! `gallon`, the German `EL`/`TL`, ...) by mapping them onto it, and sorts the words it does not
//! know into package words and other count words.

use serde::{Deserialize, Serialize};

use crate::cooklang::parse_quantity;
use crate::density;
use crate::scale::{format_qty, parse_range, unit_info};

/// Below this a difference between two amounts is rounding noise.
pub(crate) const EPS: f64 = 1e-6;

/// An amount: one number (`min == max`) or a range, and a unit as written (`""` for a bare
/// count). Never rounded: rounding happens only in the display text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Amount {
    pub min: f64,
    pub max: f64,
    pub unit: String,
}

impl Amount {
    /// One number.
    pub fn one(v: f64, unit: &str) -> Amount {
        Amount { min: v, max: v, unit: unit.trim().to_string() }
    }

    /// A range; the ends are put in order.
    pub fn range(a: f64, b: f64, unit: &str) -> Amount {
        Amount { min: a.min(b), max: a.max(b), unit: unit.trim().to_string() }
    }

    /// Read a quantity as Cooklang or the free-text parser writes it (`2`, `1 1/2`, `0,5`,
    /// `1-2`, `1 – 2`, a fixed `=1`), with its unit. `None` when there is no positive finite
    /// number (`some`, `to taste`, an empty quantity).
    pub fn parse(quantity: &str, unit: Option<&str>) -> Option<Amount> {
        let q = quantity.trim().trim_start_matches('=').trim();
        let unit = unit.unwrap_or("").trim();
        if let Some(v) = parse_quantity(q).filter(|v| v.is_finite() && *v > 0.0) {
            return Some(Amount::one(v, unit));
        }
        parse_range(q).map(|(lo, _, hi)| Amount::range(lo, hi, unit))
    }

    /// True when the two ends differ.
    pub fn is_range(&self) -> bool {
        (self.max - self.min).abs() > EPS * self.max.abs().max(1.0)
    }

    /// Both ends times `f`.
    pub fn times(&self, f: f64) -> Amount {
        Amount { min: self.min * f, max: self.max * f, unit: self.unit.clone() }
    }

    /// The class of the unit.
    pub fn class(&self) -> UnitClass {
        unit_class(&self.unit)
    }

    /// The display text: `1.5 kg`, `4–5 cloves`, `3`, `1 1/2 cups`. `estimate` rounds grams and
    /// millilitres the way weight conversion rounds an estimate (no `≈`; the caller adds it).
    pub fn text(&self, estimate: bool) -> String {
        let unit = unit_word(&self.unit, self.max);
        let n = |v: f64| number_text(v, &self.unit, estimate);
        let (lo, hi) = (n(self.min), n(self.max));
        let num = if !self.is_range() || lo == hi { hi } else { format!("{lo}–{hi}") };
        if unit.is_empty() {
            num
        } else {
            format!("{num} {unit}")
        }
    }
}

/// What kind of unit an amount has, for adding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "word")]
pub enum UnitClass {
    /// A mass of the unit table (g, kg, oz, lb, ...).
    Mass,
    /// A volume of the unit table (ml, l, tsp, tbsp, cup, pinch, ...).
    Volume,
    /// A bare count ("3 eggs"), also `each`, `piece`, `x`.
    Count,
    /// A word that counts something of its own: clove, head, bunch, sprig, slice, stick, ...
    /// Carries the normalised (lower-case, singular) word: only the same word adds.
    Word(String),
    /// A package word: can, jar, bottle, package, box, bag, ... Carries the normalised word.
    Package(String),
}

impl UnitClass {
    /// Mass or volume.
    pub fn is_measure(&self) -> bool {
        matches!(self, UnitClass::Mass | UnitClass::Volume)
    }
}

/// Package words: they say how a food is sold, not how much of it there is.
const PACKAGES: &[&str] = &[
    "can", "tin", "jar", "bottle", "package", "pkg", "packet", "pack", "box", "bag", "carton", "container", "tub", "envelope", "sachet", "tube",
    "pouch", "becher", "dose", "glas", "flasche", "packung", "paket",
];

/// Spellings the free-text parser knows that `unit_info` does not: mapped onto a unit it knows,
/// or given their own factor (`dl`, `cl`, `gallon`).
fn alias(u: &str) -> Option<(&'static str, f64)> {
    let known = |name: &str| unit_info(Some(name)).ok();
    match u {
        "gr" | "gramme" | "grammes" => known("g"),
        "kilo" | "kilos" => known("kg"),
        "tbs" | "tbl" | "tbls" | "el" => known("tbsp"),
        "tl" => known("tsp"),
        "msp" | "prise" => known("pinch"),
        "dl" => Some(("volume", 100.0)),
        "cl" => Some(("volume", 10.0)),
        "gallon" | "gallons" | "gal" => Some(("volume", 3785.41)),
        _ => None,
    }
}

/// The unit's dimension and factor (to g or ml) when it is a mass or a volume.
pub(crate) fn measure(unit: &str) -> Option<(&'static str, f64)> {
    let written = unit.trim().trim_end_matches('.');
    if matches!(written, "T" | "Ts" | "t" | "ts") {
        // case matters here: T is a tablespoon, t a teaspoon (see `unit_info`)
        return unit_info(Some(written)).ok();
    }
    let u = written.to_lowercase();
    let r = alias(&u).or_else(|| unit_info(Some(&u)).ok());
    r.filter(|(dim, _)| *dim == "mass" || *dim == "volume")
}

/// The normalised form of a unit word: lower case, each word singular.
pub(crate) fn unit_key(unit: &str) -> String {
    let u = unit.trim().trim_end_matches('.').to_lowercase();
    u.split_whitespace().map(density::singular).collect::<Vec<_>>().join(" ")
}

/// The class of a unit as written.
pub fn unit_class(unit: &str) -> UnitClass {
    if let Some((dim, _)) = measure(unit) {
        return if dim == "mass" { UnitClass::Mass } else { UnitClass::Volume };
    }
    let key = unit_key(unit);
    match key.as_str() {
        "" | "count" | "each" | "ea" | "pc" | "pcs" | "piece" | "x" | "whole" | "stück" | "stk" => UnitClass::Count,
        k if PACKAGES.contains(&k) => UnitClass::Package(key),
        _ => UnitClass::Word(key),
    }
}

/// `amount` (in `from`) in the unit `to`, when both are masses or both volumes.
pub(crate) fn convert_measure(v: f64, from: &str, to: &str) -> Option<f64> {
    let (d1, f1) = measure(from)?;
    let (d2, f2) = measure(to)?;
    (d1 == d2).then_some(v * f1 / f2)
}

/// `a` expressed in the unit of `target` when they have the same class (mass, volume, count,
/// the same word or the same package). `None` otherwise.
pub(crate) fn in_unit_of(a: &Amount, target: &str) -> Option<Amount> {
    let (ca, ct) = (a.class(), unit_class(target));
    if ca != ct {
        return None;
    }
    if ca.is_measure() {
        let f = convert_measure(1.0, &a.unit, target)?;
        return Some(Amount { min: a.min * f, max: a.max * f, unit: target.to_string() });
    }
    Some(Amount { min: a.min, max: a.max, unit: target.to_string() })
}

/// `a + b`, in the unit of `a`, when they have the same class.
pub(crate) fn add(a: &Amount, b: &Amount) -> Option<Amount> {
    let b = in_unit_of(b, &a.unit)?;
    Some(Amount { min: a.min + b.min, max: a.max + b.max, unit: a.unit.clone() })
}

/// A total in a larger unit where the smaller one makes a long number, following the
/// thresholds of scaling where it has them (`refit_units`: 12 tsp and 4 Tbsp become cups):
/// from 1000 g to kg, 1000 mg to g, 1000 ml to l, 16 oz to lb, 12 tsp or 4 Tbsp to cups. The
/// lower end decides. Never to a smaller unit.
pub fn promote(a: &Amount) -> Amount {
    let key = unit_key(&a.unit);
    let (to, at) = match key.as_str() {
        "g" | "gram" | "gr" | "gramme" => ("kg", 1000.0),
        "mg" | "milligram" => ("g", 1000.0),
        "ml" | "millilitre" | "milliliter" | "cc" => ("l", 1000.0),
        "oz" | "ounce" => ("lb", 16.0),
        "tsp" | "teaspoon" | "teaspoonful" | "tl" => ("cup", 12.0),
        "tbsp" | "tablespoon" | "tablespoonful" | "tb" | "tbs" | "tbl" | "el" => ("cup", 4.0),
        _ => return a.clone(),
    };
    if a.min + EPS < at {
        return a.clone();
    }
    match convert_measure(1.0, &a.unit, to) {
        Some(f) => Amount { min: a.min * f, max: a.max * f, unit: to.to_string() },
        None => a.clone(),
    }
}

/// Metric units shown with decimals ("1.5 kg"), not kitchen fractions ("1 1/2 cups").
fn is_metric(unit: &str) -> bool {
    matches!(unit_key(unit).as_str(), "g" | "gram" | "gr" | "gramme" | "kg" | "kilogram" | "kilo" | "mg" | "milligram" | "ml" | "millilitre" | "milliliter" | "cc" | "l" | "litre" | "liter" | "dl" | "cl")
}

/// Grams, millilitres and milligrams: whole numbers from 10, one decimal below.
fn is_small_metric(unit: &str) -> bool {
    matches!(unit_key(unit).as_str(), "g" | "gram" | "gr" | "gramme" | "mg" | "milligram" | "ml" | "millilitre" | "milliliter" | "cc")
}

/// One number for display. Kitchen units use the fractions of scaling ([`format_qty`]); metric
/// units use decimals: g, mg and ml whole from 10 and to one decimal below, kg and l to two
/// decimals. An estimate in g or ml is rounded as weight conversion rounds one
/// ([`density::round_estimate`]: to the unit below 50, to 5 from 50).
pub(crate) fn number_text(v: f64, unit: &str, estimate: bool) -> String {
    if !v.is_finite() || v <= 0.0 {
        return "0".into();
    }
    if !is_metric(unit) {
        return format_qty(v);
    }
    let r = if estimate && is_small_metric(unit) {
        density::round_estimate(v)
    } else if is_small_metric(unit) {
        if v >= 10.0 { v.round() } else { (v * 10.0).round() / 10.0 }
    } else {
        (v * 100.0).round() / 100.0
    };
    let s = format!("{r:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s.is_empty() || s == "0" {
        // a tiny amount still reads as something
        format!("{:.2}", v).trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// Unit words that take a plural ("1 cup", "2 cups"); abbreviations (g, tbsp, oz) never do.
const WORDS: &[&str] = &[
    "cup", "clove", "head", "bunch", "sprig", "stalk", "slice", "stick", "can", "jar", "bottle", "package", "packet", "box", "bag", "tin", "pinch",
    "dash", "piece", "teaspoon", "tablespoon", "pound", "ounce", "gram", "kilogram", "quart", "pint", "gallon", "handful", "sheet", "cube",
    "envelope", "carton", "container", "tub", "loaf", "fillet", "rib", "ear", "knob", "leaf", "drop", "batch", "serving", "litre", "liter",
    "millilitre", "milliliter", "sachet", "tube", "pouch", "pack", "piece", "strip", "wedge", "link", "rasher", "pod", "stem", "bulb",
];

fn plural(w: &str) -> String {
    match w {
        "leaf" => "leaves".into(),
        "loaf" => "loaves".into(),
        _ if w.ends_with("ch") || w.ends_with("sh") || w.ends_with('x') || w.ends_with('s') || w.ends_with('z') => format!("{w}es"),
        _ => format!("{w}s"),
    }
}

/// The unit as shown beside `amount`: a unit word in the singular up to 1 and in the plural
/// above ("1 cup", "1 1/2 cups", "3 cloves"); anything else as written.
pub(crate) fn unit_word(unit: &str, amount: f64) -> String {
    let u = unit.trim();
    let key = unit_key(u);
    // a lone word only: "fl oz" and other phrases stay as written
    if key.contains(' ') || !WORDS.contains(&key.as_str()) {
        return u.to_string();
    }
    if amount > 1.0 + EPS { plural(&key) } else { key }
}

/// How the shop's units are hinted beside a total (section 3.6): not at all, in metric units
/// for a total in US units, or in US units for a metric total.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HintSetting {
    Off,
    Metric,
    Us,
}

impl HintSetting {
    /// `off`, `metric` or `us` (case ignored); anything else is `None`.
    pub fn parse(s: &str) -> Option<HintSetting> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Some(HintSetting::Off),
            "metric" => Some(HintSetting::Metric),
            "us" => Some(HintSetting::Us),
            _ => None,
        }
    }
}

fn is_us(unit: &str) -> bool {
    matches!(
        unit_key(unit).as_str(),
        "oz" | "ounce" | "lb" | "pound" | "tsp" | "teaspoon" | "t" | "tbsp" | "tablespoon" | "tb" | "tbs" | "cup" | "c" | "fl oz" | "floz" | "fluid ounce" | "pint" | "pt" | "quart" | "qt" | "gallon" | "gal"
    )
}

/// Round to the nearest `step`, but never to zero.
fn step_round(v: f64, step: f64) -> f64 {
    let r = (v / step).round() * step;
    if r <= 0.0 { step } else { r }
}

/// The hint beside a total in the shop's units: "≈ 1 3/4 lb" beside 800 g with `us`, "≈ 800 g"
/// beside 1 3/4 lb with `metric`. Only within mass or within volume; `None` for counts, for
/// units already in the wanted system, for pinches and dashes, and with `off`.
///
/// US masses: ounces below one pound (to the half ounce below 4 oz, else whole), pounds from
/// there (to the quarter). US volumes: cups from a quarter cup (to the quarter), else
/// tablespoons from one (to the half), else teaspoons (to the quarter). Metric: grams or
/// millilitres to the unit below 50 and to 5 from there, kilograms and litres from 1000 to two
/// decimals.
pub fn unit_hint(total: &Amount, setting: HintSetting) -> Option<String> {
    let (dim, _) = measure(&total.unit)?;
    if matches!(unit_key(&total.unit).as_str(), "pinch" | "dash" | "msp" | "prise") {
        return None;
    }
    let (lo, hi) = (total.min, total.max);
    let (unit, f): (&str, Box<dyn Fn(f64) -> f64>) = match (setting, dim, is_us(&total.unit), is_metric(&total.unit)) {
        (HintSetting::Off, ..) => return None,
        (HintSetting::Metric, "mass", true, _) => {
            let g = convert_measure(lo, &total.unit, "g")?;
            if g >= 1000.0 { ("kg", Box::new(|v| (v / 10.0).round() / 100.0)) } else { ("g", Box::new(density::round_estimate)) }
        }
        (HintSetting::Metric, "volume", true, _) => {
            let ml = convert_measure(lo, &total.unit, "ml")?;
            if ml >= 1000.0 { ("l", Box::new(|v| (v / 10.0).round() / 100.0)) } else { ("ml", Box::new(density::round_estimate)) }
        }
        (HintSetting::Us, "mass", _, true) => {
            let oz = convert_measure(lo, &total.unit, "oz")?;
            if oz >= 16.0 {
                ("lb", Box::new(|v| step_round(v, 0.25)))
            } else if oz >= 4.0 {
                ("oz", Box::new(|v| step_round(v, 1.0)))
            } else {
                ("oz", Box::new(|v| step_round(v, 0.5)))
            }
        }
        (HintSetting::Us, "volume", _, true) => {
            let cups = convert_measure(lo, &total.unit, "cup")?;
            let tbsp = convert_measure(lo, &total.unit, "tbsp")?;
            if cups >= 0.25 - EPS {
                ("cup", Box::new(|v| step_round(v, 0.25)))
            } else if tbsp >= 1.0 - EPS {
                ("tbsp", Box::new(|v| step_round(v, 0.5)))
            } else {
                ("tsp", Box::new(|v| step_round(v, 0.25)))
            }
        }
        _ => return None,
    };
    // the hint unit's own factor: g/ml/kg/l by name, the rest from the table
    let conv = |v: f64| -> Option<f64> {
        let base = match unit {
            "kg" => convert_measure(v, &total.unit, "g"),
            "l" => convert_measure(v, &total.unit, "ml"),
            _ => convert_measure(v, &total.unit, unit),
        }?;
        Some(f(base))
    };
    let (a, b) = (conv(lo)?, conv(hi)?);
    let shown_unit = match unit {
        "kg" | "l" => unit.to_string(),
        _ => unit_word(unit, b),
    };
    let n = |v: f64| if matches!(unit, "g" | "ml" | "kg" | "l") { number_text(v, unit, false) } else { format_qty(v) };
    let num = if (a - b).abs() < EPS { n(b) } else { format!("{}–{}", n(a), n(b)) };
    Some(format!("≈ {num} {shown_unit}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_amounts() {
        assert_eq!(Amount::parse("2", Some("cups")), Some(Amount::one(2.0, "cups")));
        assert_eq!(Amount::parse("1 1/2", None), Some(Amount::one(1.5, "")));
        assert_eq!(Amount::parse("=1", Some("tsp")), Some(Amount::one(1.0, "tsp")));
        assert_eq!(Amount::parse("2-1", Some("clove")), Some(Amount::range(1.0, 2.0, "clove")));
        assert_eq!(Amount::parse("1 – 2", None), Some(Amount::range(1.0, 2.0, "")));
        assert_eq!(Amount::parse("some", None), None);
        assert_eq!(Amount::parse("0", Some("g")), None);
    }

    #[test]
    fn short_units_of_recipe_cards() {
        let t = |a: f64, from: &str, to: &str| convert_measure(a, from, to).map(|v| (v * 1000.0).round() / 1000.0);
        assert_eq!(t(1.0, "c", "tbsp"), Some(16.0));
        assert_eq!(t(1.0, "T", "tsp"), Some(3.0), "a capital T is a tablespoon");
        assert_eq!(t(3.0, "t", "tbsp"), Some(1.0), "a small t is a teaspoon");
        assert_eq!(t(1.0, "T.", "tsp"), Some(3.0));
        assert_eq!(unit_class("T"), UnitClass::Volume);
    }

    #[test]
    fn classes() {
        assert_eq!(unit_class("g"), UnitClass::Mass);
        assert_eq!(unit_class("Lbs."), UnitClass::Mass);
        assert_eq!(unit_class("cups"), UnitClass::Volume);
        assert_eq!(unit_class("c"), UnitClass::Volume);
        assert_eq!(unit_class("dl"), UnitClass::Volume);
        assert_eq!(unit_class(""), UnitClass::Count);
        assert_eq!(unit_class("pieces"), UnitClass::Count);
        assert_eq!(unit_class("cloves"), UnitClass::Word("clove".into()));
        assert_eq!(unit_class("heads"), UnitClass::Word("head".into()));
        assert_eq!(unit_class("bottle"), UnitClass::Package("bottle".into()));
        assert_eq!(unit_class("Cans"), UnitClass::Package("can".into()));
    }

    #[test]
    fn promotion_and_text() {
        assert_eq!(promote(&Amount::one(1500.0, "g")).text(false), "1.5 kg");
        assert_eq!(promote(&Amount::one(999.0, "g")).text(false), "999 g");
        assert_eq!(promote(&Amount::one(24.0, "oz")).text(false), "1 1/2 lb");
        assert_eq!(promote(&Amount::one(12.0, "tsp")).text(false), "1/4 cup");
        assert_eq!(promote(&Amount::one(8.0, "tbsp")).text(false), "1/2 cup");
        assert_eq!(promote(&Amount::one(3.0, "tbsp")).text(false), "3 tbsp");
        assert_eq!(promote(&Amount::one(1200.0, "ml")).text(false), "1.2 l");
        assert_eq!(Amount::one(1.0, "cups").text(false), "1 cup");
        assert_eq!(Amount::one(2.0, "cup").text(false), "2 cups");
        assert_eq!(Amount::range(4.0, 5.0, "clove").text(false), "4–5 cloves");
        assert_eq!(Amount::one(3.0, "").text(false), "3");
        assert_eq!(Amount::one(372.4, "g").text(true), "370 g");
        assert_eq!(Amount::one(2.5, "g").text(false), "2.5 g");
        assert_eq!(Amount::one(2.0, "fl oz").text(false), "2 fl oz");
    }

    #[test]
    fn hints() {
        assert_eq!(unit_hint(&Amount::one(800.0, "g"), HintSetting::Us).as_deref(), Some("≈ 1 3/4 lb"));
        assert_eq!(unit_hint(&Amount::one(200.0, "g"), HintSetting::Us).as_deref(), Some("≈ 7 oz"));
        assert_eq!(unit_hint(&Amount::one(1.75, "lb"), HintSetting::Metric).as_deref(), Some("≈ 795 g"));
        assert_eq!(unit_hint(&Amount::one(3.0, "lb"), HintSetting::Metric).as_deref(), Some("≈ 1.36 kg"));
        assert_eq!(unit_hint(&Amount::one(2.0, "cups"), HintSetting::Metric).as_deref(), Some("≈ 475 ml"));
        assert_eq!(unit_hint(&Amount::one(500.0, "ml"), HintSetting::Us).as_deref(), Some("≈ 2 cups"));
        assert_eq!(unit_hint(&Amount::one(30.0, "ml"), HintSetting::Us).as_deref(), Some("≈ 2 tbsp"));
        assert_eq!(unit_hint(&Amount::range(400.0, 500.0, "g"), HintSetting::Us).as_deref(), Some("≈ 14–18 oz"));
        assert_eq!(unit_hint(&Amount::one(800.0, "g"), HintSetting::Metric), None);
        assert_eq!(unit_hint(&Amount::one(2.0, "cups"), HintSetting::Us), None);
        assert_eq!(unit_hint(&Amount::one(800.0, "g"), HintSetting::Off), None);
        assert_eq!(unit_hint(&Amount::one(3.0, "cloves"), HintSetting::Us), None);
        assert_eq!(unit_hint(&Amount::one(1.0, "pinch"), HintSetting::Metric), None);
    }
}
