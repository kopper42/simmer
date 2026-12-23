//! Scale a recipe by a factor, to a number of servings, or to an amount of one ingredient the
//! cook actually has.
//!
//! # Targets
//!
//! A request names exactly one target (see [`resolve_target`]):
//!
//! * `factor`: the linear factor itself (finite, [`MIN_FACTOR`] to [`MAX_FACTOR`]);
//! * `servings`: wanted servings divided by the recipe's numeric servings (the number the
//!   index derives from the front matter, `Derived::servings`); the result must be in the same range;
//! * the ingredient form (`ingredient`/`occurrence` + `quantity`): `have / anchor` after unit
//!   conversion.
//!
//! Every target resolves to one linear factor; everything after that is the same. A request
//! that only asks for weights (`weights`, see [`crate::density`]) and names no target is factor 1.
//! Weight conversion runs on the finished scale result, after the factors.
//!
//! Linear scaling uses that single factor. Ranges (`2-3`, `2 – 3`) scale at both ends.
//! Cooklang fixed quantities (`@salt{=1%tsp}`) never change. "Smart" scaling
//! starts from the culinary rules below, optionally asks the LLM to adjust, and
//! always validates the result server-side (falling back to the rules on
//! anything invalid).
//!
//! # Occurrences
//!
//! Every ingredient occurrence in the recipe has a stable id within that recipe:
//! its recipe-wide position (`IngredientRef::index`, 0-based, in document order).
//! The same name can appear several times with different quantities (for example
//! flour for a dough and flour for dusting), so factors are kept per occurrence.
//! The model is asked for, and validated against, a JSON object keyed by
//! occurrence (`"i<index>"`), not by name. Names are still shown to the model.
//!
//! # Scaling policy (one policy for rule defaults, model output and fallbacks)
//!
//! With linear factor `f` (have / anchor):
//!
//! * Heuristic rule defaults (unchanged documented formulas, used for both
//!   scaling up and scaling down):
//!   - salt and spices: `r = 1 + (f - 1) * 0.65`
//!   - baking soda, baking powder, yeast: `r = 1 + (f - 1) * 0.75`
//!   - everything else: `r = f`
//!   - fixed `=` items: `1`
//! * Acceptance band for a scalable occurrence:
//!   `0.25 * min(f, r) <= x <= 1.25 * max(f, r)`.
//!   For linear-kind ingredients (`r = f`) this is exactly the documented
//!   0.25x..1.25x band. For spices and leaveners the band is widened just enough
//!   to contain the rule default: when scaling down (`f < 1`, so `r > f`) the
//!   upper limit becomes `1.25 * r` (halving a recipe: spice rule 0.675 is now
//!   accepted, limit 0.84); when scaling up (`r < f`) the lower limit becomes
//!   `0.25 * r`. The rule default is therefore always inside the band, so a
//!   fallback always passes the same validation that model output must pass.
//! * Fixed items are always 1, whatever the model says.
//!
//! These factors are heuristics, not culinary guarantees, and the API labels them
//! as such (`source`, `heuristic`, `disclaimer`).
//!
//! # The cook's constraints and the model's advice (AI mode)
//!
//! `constraints` is free text from the cook. Amounts of the recipe's own ingredients in it
//! ([`parse_constraints`]) cap the factor before anything else happens: the effective factor is
//! the smallest of the target's factor and every have/original, and the band and all checks use
//! it. The text also goes to the model, which may use it only for advice. The advice (`steps`,
//! `practical`, `yield`) is text: cleaned ([`clean_advice`]), capped, keyed to steps and
//! occurrences that exist, and never part of the scaled `cook` text or of any factor.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::cooklang::{self, parse_quantity, IngredientRef, Item, Recipe, Segment};
use crate::error::{AppError, AppResult};
use crate::models::*;

pub const BAND_LO: f64 = 0.25;
pub const BAND_HI: f64 = 1.25;
const SPICE_BLEND: f64 = 0.65;
const LEAVEN_BLEND: f64 = 0.75;
/// Longest model note kept per occurrence.
const MAX_NOTE_CHARS: usize = 300;
/// Smallest factor a scale target (`factor`, `servings` or an ingredient amount) may ask for.
pub const MIN_FACTOR: f64 = 0.05;
/// Largest factor a scale target (`factor`, `servings` or an ingredient amount) may ask for.
pub const MAX_FACTOR: f64 = 20.0;

/// True for a factor every scaling entry accepts: a finite, normal number from
/// [`MIN_FACTOR`] to [`MAX_FACTOR`], both inclusive. A factor that misses a bound only by
/// the rounding of a division (a relative 1e-9, as in 1/20 servings) still counts as on it.
pub fn factor_in_range(f: f64) -> bool {
    f.is_normal() && f >= MIN_FACTOR * (1.0 - 1e-9) && f <= MAX_FACTOR * (1.0 + 1e-9)
}
/// Longest `constraints` text (characters).
pub const MAX_CONSTRAINT_CHARS: usize = 500;
/// Longest model note per step, most step notes kept, longest practical text and yield text.
const MAX_STEP_NOTE_CHARS: usize = 300;
const MAX_STEP_NOTES: usize = 20;
const MAX_PRACTICAL_CHARS: usize = 120;
const MAX_YIELD_CHARS: usize = 80;

pub const HEURISTIC_DISCLAIMER: &str = "Rule-based factors are rules of thumb (heuristics) and model adjustments are suggestions checked only against numeric bounds; neither is a guarantee of culinary correctness. Taste and adjust.";

const SPICES: &[&str] = &[
    "salt", "pepper", "cayenne", "paprika", "chili", "chilli", "chile", "cumin", "cinnamon",
    "nutmeg", "oregano", "thyme", "rosemary", "basil", "sage", "allspice", "turmeric",
    "coriander", "cardamom", "ginger", "spice", "spices", "seasoning",
];
const SPICE_PHRASES: &[&str] = &["black pepper", "white pepper", "red pepper flakes", "chili flakes", "chilli flakes", "garam masala", "curry powder"];
const LEAVENERS: &[&str] = &[
    "baking soda", "bicarbonate of soda", "bicarbonate", "baking powder", "yeast", "instant yeast",
    "active dry yeast", "dry yeast",
];

fn norm(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

fn words(s: &str) -> Vec<String> {
    norm(s)
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_string())
        .collect()
}

fn name_is_spice(name: &str) -> bool {
    let n = norm(name);
    if SPICE_PHRASES.iter().any(|p| n == *p || n.contains(p)) {
        return true;
    }
    let w = words(name);
    SPICES.iter().any(|s| w.iter().any(|word| word == s))
}

fn name_is_leavener(name: &str) -> bool {
    let n = norm(name);
    LEAVENERS.iter().any(|p| n == *p || n.contains(p))
}

/// Which culinary rule applies to an ingredient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    Linear,
    Spice,
    Leavener,
    Fixed,
}

impl RuleKind {
    pub const ALL: [RuleKind; 4] = [RuleKind::Linear, RuleKind::Spice, RuleKind::Leavener, RuleKind::Fixed];

    pub fn of(name: &str, fixed: bool) -> Self {
        if fixed {
            RuleKind::Fixed
        } else if name_is_leavener(name) {
            RuleKind::Leavener
        } else if name_is_spice(name) {
            RuleKind::Spice
        } else {
            RuleKind::Linear
        }
    }

    fn label(self) -> &'static str {
        match self {
            RuleKind::Linear => "linear",
            RuleKind::Spice => "salt/spice",
            RuleKind::Leavener => "leavener",
            RuleKind::Fixed => "fixed",
        }
    }

    /// Heuristic default factor for linear factor `f` (the documented formulas).
    pub fn default_factor(self, f: f64) -> f64 {
        match self {
            RuleKind::Fixed => 1.0,
            RuleKind::Leavener => 1.0 + (f - 1.0) * LEAVEN_BLEND,
            RuleKind::Spice => 1.0 + (f - 1.0) * SPICE_BLEND,
            RuleKind::Linear => f,
        }
    }

    /// Inclusive acceptance band `(lo, hi)` for linear factor `f`; see the module docs.
    pub fn band(self, f: f64) -> (f64, f64) {
        if self == RuleKind::Fixed {
            return (1.0, 1.0);
        }
        let r = self.default_factor(f);
        (BAND_LO * f.min(r), BAND_HI * f.max(r))
    }

    /// The single validation applied to model output, rule defaults and fallbacks alike.
    pub fn accepts(self, f: f64, x: f64) -> bool {
        if !x.is_finite() || x <= 0.0 || !f.is_finite() || f <= 0.0 {
            return false;
        }
        if self == RuleKind::Fixed {
            return x == 1.0;
        }
        let (lo, hi) = self.band(f);
        // tiny relative slack so that a value printed and parsed back is not rejected
        x >= lo * (1.0 - 1e-9) && x <= hi * (1.0 + 1e-9)
    }
}

/// Culinary default for one ingredient given the linear factor `f`.
pub fn rule_factor(name: &str, linear: f64, fixed: bool) -> f64 {
    RuleKind::of(name, fixed).default_factor(linear)
}

pub(crate) fn unit_info(unit: Option<&str>) -> AppResult<(&'static str, f64)> {
    let unit_s = unit.unwrap_or("");
    // Fast path, without allocating: a unit of one word with no abbreviation point and no
    // whitespace ("g", "Cups", "tbsp") is already what the normalisation below makes of it, so
    // the same rules read it from a lowercase copy on the stack. Anything else (and a unit the
    // table does not know, for the error) takes the general path.
    const FAST_MAX: usize = 32;
    if unit_s.len() <= FAST_MAX && !unit_s.contains('.') && !unit_s.chars().any(char::is_whitespace) {
        if let Some(case_sensitive) = unit_by_case(unit_s) {
            return Ok(case_sensitive);
        }
        let mut buf = [0u8; FAST_MAX];
        let buf = &mut buf[..unit_s.len()];
        buf.copy_from_slice(unit_s.as_bytes());
        buf.make_ascii_lowercase();
        // ASCII lowercasing of UTF-8 leaves it valid UTF-8 (only ASCII bytes change)
        if let Some(found) = std::str::from_utf8(buf).ok().and_then(unit_table) {
            return Ok(found);
        }
    }
    // abbreviation points are not part of the unit: "c.", "tbsp.", "oz.", "fl. oz." read as
    // "c", "tbsp", "oz", "fl oz"
    let written = unit_s.replace('.', " ").split_whitespace().collect::<Vec<_>>().join(" ");
    let written = written.as_str();
    if let Some(case_sensitive) = unit_by_case(written) {
        return Ok(case_sensitive);
    }
    let raw = written.to_ascii_lowercase();
    match unit_table(&raw) {
        Some(found) => Ok(found),
        None => Err(AppError::BadRequest(format!("unknown unit {:?}", raw.trim_end_matches('s')))),
    }
}

/// Old recipe cards write a capital T for a tablespoon and a small t for a teaspoon: only
/// these two spellings depend on case, so they are read before the case is dropped.
fn unit_by_case(written: &str) -> Option<(&'static str, f64)> {
    match written {
        "T" | "Ts" => Some(("volume", 14.7868)),
        "t" | "ts" => Some(("volume", 4.92892)),
        _ => None,
    }
}

/// The unit table of [`unit_info`], for `raw`: the normalised unit in lowercase. A simple
/// plural (every trailing `s`) is dropped first.
fn unit_table(raw: &str) -> Option<(&'static str, f64)> {
    let u = raw.trim_end_matches('s');
    let found = match u {
        "" | "count" | "each" | "ea" | "pc" | "piece" | "x" => ("count", 1.0),
        "g" | "gram" => ("mass", 1.0),
        "kg" | "kilogram" => ("mass", 1000.0),
        "mg" | "milligram" => ("mass", 0.001),
        "oz" | "ounce" => ("mass", 28.3495),
        "lb" | "pound" => ("mass", 453.592),
        "ml" | "millilitre" | "milliliter" | "cc" => ("volume", 1.0),
        "l" | "litre" | "liter" => ("volume", 1000.0),
        "tsp" | "teaspoon" | "teaspoonful" => ("volume", 4.92892),
        "tbsp" | "tablespoon" | "tablespoonful" | "tb" => ("volume", 14.7868),
        "cup" | "c" => ("volume", 236.588),
        "fl oz" | "floz" | "fluid ounce" => ("volume", 29.5735),
        "pint" | "pt" => ("volume", 473.176),
        "quart" | "qt" => ("volume", 946.353),
        "clove" => ("count", 1.0),
        "pinch" | "dash" => ("volume", 0.3),
        _ if raw == "fl oz" || raw.starts_with("fl ") => ("volume", 29.5735),
        _ => return None,
    };
    Some(found)
}

/// True when two units are the same word, ignoring case and a simple English plural
/// (`batch`/`Batches`, `can`/`cans`): a unit the table does not know still converts to itself.
/// Only `s` and `es` are removed, and only when the two then agree, so `case`/`cases` and
/// `batch`/`batches` match while different words never do.
fn same_unit_word(a: Option<&str>, b: Option<&str>) -> bool {
    let a = a.unwrap_or("").trim().to_lowercase();
    let b = b.unwrap_or("").trim().to_lowercase();
    if a == b {
        return true;
    }
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    !short.is_empty() && (long.strip_suffix("es") == Some(short.as_str()) || long.strip_suffix('s') == Some(short.as_str()))
}

/// Convert `qty` in `from` into the unit `to`.
pub fn convert(qty: f64, from: Option<&str>, to: Option<&str>) -> AppResult<f64> {
    // the same unit needs no table: "2 batch" of a recipe reference, "3 cans", "4 slices"
    if same_unit_word(from, to) {
        return Ok(qty);
    }
    let (d1, f1) = unit_info(from)?;
    let (d2, f2) = unit_info(to)?;
    if d1 != d2 {
        return Err(AppError::BadRequest(format!(
            "cannot convert between {} and {}",
            from.filter(|s| !s.is_empty()).unwrap_or("count"),
            to.filter(|s| !s.is_empty()).unwrap_or("count")
        )));
    }
    Ok(qty * f1 / f2)
}

pub fn format_qty(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "0".into();
    }
    let whole = value.floor();
    let frac = value - whole;
    // the eighth and sixteenth of spoon measures sit close together: a tighter tolerance
    const FRACS: &[(f64, &str, f64)] = &[
        (0.0625, "1/16", 0.005),
        (0.125, "1/8", 0.01),
        (0.25, "1/4", 0.04),
        (1.0 / 3.0, "1/3", 0.04),
        (0.5, "1/2", 0.04),
        (2.0 / 3.0, "2/3", 0.04),
        (0.75, "3/4", 0.04),
    ];
    for (f, label, tolerance) in FRACS {
        if (frac - f).abs() < *tolerance {
            return if whole < 0.05 { (*label).to_string() } else { format!("{:.0} {label}", whole) };
        }
    }
    if (value - value.round()).abs() < 0.02 {
        return format!("{:.0}", value.round());
    }
    let s = format!("{value:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn parse_have(quantity: &str, unit: Option<&str>) -> AppResult<(f64, Option<String>)> {
    let q = quantity.trim();
    if q.is_empty() {
        return Err(AppError::BadRequest("enter the amount you have".into()));
    }
    let parts: Vec<&str> = q.splitn(2, char::is_whitespace).collect();
    let (num_s, rest) = if parts.len() == 2 && parse_quantity(parts[0]).is_some() {
        (parts[0], Some(parts[1].trim().to_string()).filter(|s| !s.is_empty()))
    } else {
        (q, None)
    };
    let num = parse_quantity(num_s).ok_or_else(|| AppError::BadRequest(format!("cannot parse quantity {q:?}")))?;
    if !num.is_finite() || num <= 0.0 {
        return Err(AppError::BadRequest("the amount you have must be a positive number".into()));
    }
    let unit = rest.or_else(|| unit.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
    Ok((num, unit))
}


/// Choose the anchor occurrence by explicit occurrence id or by (unambiguous) name.
fn pick_anchor(ingredients: &[IngredientRef], name: &str, occurrence: Option<usize>) -> AppResult<IngredientRef> {
    let describe = |i: &IngredientRef| {
        let qty = [i.quantity.as_deref(), i.unit.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let step = i.step.map(|s| format!(", step {}", s + 1)).unwrap_or_default();
        format!("occurrence {} ({} {}{step})", i.index, i.name, if qty.is_empty() { "no quantity".into() } else { qty })
    };
    let check_usable = |i: &IngredientRef| -> AppResult<()> {
        if i.fixed {
            return Err(AppError::BadRequest(format!(
                "{} is a fixed quantity (`=` in the .cook file) and cannot be the scaling anchor",
                describe(i)
            )));
        }
        if i.quantity_value.is_none() {
            return Err(AppError::BadRequest(format!("{} has no quantity in the recipe, so it cannot be the anchor", describe(i))));
        }
        Ok(())
    };
    if let Some(occ) = occurrence {
        let Some(i) = ingredients.iter().find(|i| i.index == occ) else {
            return Err(AppError::BadRequest(format!(
                "this recipe has no ingredient occurrence {occ} (it has {} occurrences, numbered from 0)",
                ingredients.len()
            )));
        };
        if !name.trim().is_empty() && norm(name) != norm(&i.name) {
            return Err(AppError::BadRequest(format!("occurrence {occ} is {:?}, not {name:?}", i.name)));
        }
        check_usable(i)?;
        return Ok(i.clone());
    }
    if name.trim().is_empty() {
        return Err(AppError::BadRequest("choose the anchor with `ingredient` (name) or `occurrence`".into()));
    }
    let want = norm(name);
    let matches: Vec<&IngredientRef> = ingredients.iter().filter(|i| norm(&i.name) == want).collect();
    if matches.is_empty() {
        return Err(AppError::BadRequest(format!("this recipe has no ingredient called {name:?}")));
    }
    let candidates: Vec<&IngredientRef> = matches.iter().copied().filter(|i| i.quantity_value.is_some() && !i.fixed).collect();
    match candidates.len() {
        1 => Ok(candidates[0].clone()),
        0 => {
            // explain using the first occurrence that has a quantity, else the first match
            let first = matches.iter().find(|i| i.quantity_value.is_some()).unwrap_or(&matches[0]);
            Err(check_usable(first).err().unwrap_or_else(|| AppError::BadRequest(format!("{name} cannot be the anchor"))))
        }
        _ => Err(AppError::BadRequest(format!(
            "{name:?} appears {} times with a quantity; choose one with `occurrence`: {}",
            candidates.len(),
            candidates.iter().map(|i| describe(i)).collect::<Vec<_>>().join("; ")
        ))),
    }
}

/// A range quantity (`2-3`, `2 - 3`, `1/2–1`, `2—3`): the two ends and the separator exactly as
/// written (with its spaces). `None` for anything else, including a fixed `=` range.
pub(crate) fn parse_range(q: &str) -> Option<(f64, &str, f64)> {
    let t = q.trim();
    if t.starts_with('=') {
        return None;
    }
    let pos = t.char_indices().skip(1).find(|(_, c)| matches!(c, '-' | '–' | '—'))?.0;
    let dash_len = t[pos..].chars().next()?.len_utf8();
    let (left, right) = (&t[..pos], &t[pos + dash_len..]);
    let (lo_s, hi_s) = (left.trim_end(), right.trim_start());
    let lo = parse_quantity(lo_s)?;
    let hi = parse_quantity(hi_s)?;
    if !lo.is_finite() || !hi.is_finite() || lo <= 0.0 || hi <= 0.0 {
        return None;
    }
    Some((lo, &t[lo_s.len()..t.len() - hi_s.len()], hi))
}

fn apply_factor_to_qty(original: &str, factor: f64) -> String {
    if original.trim().starts_with('=') {
        return original.to_string();
    }
    if let Some(v) = parse_quantity(original).filter(|v| *v > 0.0) {
        return format_qty(v * factor);
    }
    if let Some((lo, sep, hi)) = parse_range(original) {
        return format!("{}{sep}{}", format_qty(lo * factor), format_qty(hi * factor));
    }
    original.to_string()
}

/// Scale every ingredient segment by the factor of its occurrence (recipe-wide index).
/// `recipe` must be finalized so that segment indexes match `Recipe::ingredients()`.
fn scale_recipe(recipe: &Recipe, factors: &[f64]) -> Recipe {
    let mut out = recipe.clone();
    for section in &mut out.sections {
        for item in &mut section.items {
            if let Item::Step { segments } = item {
                for seg in segments.iter_mut() {
                    if let Segment::Ingredient { quantity: Some(q), quantity_value, index, .. } = seg {
                        if cooklang::is_fixed_quantity(Some(q)) {
                            continue;
                        }
                        let f = index.and_then(|i| factors.get(i).copied()).unwrap_or(1.0);
                        let scaled = apply_factor_to_qty(q, f);
                        *quantity_value = parse_quantity(&scaled);
                        *q = scaled;
                    }
                }
            }
        }
    }
    out.finalize();
    out
}

/// Per-occurrence decision before rendering.
#[derive(Debug, Clone)]
struct Decision {
    factor: f64,
    source: FactorSource,
    note: Option<String>,
}

/// A quantity that scales: a number or a range, not fixed.
fn is_scalable(i: &IngredientRef) -> bool {
    !i.fixed && (i.quantity_value.is_some() || i.quantity.as_deref().and_then(parse_range).is_some())
}

fn parse_recipe(source: &str) -> AppResult<Recipe> {
    let mut recipe = cooklang::parse(source);
    recipe.finalize();
    Ok(recipe)
}

/// Final check, whatever produced the factors: every scalable occurrence must pass the
/// shared policy and fixed items must be exactly 1.
fn validate_final(ingredients: &[IngredientRef], decisions: &[Decision], linear: f64) -> AppResult<()> {
    for (i, d) in ingredients.iter().zip(decisions) {
        let ok = if i.fixed {
            d.factor == 1.0
        } else if is_scalable(i) {
            RuleKind::of(&i.name, false).accepts(linear, d.factor)
        } else {
            true
        };
        if !ok {
            return Err(AppError::Internal(format!(
                "scaling policy violated for occurrence {} ({}): factor {} with linear {linear}",
                i.index, i.name, d.factor
            )));
        }
    }
    Ok(())
}

fn render(recipe: &Recipe, decisions: Vec<Decision>, base: ScaleResult, mode: &str, linear: f64) -> AppResult<ScaleResult> {
    let orig = recipe.ingredients();
    validate_final(&orig, &decisions, linear)?;
    let factors: Vec<f64> = decisions.iter().map(|d| d.factor).collect();
    let scaled = scale_recipe(recipe, &factors);
    let new = scaled.ingredients();
    let mut notes = BTreeMap::new();
    let mut fallbacks = vec![];
    let mut fallback_occurrences = vec![];
    let mut any_heuristic = false;
    let items = orig
        .iter()
        .zip(new.iter())
        .zip(decisions)
        .map(|((o, n), d)| {
            let heuristic = matches!(d.source, FactorSource::Rule | FactorSource::Fallback);
            any_heuristic |= heuristic || d.source == FactorSource::Model;
            if d.source == FactorSource::Fallback {
                fallbacks.push(o.name.clone());
                fallback_occurrences.push(o.index);
            }
            if let Some(n) = &d.note {
                notes.insert(o.index.to_string(), n.clone());
            }
            ScaledIngredient {
                index: o.index,
                name: o.name.clone(),
                original_quantity: o.quantity.clone(),
                original_unit: o.unit.clone(),
                scaled_quantity: n.quantity.clone(),
                scaled_unit: n.unit.clone(),
                fixed: o.fixed,
                factor: d.factor,
                source: d.source,
                heuristic,
                fallback: d.source == FactorSource::Fallback,
                note: d.note,
                weight: None,
            }
        })
        .collect();
    let derived = scaled.derive("preview.cook");
    Ok(ScaleResult {
        mode: mode.into(),
        ingredients: items,
        sections: scaled.sections.clone(),
        steps: scaled.steps(),
        cook: cooklang::write(&scaled),
        notes,
        fallbacks,
        fallback_occurrences,
        disclaimer: any_heuristic.then(|| HEURISTIC_DISCLAIMER.to_string()),
        title: derived.title,
        ..base
    })
}

fn rule_note(kind: RuleKind, f: f64) -> Option<String> {
    match kind {
        RuleKind::Spice => Some(format!("heuristic salt/spice rule: 65% of the linear change (factor {f:.3})")),
        RuleKind::Leavener => Some(format!("heuristic leavener rule: 75% of the linear change (factor {f:.3})")),
        _ => None,
    }
}

/// A request's target resolved to one linear factor.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub factor: f64,
    pub target: ScaleTarget,
    /// The anchor occurrence (ingredient target only).
    pub anchor: Option<IngredientRef>,
}

fn check_factor_range(f: f64, what: &str) -> AppResult<()> {
    if !f.is_finite() || f <= 0.0 {
        return Err(AppError::BadRequest(format!("{what} must be a positive number")));
    }
    if !factor_in_range(f) {
        return Err(AppError::BadRequest(format!(
            "{what} gives a factor of {}; it must be between {MIN_FACTOR} and {MAX_FACTOR}",
            format_factor(f)
        )));
    }
    Ok(())
}

fn format_factor(f: f64) -> String {
    // a far-off number (`1e300`, `1e-30`) in an error message stays short
    if f.is_finite() && f != 0.0 && !(1e-3..1e6).contains(&f.abs()) {
        return format!("{f:.3e}");
    }
    let s = format!("{f:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The recipe's numeric servings (the number the index derives from the front matter).
pub fn recipe_servings(recipe: &Recipe) -> Option<f64> {
    recipe.derive("preview.cook").servings.filter(|n| *n > 0).map(f64::from)
}

/// The targets a request names (none, one, or several, which is an error).
fn targets_given(req: &ScaleRequest) -> Vec<&'static str> {
    let ingredient_form = !req.ingredient.trim().is_empty()
        || req.occurrence.is_some()
        || !req.quantity.trim().is_empty()
        || req.unit.as_deref().is_some_and(|u| !u.trim().is_empty());
    let mut given = vec![];
    if req.factor.is_some() {
        given.push("`factor`");
    }
    if req.servings.is_some() {
        given.push("`servings`");
    }
    if ingredient_form {
        given.push("an ingredient (`ingredient`/`occurrence` with `quantity`)");
    }
    given
}

/// True for a request that converts the recipe as it is: `weights` other than off and no
/// target. Only such a result carries `cook_as_written`.
pub fn converts_as_is(req: &ScaleRequest) -> bool {
    req.weights != WeightMode::Off && targets_given(req).is_empty()
}

/// Resolve the request's single target (`factor`, `servings`, or the ingredient form) to the
/// linear factor. None or more than one target is a 400.
pub fn resolve_target(recipe: &Recipe, req: &ScaleRequest) -> AppResult<Resolved> {
    let given = targets_given(req);
    match given.len() {
        // weight conversion alone converts the recipe as it is
        0 if req.weights != WeightMode::Off => {
            let target = ScaleTarget { kind: ScaleTargetKind::Factor, factor: 1.0, servings: None, original_servings: None, occurrence: None, have: None, have_unit: None };
            return Ok(Resolved { factor: 1.0, target, anchor: None });
        }
        0 => {
            return Err(AppError::BadRequest(
                "say what to scale to: send `factor`, `servings`, or an ingredient (`ingredient` or `occurrence`) with `quantity`".into(),
            ))
        }
        1 => {}
        _ => return Err(AppError::BadRequest(format!("send exactly one scale target, not {}", given.join(" and ")))),
    }
    if let Some(f) = req.factor {
        check_factor_range(f, "the factor")?;
        let target = ScaleTarget { kind: ScaleTargetKind::Factor, factor: f, servings: None, original_servings: None, occurrence: None, have: None, have_unit: None };
        return Ok(Resolved { factor: f, target, anchor: None });
    }
    if let Some(want) = req.servings {
        if !want.is_finite() || want <= 0.0 {
            return Err(AppError::BadRequest("`servings` must be a positive number".into()));
        }
        let Some(orig) = recipe_servings(recipe) else {
            return Err(AppError::BadRequest(
                "this recipe has no numeric servings, so it cannot be scaled to a number of servings; scale by `factor` or by an ingredient".into(),
            ));
        };
        let f = want / orig;
        check_factor_range(f, &format!("{} servings instead of {}", format_factor(want), format_factor(orig)))?;
        let target = ScaleTarget {
            kind: ScaleTargetKind::Servings,
            factor: f,
            servings: Some(want),
            original_servings: Some(orig),
            occurrence: None,
            have: None,
            have_unit: None,
        };
        return Ok(Resolved { factor: f, target, anchor: None });
    }
    let ingredients = recipe.ingredients();
    let anchor = pick_anchor(&ingredients, &req.ingredient, req.occurrence)?;
    let anchor_qty = anchor.quantity_value.ok_or_else(|| AppError::BadRequest(format!("{} has no numeric quantity", anchor.name)))?;
    let (have, have_unit) = parse_have(&req.quantity, req.unit.as_deref())?;
    let have_unit = have_unit.or_else(|| anchor.unit.clone());
    if have_unit.as_deref() != anchor.unit.as_deref() {
        if let Err(e) = convert(have, have_unit.as_deref(), anchor.unit.as_deref()) {
            return Err(AppError::BadRequest(format!(
                "the amount you have ({have} {}) is not compatible with {} {} of {}: {e}",
                have_unit.as_deref().unwrap_or("count"),
                anchor.quantity.as_deref().unwrap_or("?"),
                anchor.unit.as_deref().unwrap_or("count"),
                anchor.name
            )));
        }
    }
    let have_in_anchor = convert(have, have_unit.as_deref(), anchor.unit.as_deref())?;
    let linear = have_in_anchor / anchor_qty;
    check_factor_range(
        linear,
        &format!(
            "{} {} of {} instead of {} {}",
            format_factor(have),
            have_unit.as_deref().unwrap_or("count"),
            anchor.name,
            anchor.quantity.as_deref().unwrap_or("?"),
            anchor.unit.as_deref().unwrap_or("count")
        ),
    )?;
    let target = ScaleTarget {
        kind: ScaleTargetKind::Ingredient,
        factor: linear,
        servings: None,
        original_servings: None,
        occurrence: Some(anchor.index),
        have: Some(req.quantity.clone()),
        have_unit,
    };
    Ok(Resolved { factor: linear, target, anchor: Some(anchor) })
}


// ----- the cook's constraints (ai mode) ------------------------------------------------------

const NUMBER_WORDS: &[(&str, f64)] = &[
    ("one", 1.0), ("two", 2.0), ("three", 3.0), ("four", 4.0), ("five", 5.0), ("six", 6.0),
    ("seven", 7.0), ("eight", 8.0), ("nine", 9.0), ("ten", 10.0), ("eleven", 11.0), ("twelve", 12.0),
];

/// Lower-case words of the cook's text, punctuation around them removed; `200g` becomes `200`, `g`.
fn constraint_tokens(text: &str) -> Vec<String> {
    let mut out = vec![];
    for raw in text.split_whitespace() {
        let t = raw.trim_matches(|c: char| !(c.is_alphanumeric() || c == '/' || c == '.' || c == ','));
        let t = t.trim_end_matches(['.', ',']);
        // a capital T is a tablespoon, a small t a teaspoon (see `unit_info`)
        let t = if t == "T" { t.to_string() } else { t.to_lowercase() };
        if t.is_empty() {
            continue;
        }
        if let Some(pos) = t.find(|c: char| c.is_alphabetic()) {
            if pos > 0 && parse_quantity(&t[..pos]).is_some() && t[pos..].chars().all(|c| c.is_alphabetic()) {
                out.push(t[..pos].to_string());
                out.push(t[pos..].to_string());
                continue;
            }
        }
        out.push(t);
    }
    out
}

/// The number that starts at token `k` (`3`, `1.5`, `1/2`, `1 1/2`, `three`) and how many tokens it takes.
fn number_at(tokens: &[String], k: usize) -> Option<(f64, usize)> {
    let t = &tokens[k];
    if let Some((_, v)) = NUMBER_WORDS.iter().find(|(w, _)| w == t) {
        return Some((*v, 1));
    }
    if !t.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
        return None;
    }
    let v = parse_quantity(t)?;
    if let Some(next) = tokens.get(k + 1) {
        if next.contains('/') && !t.contains('/') {
            if let Some(mixed) = parse_quantity(&format!("{t} {next}")) {
                return Some((mixed, 2));
            }
        }
    }
    Some((v, 1))
}

/// The one scalable occurrence with a number that `phrase` names: the anchor matching of
/// [`pick_anchor`] (exact name, unambiguous), then the same with a simple plural (`egg`/`eggs`).
fn match_occurrence(ingredients: &[IngredientRef], phrase: &str) -> Option<IngredientRef> {
    if let Ok(i) = pick_anchor(ingredients, phrase, None) {
        return Some(i);
    }
    let c: Vec<&IngredientRef> = ingredients
        .iter()
        .filter(|i| !i.fixed && i.quantity_value.is_some() && same_unit_word(Some(&norm(&i.name)), Some(phrase)))
        .collect();
    (c.len() == 1).then(|| c[0].clone())
}

/// Amounts in the cook's text: `<number> [unit] [of] <ingredient words>` where the words name
/// exactly one scalable occurrence and the unit converts to the occurrence's unit. Each gives
/// the factor have/original (`limiting` is set by the caller). Everything else is context only.
pub fn parse_constraints(ingredients: &[IngredientRef], text: &str) -> Vec<ConstraintHit> {
    let tokens = constraint_tokens(text);
    let mut hits: Vec<ConstraintHit> = vec![];
    let mut k = 0;
    while k < tokens.len() {
        let Some((value, used)) = number_at(&tokens, k) else {
            k += 1;
            continue;
        };
        let after = k + used;
        let unit_here = tokens.get(after).filter(|u| unit_info(Some(u.as_str())).is_ok()).cloned();
        let tries: Vec<Option<String>> = if unit_here.is_some() { vec![unit_here, None] } else { vec![None] };
        let mut found = None;
        'tries: for unit in tries {
            let mut start = after + usize::from(unit.is_some());
            if tokens.get(start).map(String::as_str) == Some("of") {
                start += 1;
            }
            for len in (1..=4).rev() {
                if start + len > tokens.len() {
                    continue;
                }
                if let Some(occ) = match_occurrence(ingredients, &tokens[start..start + len].join(" ")) {
                    found = Some((occ, unit, start + len));
                    break 'tries;
                }
            }
        }
        let Some((occ, unit, end)) = found else {
            k = after;
            continue;
        };
        k = end;
        let Ok((have, have_unit)) = parse_have(&format!("{value}"), unit.as_deref()) else { continue };
        let have_unit = have_unit.or_else(|| occ.unit.clone());
        let Ok(converted) = convert(have, have_unit.as_deref(), occ.unit.as_deref()) else { continue };
        let Some(original) = occ.quantity_value else { continue };
        let factor = converted / original;
        if !factor.is_finite() || factor <= 0.0 {
            continue;
        }
        let hit = ConstraintHit { index: occ.index, name: occ.name.clone(), have, have_unit, factor, limiting: false };
        match hits.iter_mut().find(|h| h.index == occ.index) {
            Some(h) if h.factor > factor => *h = hit,
            Some(_) => {}
            None => hits.push(hit),
        }
    }
    hits
}

/// Validate the request's constraints and lower the target's factor by them: the effective factor
/// is the smallest of the target's factor and every factor an amount in the text allows.
fn apply_constraints(recipe: &Recipe, req: &ScaleRequest, ai: bool, target: f64) -> AppResult<(f64, Vec<ConstraintHit>)> {
    let Some(text) = req.constraints.as_deref().filter(|t| !t.trim().is_empty()) else {
        return Ok((target, vec![]));
    };
    if !ai {
        return Err(AppError::BadRequest("`constraints` work only with mode ai".into()));
    }
    if text.chars().count() > MAX_CONSTRAINT_CHARS {
        return Err(AppError::BadRequest(format!("`constraints` may have at most {MAX_CONSTRAINT_CHARS} characters")));
    }
    let mut hits = parse_constraints(&recipe.ingredients(), text);
    let effective = hits.iter().map(|h| h.factor).fold(target, f64::min);
    if effective < target && effective < MIN_FACTOR * (1.0 - 1e-9) {
        return Err(AppError::BadRequest(format!(
            "the amounts in your notes would scale the recipe by {}; the smallest factor is {MIN_FACTOR}",
            format_factor(effective)
        )));
    }
    for h in &mut hits {
        h.limiting = effective < target && (h.factor - effective).abs() <= 1e-12 * effective.max(1.0);
    }
    Ok((effective, hits))
}

// ----- advisory text from the model (ai mode) ------------------------------------------------

/// Model text made plain: lines of code fences dropped, markdown emphasis (`**`, `__`, `*`, `_`,
/// `~~`, backticks) and leading heading or list marks removed, whitespace collapsed, at most
/// `cap` characters (cut with an ellipsis). `None` when nothing is left.
pub fn clean_advice(s: &str, cap: usize) -> Option<String> {
    let kept: Vec<&str> = s.lines().filter(|l| !l.trim_start().starts_with("```") && !l.trim_start().starts_with("~~~")).collect();
    let mut t = kept.join(" ");
    for mark in ["**", "__", "~~", "`"] {
        t = t.replace(mark, "");
    }
    let chars: Vec<char> = t.chars().collect();
    let edge = |x: Option<char>| x.is_none_or(|x| !x.is_alphanumeric());
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == '*' {
            continue;
        }
        if c == '_' && (edge(i.checked_sub(1).map(|j| chars[j])) || edge(chars.get(i + 1).copied())) {
            continue;
        }
        out.push(c);
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let out = out.trim_start_matches(['#', '-', '>', ' ']).trim();
    if out.is_empty() {
        return None;
    }
    if out.chars().count() > cap {
        let cut: String = out.chars().take(cap.saturating_sub(1)).collect();
        return Some(format!("{}…", cut.trim_end()));
    }
    Some(out.to_string())
}

/// `steps` from the model: keys are 1-based step numbers of this recipe, values strings; at most
/// one note per step and [`MAX_STEP_NOTES`] notes, each cleaned and capped.
fn valid_step_notes(obj: Option<&serde_json::Map<String, Value>>, steps: usize) -> BTreeMap<String, String> {
    let mut by: BTreeMap<usize, String> = BTreeMap::new();
    for (k, v) in obj.into_iter().flatten() {
        let Ok(n) = k.trim().parse::<usize>() else { continue };
        if n == 0 || n > steps {
            continue;
        }
        let Some(text) = v.as_str().and_then(|s| clean_advice(s, MAX_STEP_NOTE_CHARS)) else { continue };
        by.entry(n).or_insert(text);
    }
    by.into_iter().take(MAX_STEP_NOTES).map(|(n, s)| (n.to_string(), s)).collect()
}

/// `practical` from the model: keys are occurrence ids (`i3`, also `3`) of scalable occurrences.
fn valid_practical(obj: Option<&serde_json::Map<String, Value>>, ingredients: &[IngredientRef]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let scalable: std::collections::HashSet<usize> = ingredients.iter().filter(|i| is_scalable(i)).map(|i| i.index).collect();
    for (k, v) in obj.into_iter().flatten() {
        let key = k.trim();
        let Ok(n) = key.strip_prefix('i').unwrap_or(key).parse::<usize>() else { continue };
        if !scalable.contains(&n) {
            continue;
        }
        if let Some(text) = v.as_str().and_then(|s| clean_advice(s, MAX_PRACTICAL_CHARS)) {
            out.insert(n.to_string(), text);
        }
    }
    out
}

/// The recipe's yield when it is worded ("14–16 4-inch pancakes"), not a bare number.
fn worded_yield(recipe: &Recipe) -> Option<String> {
    recipe.derive("preview.cook").servings_text.map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && !s.chars().all(|c| c.is_ascii_digit()))
}

/// Deterministic, whatever the model said: a scaled amount of at least 12 tsp or 4 tbsp gets the
/// cup and ml equivalent as its practical text, unless the model gave one. The scaled quantity
/// keeps its unit.
fn refit_units(result: &mut ScaleResult) {
    for row in &result.ingredients {
        if row.fixed || row.source == FactorSource::Unscaled || result.practical.contains_key(&row.index.to_string()) {
            continue;
        }
        let unit = row.scaled_unit.as_deref().unwrap_or("").trim().to_ascii_lowercase();
        let threshold = match unit.trim_end_matches('s') {
            "tsp" | "teaspoon" => 12.0,
            "tbsp" | "tablespoon" | "tb" => 4.0,
            _ => continue,
        };
        let Some(v) = row.scaled_quantity.as_deref().and_then(parse_quantity) else { continue };
        if v < threshold {
            continue;
        }
        let (Ok(cups), Ok(ml)) = (convert(v, Some(&unit), Some("cup")), convert(v, Some(&unit), Some("ml"))) else { continue };
        let quarter = (cups * 4.0).round() / 4.0;
        if quarter < 0.25 {
            continue;
        }
        let text = format!("about {} {} ({} ml)", format_qty(quarter), if quarter > 1.0 { "cups" } else { "cup" }, ((ml / 5.0).round() * 5.0) as i64);
        result.practical.insert(row.index.to_string(), text);
    }
}

/// Round for display in the API (servings).
fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Deterministic linear (or rule-based) scaling. Does not call the LLM.
pub fn scale_linear(source: &str, req: &ScaleRequest, use_rules: bool) -> AppResult<ScaleResult> {
    let recipe = parse_recipe(source)?;
    let ingredients = recipe.ingredients();
    let resolved = resolve_target(&recipe, req)?;
    let (linear, constraints_applied) = apply_constraints(&recipe, req, use_rules, resolved.factor)?;

    let decisions: Vec<Decision> = ingredients
        .iter()
        .map(|i| {
            if i.fixed {
                Decision { factor: 1.0, source: FactorSource::Fixed, note: Some("fixed quantity (`=`); not scaled".into()) }
            } else if !is_scalable(i) {
                Decision { factor: 1.0, source: FactorSource::Unscaled, note: None }
            } else if use_rules {
                let kind = RuleKind::of(&i.name, false);
                let f = kind.default_factor(linear);
                Decision { factor: f, source: FactorSource::Rule, note: rule_note(kind, f) }
            } else {
                Decision { factor: linear, source: FactorSource::Linear, note: None }
            }
        })
        .collect();

    let servings = recipe_servings(&recipe);
    let anchor = resolved.anchor.as_ref();
    let base = ScaleResult {
        mode: String::new(),
        factor: linear,
        anchor: anchor.map(|a| a.name.clone()),
        anchor_occurrence: anchor.map(|a| a.index),
        anchor_quantity: anchor.and_then(|a| a.quantity.clone()),
        anchor_unit: anchor.and_then(|a| a.unit.clone()),
        have: resolved.target.have.clone(),
        have_unit: resolved.target.have_unit.clone(),
        servings,
        scaled_servings: servings.map(|n| round2(n * linear)),
        effective_factor: linear,
        constraints_applied,
        step_notes: BTreeMap::new(),
        practical: BTreeMap::new(),
        yield_text: None,
        target: resolved.target,
        ingredients: vec![],
        sections: vec![],
        steps: vec![],
        cook: String::new(),
        notes: BTreeMap::new(),
        fallbacks: vec![],
        fallback_occurrences: vec![],
        disclaimer: None,
        title: None,
        weights: None,
        cook_as_written: None,
    };
    render(&recipe, decisions, base, if use_rules { "rules" } else { "linear" }, linear)
}

/// Key used for an occurrence in the model request and response.
pub fn occurrence_key(index: usize) -> String {
    format!("i{index}")
}

fn model_number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Merge a model response into a rule-based scale, falling back per occurrence.
///
/// Expected shape: `{"factors": {"i<index>": number, ...}, "notes": {"i<index>": "reason"}}` with
/// one entry for every scalable occurrence, and optionally the advisory blocks `"steps":
/// {"<1-based step>": "advice"}`, `"practical": {"i<index>": "text"}` and `"yield": "text"`
/// (strings only, capped, cleaned of fences and emphasis; keys that name no step or no scalable
/// occurrence are dropped; `yield` only for a worded yield). Unknown keys are ignored. `ai` is
/// `Err` when the model content was not JSON.
pub fn apply_ai_factors(base: &ScaleResult, source: &str, ai: Result<Value, String>) -> AppResult<ScaleResult> {
    let recipe = parse_recipe(source)?;
    let linear = base.factor;
    let (factors_obj, notes_obj) = match &ai {
        Ok(Value::Object(map)) => (map.get("factors").and_then(|v| v.as_object()).cloned(), map.get("notes").and_then(|v| v.as_object()).cloned()),
        _ => (None, None),
    };
    let block = |key: &str| match &ai {
        Ok(Value::Object(map)) => map.get(key).cloned(),
        _ => None,
    };
    let (steps_v, practical_v, yield_v) = (block("steps"), block("practical"), block("yield"));
    let unusable = factors_obj.is_none();
    let factors_obj = factors_obj.unwrap_or_default();
    let notes_obj = notes_obj.unwrap_or_default();

    let decisions: Vec<Decision> = recipe
        .ingredients()
        .iter()
        .map(|i| {
            let key = occurrence_key(i.index);
            if i.fixed {
                let ignored = factors_obj.get(&key).and_then(model_number).is_some_and(|x| x != 1.0);
                let note = if ignored { "fixed quantity (`=`); model value ignored, forced to 1" } else { "fixed quantity (`=`); not scaled" };
                return Decision { factor: 1.0, source: FactorSource::Fixed, note: Some(note.into()) };
            }
            if !is_scalable(i) {
                return Decision { factor: 1.0, source: FactorSource::Unscaled, note: None };
            }
            let kind = RuleKind::of(&i.name, false);
            let rule = kind.default_factor(linear);
            let fallback = |why: String| Decision { factor: rule, source: FactorSource::Fallback, note: Some(format!("{why}; used the heuristic {} rule factor {rule:.3}", kind.label())) };
            let Some(v) = factors_obj.get(&key) else {
                return fallback(if unusable { "no usable model JSON".into() } else { format!("model omitted {key}") });
            };
            let Some(x) = model_number(v) else {
                return fallback("model value was not a number".into());
            };
            if !kind.accepts(linear, x) {
                let (lo, hi) = kind.band(linear);
                return fallback(format!("model value {x} rejected (allowed {lo:.3}–{hi:.3})"));
            }
            let mut note = notes_obj.get(&key).and_then(|n| n.as_str()).map(|s| s.chars().take(MAX_NOTE_CHARS).collect::<String>());
            if note.is_none() && (x - linear).abs() > 0.02 && (x - rule).abs() > 0.02 {
                note = Some("model override (within the validation band)".into());
            }
            Decision { factor: x, source: FactorSource::Model, note }
        })
        .collect();
    let mut out = render(&recipe, decisions, base.clone(), "ai", linear)?;
    // advisory text only: validated, capped, never a number that scales anything
    out.step_notes = valid_step_notes(steps_v.as_ref().and_then(Value::as_object), recipe.steps().len());
    out.practical = valid_practical(practical_v.as_ref().and_then(Value::as_object), &recipe.ingredients());
    refit_units(&mut out);
    out.yield_text = worded_yield(&recipe).and(yield_v.as_ref().and_then(Value::as_str).and_then(|s| clean_advice(s, MAX_YIELD_CHARS)));
    Ok(out)
}

/// The first line of the model prompt: what the cook asked for and the linear factor.
fn target_sentence(base: &ScaleResult) -> String {
    let t = &base.target;
    let f = t.factor;
    match t.kind {
        ScaleTargetKind::Ingredient => format!(
            "Scale the following recipe so that {} becomes {} {} (linear factor f = {f:.4}).",
            base.anchor.as_deref().unwrap_or(""),
            t.have.as_deref().unwrap_or(""),
            t.have_unit.as_deref().unwrap_or("")
        ),
        ScaleTargetKind::Servings => format!(
            "Scale the following recipe from {} to {} servings (linear factor f = {f:.4}).",
            format_factor(t.original_servings.unwrap_or(0.0)),
            format_factor(t.servings.unwrap_or(0.0))
        ),
        ScaleTargetKind::Factor => format!("Scale the following recipe by a linear factor f = {f:.4}."),
    }
}

/// The prompt's first line, and the reduced factor when the cook's amounts lowered it.
fn target_lines(base: &ScaleResult) -> Vec<String> {
    let mut lines = vec![target_sentence(base)];
    let limiting: Vec<String> = base
        .constraints_applied
        .iter()
        .filter(|h| h.limiting)
        .map(|h| match h.have_unit.as_deref() {
            Some(u) => format!("{} {u} {}", format_qty(h.have), h.name),
            None => format!("{} {}", format_qty(h.have), h.name),
        })
        .collect();
    if !limiting.is_empty() {
        lines.push(format!(
            "The cook has only {}, so the linear factor is reduced from {:.4} to f = {:.4}; use f = {:.4}.",
            limiting.join(" and "),
            base.target.factor,
            base.factor,
            base.factor
        ));
    }
    lines
}

pub fn llm_user_prompt(source: &str, base: &ScaleResult, cook_notes: Option<&str>) -> String {
    let f = base.factor;
    let scalable: Vec<&ScaledIngredient> = base.ingredients.iter().filter(|i| !i.fixed && i.source != FactorSource::Unscaled).collect();
    let keys: Vec<String> = scalable.iter().map(|i| occurrence_key(i.index)).collect();
    let mut lines = target_lines(base);
    lines.extend::<Vec<String>>(vec![
        "Each ingredient occurrence has an id like i3. The same ingredient name can appear more than once with different quantities; give a factor per id.".into(),
        "Return JSON only, of the form {\"factors\": {\"<id>\": number, ...}, \"notes\": {\"<id>\": \"reason\"}, \"steps\": {\"<step number>\": \"advice\"}, \"practical\": {\"<id>\": \"text\"}, \"yield\": \"text\"}; steps, practical and yield are optional.".into(),
        format!("The factors object must contain exactly these ids: {}.", keys.join(", ")),
        "Fixed (`=`) items and items without a quantity are listed for context only; do not include them.".into(),
        "Start from the rules: salt and spices 1+(f-1)*0.65; baking soda, baking powder and yeast 1+(f-1)*0.75; flour, liquids, produce and meat linear (f).".into(),
        "You may override for an edge case but must stay inside the allowed range and explain the override in notes.".into(),
        "Ingredient occurrences:".into(),
    ]);
    for i in &base.ingredients {
        let qty = format!("qty={} unit={}", i.original_quantity.as_deref().unwrap_or("-"), i.original_unit.as_deref().unwrap_or("-"));
        if i.fixed {
            lines.push(format!("- (fixed, context only) {:?} {qty}", i.name));
        } else if i.source == FactorSource::Unscaled {
            lines.push(format!("- (no quantity, context only) {:?}", i.name));
        } else {
            let kind = RuleKind::of(&i.name, false);
            let (lo, hi) = kind.band(f);
            lines.push(format!(
                "- {}: {:?} {qty} rule={} rule_factor={:.4} allowed={lo:.4}..{hi:.4}",
                occurrence_key(i.index),
                i.name,
                kind.label(),
                kind.default_factor(f)
            ));
        }
    }
    let mut recipe = cooklang::parse(source);
    recipe.finalize();
    let steps = recipe.steps();
    if !steps.is_empty() {
        lines.push("Steps, numbered for step notes:".into());
        for (n, s) in steps.iter().enumerate() {
            lines.push(format!("{}. {}", n + 1, s.text.replace('\n', " ")));
        }
    }
    lines.push(
        "Advice (optional, plain text, no markdown): in \"steps\" give at most one short note (under 300 characters) for a step whose bake or cook time, pan or pot size, batch count or timer should change at this factor; leave out steps that need no change. In \"practical\" give a practical way to measure an awkward scaled amount (under 120 characters), for example 1.33 eggs -> \"1 large egg plus 1 yolk\" or 24 tsp -> \"1/2 cup\".".into(),
    );
    if let Some(y) = worded_yield(&recipe) {
        lines.push(format!("The recipe's yield is worded {y:?}; put the scaled wording in \"yield\" (under 80 characters)."));
    }
    if let Some(notes) = cook_notes.map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("Notes from the cook: {notes:?}"));
        lines.push("The notes may only influence step notes and practical amounts. They never allow a factor outside the allowed ranges above; amounts the cook has are already in the factor.".into());
    }
    lines.push("Recipe source:".into());
    lines.push(source.to_string());
    lines.join("\n")
}

pub const LLM_SYSTEM: &str = "You are a careful recipe scaling assistant. You only reply with a single JSON object, no markdown fences, no preamble. Follow the culinary rules in the user message unless you have a specific reason to override, and put that reason in notes.";

#[cfg(test)]
mod tests {

    #[test]
    fn quantities_show_kitchen_fractions_down_to_a_sixteenth() {
        assert_eq!(format_qty(0.0625), "1/16");
        assert_eq!(format_qty(0.125), "1/8");
        assert_eq!(format_qty(2.125), "2 1/8");
        assert_eq!(format_qty(0.25), "1/4");
        assert_eq!(format_qty(0.1), "0.1", "between the fractions: decimals");
        assert_eq!(format_qty(0.375), "0.38");
        assert_eq!(format_qty(1.5), "1 1/2");
    }

    #[test]
        fn short_units_of_recipe_cards_are_read_and_t_depends_on_case() {
        let ml = |u: &str| unit_info(Some(u)).map(|(d, f)| (d, (f * 100.0).round() / 100.0)).unwrap();
        assert_eq!(ml("c"), ("volume", 236.59));
        assert_eq!(ml("C"), ("volume", 236.59));
        assert_eq!(ml("T"), ("volume", 14.79));
        assert_eq!(ml("T."), ("volume", 14.79));
        assert_eq!(ml("Ts"), ("volume", 14.79));
        assert_eq!(ml("t"), ("volume", 4.93));
        assert_eq!(ml("ts"), ("volume", 4.93));
        assert_eq!(ml("Tbsp"), ("volume", 14.79), "other spellings still ignore case");
        // abbreviation points
        assert_eq!(ml("c."), ("volume", 236.59));
        assert_eq!(ml("t."), ("volume", 4.93));
        assert_eq!(ml("tbsp."), ("volume", 14.79));
        assert_eq!(ml("fl. oz."), ("volume", 29.57));
        assert_eq!(unit_info(Some("oz.")).unwrap(), ("mass", 28.3495));
        assert_eq!(unit_info(Some("lbs.")).unwrap(), ("mass", 453.592));
        assert!((convert(2.0, Some("T"), Some("tsp")).unwrap() - 6.0).abs() < 1e-3);
    }


    #[test]
    fn the_same_unit_converts_to_itself_even_when_the_table_does_not_know_it() {
        assert_eq!(convert(2.0, Some("batch"), Some("batch")).unwrap(), 2.0);
        assert_eq!(convert(3.0, Some("can"), Some("can")).unwrap(), 3.0);
        assert_eq!(convert(3.0, Some("Batch"), Some("batch ")).unwrap(), 3.0);
        // simple plurals of the same word
        assert_eq!(convert(3.0, Some("batches"), Some("batch")).unwrap(), 3.0);
        assert_eq!(convert(4.0, Some("cans"), Some("can")).unwrap(), 4.0);
        assert_eq!(convert(1.0, Some("Slice"), Some("slices")).unwrap(), 1.0);
        // known units still convert, different unknown words still fail
        assert!((convert(1.0, Some("kg"), Some("g")).unwrap() - 1000.0).abs() < 1e-9);
        assert!(convert(1.0, Some("batch"), Some("can")).is_err());
        assert!(convert(1.0, Some("batch"), Some("g")).is_err());
        assert!(convert(1.0, Some("bat"), Some("batches")).is_err());
    }

    use super::*;

    const PASTA: &str = r#"---
title: Garlic Pasta
servings: 2
---

Cook @spaghetti{200%g} in a #pot{} for ~{9%minutes}.
Add @garlic{4%cloves}, @olive oil{3%tbsp}, @salt{=1%tsp} and @black pepper{1%tsp}.
"#;

    /// `flour` appears twice with different quantities (dough and dusting), `salt` twice
    /// (one fixed, one scalable).
    const BREAD: &str = r#"---
title: Bread
---

Mix @flour{500%g}, @water{350%ml}, @yeast{7%g} and @salt{10%g}.
Dust the bench with @flour{20%g} and sprinkle @salt{=1%pinch}.
"#;

    fn req(ingredient: &str, have: &str, unit: Option<&str>) -> ScaleRequest {
        ScaleRequest { mode: ScaleMode::Linear, ingredient: ingredient.into(), quantity: have.into(), unit: unit.map(Into::into), ..Default::default() }
    }

    fn linear_pasta(have: &str, unit: &str) -> ScaleResult {
        scale_linear(PASTA, &req("spaghetti", have, Some(unit)), false).unwrap()
    }

    #[test]
    fn linear_doubles_non_fixed() {
        let r = linear_pasta("400", "g");
        assert!((r.factor - 2.0).abs() < 1e-9, "{}", r.factor);
        let by: BTreeMap<_, _> = r.ingredients.iter().map(|i| (i.name.as_str(), i)).collect();
        assert_eq!(by["spaghetti"].scaled_quantity.as_deref(), Some("400"));
        assert_eq!(by["garlic"].scaled_quantity.as_deref(), Some("8"));
        assert_eq!(by["olive oil"].scaled_quantity.as_deref(), Some("6"));
        assert_eq!(by["salt"].scaled_quantity.as_deref(), Some("=1"));
        assert!(by["salt"].fixed);
        assert_eq!(by["salt"].factor, 1.0);
        assert_eq!(by["black pepper"].scaled_quantity.as_deref(), Some("2"));
        assert_eq!(by["garlic"].source, FactorSource::Linear);
        assert!(!by["garlic"].heuristic);
        assert_eq!(by["salt"].source, FactorSource::Fixed);
        assert!(r.disclaimer.is_none(), "plain linear scaling is arithmetic, not a heuristic");
    }

    #[test]
    fn unit_conversion_and_incompatible() {
        let r = linear_pasta("0.4", "kg");
        assert!((r.factor - 2.0).abs() < 1e-6);
        let err = scale_linear(PASTA, &req("spaghetti", "3", Some("cups")), false).unwrap_err();
        assert!(err.to_string().contains("not compatible") || err.to_string().contains("cannot convert"), "{err}");
    }

    #[test]
    fn missing_anchor_quantity_rejected() {
        let src = ">> title: X\n\nAdd @herbs{} and @water{1%cup}.\n";
        let err = scale_linear(src, &req("herbs", "2", None), false).unwrap_err();
        assert!(err.to_string().contains("no quantity"), "{err}");
    }

    #[test]
    fn rule_factors() {
        assert!((rule_factor("salt", 2.0, false) - 1.65).abs() < 1e-9);
        assert!((rule_factor("baking powder", 2.0, false) - 1.75).abs() < 1e-9);
        assert!((rule_factor("flour", 2.0, false) - 2.0).abs() < 1e-9);
        assert_eq!(rule_factor("salt", 2.0, true), 1.0);
        assert!(!name_is_spice("salted butter"));
        assert!(name_is_spice("black pepper"));
        assert!(!name_is_spice("pepperoni"));
        // documented formulas are unchanged when scaling down
        assert!((rule_factor("salt", 0.5, false) - 0.675).abs() < 1e-9);
        assert!((rule_factor("yeast", 0.1, false) - 0.325).abs() < 1e-9);
    }

    /// Property: for every linear factor in 0.05..20 and every rule kind, the fallback value
    /// passes exactly the validation that model output must pass; linear-kind items keep the
    /// documented 0.25x..1.25x band; the linear factor itself is always accepted.
    #[test]
    fn every_fallback_passes_the_shared_policy() {
        let mut f = 0.05_f64;
        let mut n = 0;
        while f <= 20.0 {
            for kind in RuleKind::ALL {
                let r = kind.default_factor(f);
                assert!(r.is_finite() && r > 0.0, "{kind:?} f={f}: rule {r}");
                assert!(kind.accepts(f, r), "{kind:?} f={f}: fallback {r} rejected, band {:?}", kind.band(f));
                if kind != RuleKind::Fixed {
                    assert!(kind.accepts(f, f), "{kind:?} f={f}: linear factor rejected");
                    let (lo, hi) = kind.band(f);
                    assert!(!kind.accepts(f, lo * 0.99) && !kind.accepts(f, hi * 1.01), "{kind:?} f={f}: band not enforced");
                } else {
                    assert!(!kind.accepts(f, 1.5), "fixed items accept only 1");
                }
                if kind == RuleKind::Linear {
                    let (lo, hi) = kind.band(f);
                    assert!((lo - 0.25 * f).abs() < 1e-12 && (hi - 1.25 * f).abs() < 1e-12);
                }
            }
            // also run the real code path: every fallback row of a garbage model reply validates
            let base = scale_linear(BREAD, &ScaleRequest { occurrence: Some(1), ..req("", &format!("{}", 350.0 * f), Some("ml")) }, true).unwrap();
            let r = apply_ai_factors(&base, BREAD, Err("not json".into())).unwrap();
            for i in r.ingredients.iter().filter(|i| i.source == FactorSource::Fallback) {
                assert!(RuleKind::of(&i.name, false).accepts(r.factor, i.factor), "f={f} {}: {}", i.name, i.factor);
            }
            f *= 1.07;
            n += 1;
        }
        assert!(n > 80);
    }

    #[test]
    fn ai_validation_and_fallback() {
        let base = scale_linear(PASTA, &req("spaghetti", "400", Some("g")), true).unwrap();
        // linear f=2; occurrences: i0 spaghetti, i1 garlic, i2 olive oil, i3 salt (fixed), i4 black pepper
        let good = serde_json::json!({"factors": {"i0": 2.0, "i1": 2.0, "i2": 2.0, "i3": 1.0, "i4": 1.65}, "notes": {"i3": "would override but it's fixed"}});
        let r = apply_ai_factors(&base, PASTA, Ok(good)).unwrap();
        let by: BTreeMap<_, _> = r.ingredients.iter().map(|i| (i.name.as_str(), i)).collect();
        assert_eq!(by["salt"].factor, 1.0);
        assert!(by["salt"].fixed);
        assert!((by["black pepper"].factor - 1.65).abs() < 1e-9);
        assert!(!by["spaghetti"].fallback);
        assert_eq!(by["spaghetti"].source, FactorSource::Model);
        assert!(!by["spaghetti"].heuristic);
        assert!(r.disclaimer.is_some());

        let garbage = apply_ai_factors(&base, PASTA, Ok(serde_json::json!("nope"))).unwrap();
        assert!(!garbage.fallbacks.is_empty());
        let by: BTreeMap<_, _> = garbage.ingredients.iter().map(|i| (i.name.as_str(), i)).collect();
        assert!((by["salt"].factor - 1.0).abs() < 1e-9);
        assert!((by["black pepper"].factor - 1.65).abs() < 1e-9);
        assert!((by["spaghetti"].factor - 2.0).abs() < 1e-9);
        assert!(by["spaghetti"].fallback);
        assert_eq!(by["spaghetti"].source, FactorSource::Fallback);
        assert!(by["spaghetti"].heuristic);

        let bad_num = apply_ai_factors(&base, PASTA, Ok(serde_json::json!({"factors": {"i0": 99.0, "i1": 2.0, "i2": 2.0, "i3": 1.0, "i4": "nope"}}))).unwrap();
        let by: BTreeMap<_, _> = bad_num.ingredients.iter().map(|i| (i.name.as_str(), i)).collect();
        assert!(by["spaghetti"].fallback);
        assert!((by["spaghetti"].factor - 2.0).abs() < 1e-9);
        assert!(by["black pepper"].fallback);
        assert!((by["black pepper"].factor - 1.65).abs() < 1e-9);
        assert!(!by["garlic"].fallback);

        let missing = apply_ai_factors(&base, PASTA, Err("not json".into())).unwrap();
        assert!(missing.fallbacks.contains(&"spaghetti".to_string()));
        assert!(missing.fallback_occurrences.contains(&0));

        // name keys are not the schema any more: every scalable occurrence falls back
        let by_name = apply_ai_factors(&base, PASTA, Ok(serde_json::json!({"factors": {"spaghetti": 2.0, "garlic": 2.0}}))).unwrap();
        assert_eq!(by_name.fallback_occurrences, vec![0, 1, 2, 4]);
    }

    #[test]
    fn repeated_names_are_separate_occurrences() {
        let ings = parse_recipe(BREAD).unwrap().ingredients();
        let names: Vec<_> = ings.iter().map(|i| (i.index, i.name.as_str())).collect();
        assert_eq!(names, vec![(0, "flour"), (1, "water"), (2, "yeast"), (3, "salt"), (4, "flour"), (5, "salt")]);

        // ambiguous name -> 400 listing the candidates
        let err = scale_linear(BREAD, &req("flour", "1000", Some("g")), false).unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
        let msg = err.to_string();
        assert!(msg.contains("occurrence 0") && msg.contains("occurrence 4") && msg.contains("500 g") && msg.contains("20 g"), "{msg}");

        // salt: one scalable, one fixed -> the name is unambiguous
        let r = scale_linear(BREAD, &req("salt", "20", Some("g")), false).unwrap();
        assert_eq!(r.anchor_occurrence, Some(3));
        assert!((r.factor - 2.0).abs() < 1e-12);
        assert_eq!(r.ingredients[5].scaled_quantity.as_deref(), Some("=1"));
        assert_eq!(r.ingredients[3].scaled_quantity.as_deref(), Some("20"), "the scalable salt is not frozen by the fixed one");

        // explicit occurrence; name must agree if given
        let r = scale_linear(BREAD, &ScaleRequest { occurrence: Some(4), ..req("", "40", Some("g")) }, false).unwrap();
        assert_eq!(r.anchor_occurrence, Some(4));
        assert!((r.factor - 2.0).abs() < 1e-12);
        assert_eq!(r.ingredients[0].scaled_quantity.as_deref(), Some("1000"));
        let err = scale_linear(BREAD, &ScaleRequest { occurrence: Some(4), ..req("water", "40", Some("g")) }, false).unwrap_err();
        assert!(err.to_string().contains("not \"water\""), "{err}");
        let err = scale_linear(BREAD, &ScaleRequest { occurrence: Some(5), ..req("", "2", None) }, false).unwrap_err();
        assert!(err.to_string().contains("fixed"), "{err}");
        let err = scale_linear(BREAD, &ScaleRequest { occurrence: Some(42), ..req("", "2", None) }, false).unwrap_err();
        assert!(err.to_string().contains("no ingredient occurrence 42"), "{err}");
    }

    #[test]
    fn model_factors_apply_per_occurrence() {
        let base = scale_linear(BREAD, &ScaleRequest { occurrence: Some(0), ..req("", "1000", Some("g")) }, true).unwrap();
        let prompt = llm_user_prompt(BREAD, &base, None);
        assert!(prompt.contains("exactly these ids: i0, i1, i2, i3, i4."), "{prompt}");
        assert!(prompt.contains("i4: \"flour\""), "{prompt}");
        assert!(prompt.contains("(fixed, context only) \"salt\""), "{prompt}");
        // dough flour doubles, dusting flour only 1.5x; i2 (yeast) omitted -> fallback
        let ai = serde_json::json!({"factors": {"i0": 2.0, "i1": 2.0, "i3": 1.65, "i4": 1.5, "i5": 3.0}, "notes": {"i4": "dusting does not need to double"}});
        let r = apply_ai_factors(&base, BREAD, Ok(ai)).unwrap();
        assert_eq!(r.ingredients[0].scaled_quantity.as_deref(), Some("1000"));
        assert_eq!(r.ingredients[4].scaled_quantity.as_deref(), Some("30"));
        assert_eq!(r.ingredients[4].note.as_deref(), Some("dusting does not need to double"));
        assert_eq!(r.notes.get("4").map(String::as_str), Some("dusting does not need to double"));
        assert_eq!(r.ingredients[2].source, FactorSource::Fallback);
        assert!((r.ingredients[2].factor - 1.75).abs() < 1e-9);
        assert!(r.ingredients[2].note.as_deref().unwrap().contains("omitted i2"));
        assert_eq!(r.fallback_occurrences, vec![2]);
        assert_eq!(r.ingredients[5].source, FactorSource::Fixed);
        assert_eq!(r.ingredients[5].factor, 1.0);
        assert!(r.cook.contains("@flour{1000%g}") && r.cook.contains("@flour{30%g}"), "{}", r.cook);
    }

    fn target(factor: Option<f64>, servings: Option<f64>) -> ScaleRequest {
        ScaleRequest { factor, servings, ..Default::default() }
    }

    #[test]
    fn a_factor_target_scales_by_that_factor() {
        let r = scale_linear(PASTA, &target(Some(1.5), None), false).unwrap();
        assert!((r.factor - 1.5).abs() < 1e-12);
        assert_eq!(r.target.kind, ScaleTargetKind::Factor);
        assert!((r.target.factor - 1.5).abs() < 1e-12);
        assert_eq!((r.anchor.as_deref(), r.anchor_occurrence, r.have.as_deref()), (None, None, None));
        assert_eq!(r.servings, Some(2.0));
        assert_eq!(r.scaled_servings, Some(3.0));
        assert_eq!(r.ingredients[0].scaled_quantity.as_deref(), Some("300"));
        assert_eq!(r.ingredients[1].scaled_quantity.as_deref(), Some("6"));
        assert_eq!(r.ingredients[3].scaled_quantity.as_deref(), Some("=1"), "fixed stays");
        for bad in [0.0, -1.0, 0.04, 20.5, f64::INFINITY, f64::NAN] {
            let e = scale_linear(PASTA, &target(Some(bad), None), false).unwrap_err();
            assert!(matches!(e, AppError::BadRequest(_)), "{bad}: {e}");
        }
        assert!(scale_linear(PASTA, &target(Some(0.05), None), false).is_ok());
        assert!(scale_linear(PASTA, &target(Some(20.0), None), false).is_ok());
    }

    #[test]
    fn a_servings_target_divides_by_the_recipe_servings() {
        let r = scale_linear(PASTA, &target(None, Some(5.0)), false).unwrap();
        assert!((r.factor - 2.5).abs() < 1e-12);
        assert_eq!(r.target.kind, ScaleTargetKind::Servings);
        assert_eq!((r.target.servings, r.target.original_servings), (Some(5.0), Some(2.0)));
        assert_eq!((r.servings, r.scaled_servings), (Some(2.0), Some(5.0)));
        assert_eq!(r.ingredients[0].scaled_quantity.as_deref(), Some("500"));
        // a worded yield with a leading number counts ("Serves 4" -> 4)
        let worded = PASTA.replace("servings: 2", "servings: Serves 4");
        let r = scale_linear(&worded, &target(None, Some(2.0)), false).unwrap();
        assert!((r.factor - 0.5).abs() < 1e-12);
        // no numeric servings -> 400
        let e = scale_linear(BREAD, &target(None, Some(4.0)), false).unwrap_err();
        assert!(matches!(e, AppError::BadRequest(_)) && e.to_string().contains("no numeric servings"), "{e}");
        for bad in [0.0, -2.0, f64::NAN, 100.0] {
            assert!(matches!(scale_linear(PASTA, &target(None, Some(bad)), false), Err(AppError::BadRequest(_))), "{bad}");
        }
    }

    #[test]
    fn exactly_one_target() {
        let none = scale_linear(PASTA, &ScaleRequest::default(), false).unwrap_err();
        assert!(none.to_string().contains("say what to scale to"), "{none}");
        let two = scale_linear(PASTA, &target(Some(2.0), Some(4.0)), false).unwrap_err();
        assert!(two.to_string().contains("exactly one") && two.to_string().contains("`factor`") && two.to_string().contains("`servings`"), "{two}");
        let with_anchor = scale_linear(PASTA, &ScaleRequest { factor: Some(2.0), ..req("spaghetti", "400", Some("g")) }, false).unwrap_err();
        assert!(with_anchor.to_string().contains("exactly one"), "{with_anchor}");
        let occurrence_only = scale_linear(PASTA, &ScaleRequest { servings: Some(4.0), occurrence: Some(0), ..Default::default() }, false).unwrap_err();
        assert!(occurrence_only.to_string().contains("exactly one"), "{occurrence_only}");
        // the ingredient form keeps its fields and says so in `target`
        let r = linear_pasta("400", "g");
        assert_eq!(r.target.kind, ScaleTargetKind::Ingredient);
        assert_eq!((r.target.occurrence, r.target.have.as_deref(), r.target.have_unit.as_deref()), (Some(0), Some("400"), Some("g")));
        assert_eq!((r.anchor.as_deref(), r.anchor_occurrence, r.have.as_deref()), (Some("spaghetti"), Some(0), Some("400")));
        assert_eq!(r.scaled_servings, Some(4.0));
    }

    #[test]
    fn ranges_scale_at_both_ends() {
        assert_eq!(apply_factor_to_qty("2-3", 2.0), "4-6");
        assert_eq!(apply_factor_to_qty("2 - 3", 2.0), "4 - 6");
        assert_eq!(apply_factor_to_qty("1/2–1", 2.0), "1–2");
        assert_eq!(apply_factor_to_qty("2—3", 0.5), "1—1 1/2");
        assert_eq!(apply_factor_to_qty("1 1/2-2", 2.0), "3-4");
        assert_eq!(apply_factor_to_qty("=2-3", 2.0), "=2-3", "a fixed range stays");
        assert_eq!(apply_factor_to_qty("a few", 2.0), "a few");
        assert_eq!(apply_factor_to_qty("-3", 2.0), "-3");
        assert_eq!(parse_range("2-x"), None);
        let src = "---\ntitle: Pancakes\nservings: 4\n---\n\nMix @flour{200%g}, @milk{250-300%ml} and @sugar{=1-2%tbsp}.\n";
        let r = scale_linear(src, &target(None, Some(8.0)), false).unwrap();
        assert_eq!(r.ingredients[1].scaled_quantity.as_deref(), Some("500-600"));
        assert_eq!(r.ingredients[1].source, FactorSource::Linear);
        assert_eq!(r.ingredients[2].scaled_quantity.as_deref(), Some("=1-2"));
        assert!(r.cook.contains("@milk{500-600%ml}"), "{}", r.cook);
    }

    const CAKE: &str = "---\ntitle: Cake\nservings: 14-16 4-inch pancakes\n---\n\nBeat @eggs{2} with @sugar{100%g} and @vanilla{1%tsp}.\nFold in @flour{200%g} and @butter{8%tbsp}.\n\nBake in a #tin{} for ~{30%minutes}.\n";

    fn ai_req(factor: f64, constraints: &str) -> ScaleRequest {
        ScaleRequest { mode: ScaleMode::Ai, factor: Some(factor), constraints: Some(constraints.into()), ..Default::default() }
    }

    #[test]
    fn constraints_lower_the_factor_to_what_the_cook_has() {
        // eggs 2 -> 3 eggs allow 1.5; the target asks for 2
        let r = scale_linear(CAKE, &ai_req(2.0, "I have 3 eggs and one 9x13 pan"), true).unwrap();
        assert!((r.factor - 1.5).abs() < 1e-12 && (r.effective_factor - 1.5).abs() < 1e-12, "{}", r.factor);
        assert!((r.target.factor - 2.0).abs() < 1e-12, "the target is reported as asked");
        assert_eq!(r.constraints_applied.len(), 1);
        let h = &r.constraints_applied[0];
        assert_eq!((h.index, h.name.as_str(), h.have, h.have_unit.as_deref(), h.limiting), (0, "eggs", 3.0, None, true));
        assert!((h.factor - 1.5).abs() < 1e-12);
        assert_eq!(r.ingredients[1].scaled_quantity.as_deref(), Some("150"), "the rules start from the effective factor");
        // units, "of", a unit glued to the number, singular names, number words
        let ings = parse_recipe(CAKE).unwrap().ingredients();
        let hits = parse_constraints(&ings, "only 150g of sugar, 0.25 kg flour, three egg, and a 9x13 pan");
        let got: Vec<_> = hits.iter().map(|h| (h.name.as_str(), (h.factor * 1000.0).round() / 1000.0)).collect();
        assert_eq!(got, vec![("sugar", 1.5), ("flour", 1.25), ("eggs", 1.5)]);
        // a unit that does not convert, an unknown ingredient and a bare number are context only
        assert!(parse_constraints(&ings, "2 cups of sugar? no: 2 l sugar, 5 apples, 9x13").is_empty());
        // a capital T is a tablespoon in the cook's text too, a small t a teaspoon
        let cups = parse_recipe("Mix @sugar{1%cup} and @salt{1%tsp}.").unwrap().ingredients();
        let got: Vec<_> = parse_constraints(&cups, "8 T sugar, 2 t salt").iter().map(|h| (h.name.clone(), (h.factor * 1000.0).round() / 1000.0)).collect();
        assert_eq!(got, vec![("sugar".to_string(), 0.5), ("salt".to_string(), 2.0)]);
        // a name used twice is ambiguous: context only
        let bread = parse_recipe(BREAD).unwrap().ingredients();
        assert!(parse_constraints(&bread, "300 g flour").is_empty());
        assert_eq!(parse_constraints(&bread, "100 ml water")[0].index, 1);
        // an amount above the target does not raise it, and is not limiting
        let r = scale_linear(CAKE, &ai_req(1.5, "I have 10 eggs"), true).unwrap();
        assert!((r.factor - 1.5).abs() < 1e-12);
        assert!(!r.constraints_applied[0].limiting);
        // the smallest of several wins
        let r = scale_linear(CAKE, &ai_req(3.0, "4 eggs, 250 g sugar"), true).unwrap();
        assert!((r.factor - 2.0).abs() < 1e-12);
        assert_eq!(r.constraints_applied.iter().filter(|h| h.limiting).map(|h| h.name.as_str()).collect::<Vec<_>>(), vec!["eggs"]);
    }

    #[test]
    fn constraints_are_ai_only_and_capped() {
        let linear = ScaleRequest { mode: ScaleMode::Linear, factor: Some(2.0), constraints: Some("3 eggs".into()), ..Default::default() };
        let e = scale_linear(CAKE, &linear, false).unwrap_err();
        assert!(matches!(e, AppError::BadRequest(_)) && e.to_string().contains("only with mode ai"), "{e}");
        // blank constraints are no constraints
        assert!(scale_linear(CAKE, &ScaleRequest { constraints: Some("  ".into()), ..linear.clone() }, false).is_ok());
        let e = scale_linear(CAKE, &ai_req(2.0, &"x".repeat(501)), true).unwrap_err();
        assert!(e.to_string().contains("at most 500 characters"), "{e}");
        assert!(scale_linear(CAKE, &ai_req(2.0, &"x".repeat(500)), true).is_ok());
        let e = scale_linear(CAKE, &ai_req(2.0, "1 g flour"), true).unwrap_err();
        assert!(e.to_string().contains("smallest factor is 0.05"), "{e}");
    }

    #[test]
    fn the_prompt_carries_steps_the_yield_and_the_cooks_notes() {
        let base = scale_linear(CAKE, &ai_req(2.0, "I have 3 eggs and one 9x13 pan"), true).unwrap();
        let p = llm_user_prompt(CAKE, &base, Some("I have 3 eggs and one 9x13 pan"));
        assert!(p.contains("by a linear factor f = 2.0000"), "{p}");
        assert!(p.contains("The cook has only 3 eggs, so the linear factor is reduced from 2.0000 to f = 1.5000"), "{p}");
        assert!(p.contains("1. Beat 2 eggs with 100 g sugar") && p.contains("2. Bake in a tin for 30 minutes"), "{p}");
        assert!(p.contains("yield is worded \"14-16 4-inch pancakes\""), "{p}");
        assert!(p.contains("Notes from the cook: \"I have 3 eggs and one 9x13 pan\""), "{p}");
        assert!(p.contains("may only influence step notes and practical amounts"), "{p}");
        let plain = llm_user_prompt(PASTA, &linear_pasta("400", "g"), None);
        assert!(!plain.contains("Notes from the cook") && !plain.contains("yield is worded"), "{plain}");
    }

    #[test]
    fn advice_is_cleaned_and_capped() {
        assert_eq!(clean_advice("```json\n**Bake** for _40 minutes_\n```", 300).as_deref(), Some("Bake for 40 minutes"));
        assert_eq!(clean_advice("- Use a `9x13` pan, not *two*", 300).as_deref(), Some("Use a 9x13 pan, not two"));
        assert_eq!(clean_advice("keep snake_case words", 300).as_deref(), Some("keep snake_case words"));
        assert_eq!(clean_advice("```\n```", 300), None);
        assert_eq!(clean_advice("   ", 300), None);
        let long = clean_advice(&"a".repeat(400), 300).unwrap();
        assert_eq!(long.chars().count(), 300);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn step_notes_practical_and_yield_are_validated() {
        let base = scale_linear(CAKE, &ai_req(2.0, ""), true).unwrap();
        // occurrences: i0 eggs, i1 sugar, i2 vanilla, i3 flour, i4 butter; 3 steps
        let mut steps = serde_json::Map::new();
        for n in 0..30 {
            steps.insert(n.to_string(), Value::String(format!("note {n}")));
        }
        steps.insert("2".into(), Value::String(format!("```\n**{}**\n```", "b".repeat(400))));
        steps.insert("3".into(), serde_json::json!(["not", "a string"]));
        steps.insert("step 1".into(), Value::String("bad key".into()));
        let ai = serde_json::json!({
            "factors": {"i0": 2.0, "i1": 2.0, "i2": 1.65, "i3": 2.0, "i4": 9.0},
            "steps": steps,
            "practical": {"i0": "4 large eggs", "3": "2 cups minus 2 tbsp", "i9": "no such occurrence", "i1": 42, "i2": "x".repeat(200)},
            "yield": "**28-32 pancakes**",
            "extra": {"ignored": true},
        });
        let r = apply_ai_factors(&base, CAKE, Ok(ai)).unwrap();
        // factors keep their validation: i4 = 9 is outside the band
        assert_eq!(r.ingredients[4].source, FactorSource::Fallback);
        assert_eq!(r.step_notes.keys().map(String::as_str).collect::<Vec<_>>(), vec!["1", "2"], "only steps 1..3, strings only");
        assert_eq!(r.step_notes["1"], "note 1");
        assert_eq!(r.step_notes["2"].chars().count(), 300);
        assert!(r.step_notes["2"].starts_with("bbb") && !r.step_notes["2"].contains('*'));
        assert_eq!(r.practical.get("0").map(String::as_str), Some("4 large eggs"));
        assert_eq!(r.practical.get("3").map(String::as_str), Some("2 cups minus 2 tbsp"));
        assert_eq!(r.practical.get("2").map(|s| s.chars().count()), Some(120));
        assert!(!r.practical.contains_key("9") && !r.practical.contains_key("1"));
        assert_eq!(r.yield_text.as_deref(), Some("28-32 pancakes"));
        // butter 8 tbsp x2 (fallback, linear rule) = 16 tbsp: the server offers cups
        assert_eq!(r.practical.get("4").map(String::as_str), Some("about 1 cup (235 ml)"));
        assert_eq!(r.ingredients[4].scaled_unit.as_deref(), Some("tbsp"), "the scaled amount keeps its unit");

        // at most 20 step notes
        let many: Vec<String> = (1..=30).map(|n| format!("Step {n}.")).collect();
        let src = format!("---\ntitle: Long\n---\n\n{}\n", many.iter().map(|s| format!("{s} Add @salt{{1%g}}.")).collect::<Vec<_>>().join("\n\n"));
        let b = scale_linear(&src, &ai_req(2.0, ""), true).unwrap();
        let notes: serde_json::Map<String, Value> = (1..=30).map(|n| (n.to_string(), Value::String("ok".into()))).collect();
        let r = apply_ai_factors(&b, &src, Ok(serde_json::json!({"steps": notes}))).unwrap();
        assert_eq!(r.step_notes.len(), 20);
        assert!(r.step_notes.contains_key("20") && !r.step_notes.contains_key("21"));

        // a recipe with a numeric yield takes no yield text; linear mode has none of the blocks
        let pasta = scale_linear(PASTA, &ScaleRequest { mode: ScaleMode::Ai, factor: Some(2.0), ..Default::default() }, true).unwrap();
        let r = apply_ai_factors(&pasta, PASTA, Ok(serde_json::json!({"yield": "4 plates"}))).unwrap();
        assert_eq!(r.yield_text, None);
        let lin = linear_pasta("400", "g");
        assert!(lin.step_notes.is_empty() && lin.practical.is_empty() && lin.yield_text.is_none() && lin.constraints_applied.is_empty());
        assert!((lin.effective_factor - lin.factor).abs() < 1e-12);
    }

    #[test]
    fn large_spoon_amounts_get_a_cup_equivalent() {
        let src = "---\ntitle: Dressing\n---\n\nWhisk @oil{6%tbsp}, @vinegar{2%tbsp}, @mustard{1%tsp} and @sugar{=1%tbsp}.\n";
        let base = scale_linear(src, &ai_req(4.0, ""), true).unwrap();
        let r = apply_ai_factors(&base, src, Err("not json".into())).unwrap();
        // oil 24 tbsp = 1 1/2 cups; vinegar 8 tbsp = 1/2 cup; mustard rule 1+(3*0.65)=2.95 tsp: small; sugar fixed
        assert_eq!(r.practical.get("0").map(String::as_str), Some("about 1 1/2 cups (355 ml)"));
        assert_eq!(r.practical.get("1").map(String::as_str), Some("about 1/2 cup (120 ml)"));
        assert!(!r.practical.contains_key("2") && !r.practical.contains_key("3"));
    }
}
