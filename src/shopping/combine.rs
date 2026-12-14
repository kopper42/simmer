//! Sources, what is known about a food, and the line they make: combined, kept apart or asked.
//! The rules are in the module documentation of [`crate::shopping`].

use serde::{Deserialize, Serialize};

use super::units::{add, in_unit_of, promote, unit_class, Amount, UnitClass, EPS};
use crate::density::Known;
use crate::models::DensitySource;

/// Where a source came from, as far as the amount rules care.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// From a recipe (or later a plan day): no amount means "to taste".
    Recipe,
    /// Added by hand or pulled from a destination: no amount means the text as typed.
    Hand,
}

/// One source of a line (`item_source`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub kind: SourceKind,
    /// The unscaled amount (`base_min`, `base_max`, `unit`); `None` when there is none.
    pub base: Option<Amount>,
    /// A Cooklang `=` quantity: never scaled.
    pub fixed: bool,
    /// The scale factor of its recipe on the list; 1 for a hand-added source.
    pub factor: f64,
    pub note: Option<String>,
    /// The text as typed (hand-added), or the ingredient as written (recipe).
    pub raw_text: Option<String>,
}

impl Source {
    /// A recipe's source: its unscaled amount and the recipe's factor.
    pub fn recipe(base: Option<Amount>, fixed: bool, factor: f64, note: Option<String>) -> Source {
        Source { kind: SourceKind::Recipe, base, fixed, factor, note, raw_text: None }
    }

    /// A hand-added source: factor 1, the text as typed.
    pub fn hand(base: Option<Amount>, note: Option<String>, raw_text: &str) -> Source {
        Source { kind: SourceKind::Hand, base, fixed: false, factor: 1.0, note, raw_text: Some(raw_text.to_string()) }
    }

    /// Its share: base × factor (base alone when fixed), computed from the base every time. A
    /// factor that is not a positive finite number counts as 1.
    pub fn share(&self) -> Option<Amount> {
        let base = self.base.as_ref()?;
        let f = if self.fixed || !self.factor.is_finite() || self.factor <= 0.0 { 1.0 } else { self.factor };
        Some(base.times(f))
    }
}

/// Who gave a food's density.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DensityOrigin {
    /// The built-in table of `density.rs`.
    Table,
    /// An administrator's entry in the density cache.
    Admin,
    /// The AI model's answer in the density cache.
    Ai,
}

/// A food's density as the list uses it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FoodDensity {
    pub grams_per_ml: f64,
    pub origin: DensityOrigin,
}

/// Who saved a conversion (`food_conversion.source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversionSource {
    /// Suggested by the AI: offered, never applied without asking.
    Ai,
    /// Confirmed by a person: applied without asking.
    User,
}

/// A stored conversion (`food_conversion`): 1 `from_unit` of the food is `factor` `to_unit`
/// ("1 head = 10 clove", "1 (count) = 150 g"). `to_unit` is the unit the result is wanted in;
/// a conversion is used the other way round only when no conversion fits as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conversion {
    pub food_key: String,
    pub from_unit: String,
    pub to_unit: String,
    pub factor: f64,
    pub source: ConversionSource,
}

/// Everything the caller knows about one food. The module never reads a database: the service
/// fills this from the density cache, `density_confirmed` and `food_conversion`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FoodKnowledge {
    pub food_key: String,
    pub density: Option<FoodDensity>,
    /// The cache says the food is not sensibly weighed by volume.
    #[serde(default)]
    pub not_weighed: bool,
    /// A person accepted the AI density once (`density_confirmed`).
    #[serde(default)]
    pub density_confirmed: bool,
    #[serde(default)]
    pub conversions: Vec<Conversion>,
}

impl FoodKnowledge {
    /// Nothing known.
    pub fn none(food_key: &str) -> FoodKnowledge {
        FoodKnowledge { food_key: food_key.to_string(), ..FoodKnowledge::default() }
    }

    /// From what weight conversion knows (`density::resolve(food_key, cached)`), the cache row's
    /// `source` (`"admin"` or `"ai"`; anything else counts as `ai`, the cautious reading), the
    /// `density_confirmed` mark and the stored conversions of the food.
    pub fn new(food_key: &str, known: &Known, cache_source: Option<&str>, density_confirmed: bool, conversions: Vec<Conversion>) -> FoodKnowledge {
        let (density, not_weighed) = match known {
            Known::Density { density, source, .. } => {
                let origin = match source {
                    DensitySource::Table | DensitySource::Exact => DensityOrigin::Table,
                    DensitySource::Cache if cache_source == Some("admin") => DensityOrigin::Admin,
                    DensitySource::Cache => DensityOrigin::Ai,
                };
                (Some(FoodDensity { grams_per_ml: *density, origin }), false)
            }
            Known::NotWeighed => (None, true),
            Known::Unknown | Known::ByBrand(_) => (None, false),
        };
        FoodKnowledge { food_key: food_key.to_string(), density, not_weighed, density_confirmed, conversions }
    }

    /// The built-in table only (no cache, no conversions).
    pub fn table(food_key: &str) -> FoodKnowledge {
        FoodKnowledge::new(food_key, &crate::density::resolve(food_key, None), None, false, vec![])
    }

    /// The same knowledge with the confirmations of an accepted suggestion applied: the AI
    /// density marked confirmed, the AI conversions made the user's.
    pub fn with_confirmed(&self, confirms: &[Confirm]) -> FoodKnowledge {
        let mut k = self.clone();
        for c in confirms {
            match c {
                Confirm::Density { .. } => k.density_confirmed = true,
                Confirm::Conversion(conv) => {
                    for mine in k.conversions.iter_mut() {
                        if mine.from_unit == conv.from_unit && mine.to_unit == conv.to_unit {
                            mine.source = ConversionSource::User;
                        }
                    }
                }
            }
        }
        k
    }
}

/// One amount of a line: the total, or one of the groups a line is shown in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub amount: Amount,
    /// Made with a density or a conversion: shown with "≈".
    pub estimate: bool,
}

impl Group {
    /// `1.5 kg`, `≈ 375 g`.
    pub fn text(&self) -> String {
        let t = self.amount.text(self.estimate);
        if self.estimate { format!("≈ {t}") } else { t }
    }
}

/// Why the amounts of a line were kept apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApartReason {
    /// A volume and a mass, and no density is known for the food.
    NoDensity,
    /// A volume and a mass, and the cache says the food is not weighed by volume.
    NotWeighed,
    /// A volume and a mass, and the density came from the AI and no person has accepted it.
    DensityUnconfirmed,
    /// A count or a word such as clove, head or bunch against another unit, without a
    /// conversion a person has confirmed.
    NeedsConversion,
    /// A package word (bottle, can, jar) against another unit.
    Package,
}

/// What a person accepts by taking a suggestion; the service stores it so the same merge is
/// made without asking next time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Confirm {
    /// Mark the food's AI density as accepted (`density_confirmed`).
    Density { food_key: String },
    /// Save this conversion with source `user`.
    Conversion(Conversion),
}

/// What a question is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionKind {
    /// Only an AI density stands between the amounts and a total.
    Density,
    /// A count or a count word needs a conversion.
    Conversion,
}

/// A suggested result for a question.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    /// The amounts after the suggestion: one group when it gives a total.
    pub groups: Vec<Group>,
    pub text: String,
    /// What is stored when the suggestion is taken.
    pub confirms: Vec<Confirm>,
}

/// A merge the rules will not make on their own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub food_key: String,
    pub kind: QuestionKind,
    /// The amounts as they stand, apart.
    pub amounts: Vec<Group>,
    pub amounts_text: String,
    pub suggestion: Option<Suggestion>,
}

/// The amount of one line, derived from its sources.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LineAmount {
    /// The total, when the rules let every amount be added (`total_min`, `total_max`,
    /// `total_unit`).
    pub total: Option<Group>,
    /// The groups the line is shown in; one (the total) when there is a total, none when no
    /// source has an amount.
    pub groups: Vec<Group>,
    /// A recipe source has no amount ("salt to taste").
    pub to_taste: bool,
    /// A hand-added source without a readable amount and nothing else to show: its text as typed.
    pub plain_text: Option<String>,
    /// The sources' notes, each once, in order.
    pub notes: Vec<String>,
    /// Why groups were kept apart (empty with a total).
    pub apart: Vec<ApartReason>,
    pub question: Option<Question>,
}

fn groups_text(groups: &[Group]) -> String {
    groups.iter().map(Group::text).collect::<Vec<_>>().join(" + ")
}

impl LineAmount {
    /// The amount as shown: `1.5 kg`, `2 + 1 cup`, `≈ 375 g`; empty when there is none.
    pub fn amount_text(&self) -> String {
        groups_text(&self.groups)
    }

    /// The line without its notes, as a destination's item title: `1.5 kg flour`, `3 onions`,
    /// `paper towels`.
    pub fn title(&self, name: &str) -> String {
        let amount = self.amount_text();
        let name = name.trim();
        if !amount.is_empty() {
            return format!("{amount} {name}");
        }
        match &self.plain_text {
            Some(p) if !self.to_taste => p.clone(),
            _ => name.to_string(),
        }
    }

    /// The whole line as shown, kept as `display_text`: the title, then the notes and "to
    /// taste" in parentheses: `2 + 1 cup onions (chopped)`, `1 tsp salt (and to taste)`.
    pub fn display_text(&self, name: &str) -> String {
        let title = self.title(name);
        let mut extra: Vec<String> = self.notes.clone();
        if self.to_taste {
            extra.push(if self.groups.is_empty() { "to taste".into() } else { "and to taste".into() });
        }
        if extra.is_empty() || (self.groups.is_empty() && self.plain_text.is_some() && !self.to_taste) {
            title
        } else {
            format!("{title} ({})", extra.join(", "))
        }
    }
}

/// The result of trying to put two groups together.
enum Step {
    Merged(Group, Vec<Confirm>),
    Blocked(ApartReason),
}

/// The density to use, or why there is none. With `allow_ai` an unconfirmed AI density is used
/// and returned as a confirmation to store.
fn density_use(know: &FoodKnowledge, allow_ai: bool) -> Result<(f64, Vec<Confirm>), ApartReason> {
    match know.density {
        Some(FoodDensity { grams_per_ml, origin: DensityOrigin::Table | DensityOrigin::Admin }) => Ok((grams_per_ml, vec![])),
        Some(FoodDensity { grams_per_ml, origin: DensityOrigin::Ai }) if know.density_confirmed => Ok((grams_per_ml, vec![])),
        Some(FoodDensity { grams_per_ml, origin: DensityOrigin::Ai }) if allow_ai => {
            Ok((grams_per_ml, vec![Confirm::Density { food_key: know.food_key.clone() }]))
        }
        Some(_) => Err(ApartReason::DensityUnconfirmed),
        None if know.not_weighed => Err(ApartReason::NotWeighed),
        None => Err(ApartReason::NoDensity),
    }
}

/// A mass or a volume in grams, with a density for the volume.
fn grams(a: &Amount, density: f64) -> Option<Amount> {
    match a.class() {
        UnitClass::Mass => in_unit_of(a, "g"),
        UnitClass::Volume => in_unit_of(a, "ml").map(|ml| Amount { min: ml.min * density, max: ml.max * density, unit: "g".into() }),
        _ => None,
    }
}

/// `a` in the unit `target` through a stored conversion: as stored (`reverse` false: from
/// `a`'s class to `target`'s) or the other way round. Conversions a person confirmed come
/// first; AI ones only with `allow_ai`, and then with a confirmation to store.
fn convert_via(a: &Amount, target: &str, know: &FoodKnowledge, allow_ai: bool, reverse: bool) -> Option<(Amount, Vec<Confirm>)> {
    let (ca, ct) = (a.class(), unit_class(target));
    let mut order: Vec<&Conversion> = know.conversions.iter().filter(|c| c.factor.is_finite() && c.factor > 0.0).collect();
    order.sort_by_key(|c| c.source != ConversionSource::User);
    for c in order {
        if c.source == ConversionSource::Ai && !allow_ai {
            continue;
        }
        let (from, to, f) = if reverse { (&c.to_unit, &c.from_unit, 1.0 / c.factor) } else { (&c.from_unit, &c.to_unit, c.factor) };
        if unit_class(from) != ca || unit_class(to) != ct {
            continue;
        }
        let Some(in_from) = in_unit_of(a, from) else { continue };
        let converted = Amount { min: in_from.min * f, max: in_from.max * f, unit: to.clone() };
        let Some(out) = in_unit_of(&converted, target) else { continue };
        let confirms = if c.source == ConversionSource::Ai { vec![Confirm::Conversion(c.clone())] } else { vec![] };
        return Some((out, confirms));
    }
    None
}

fn try_merge(a: &Group, b: &Group, know: &FoodKnowledge, allow_ai: bool) -> Step {
    let (ca, cb) = (a.amount.class(), b.amount.class());
    if ca == cb {
        if let Some(sum) = add(&a.amount, &b.amount) {
            return Step::Merged(Group { amount: sum, estimate: a.estimate || b.estimate }, vec![]);
        }
    }
    if matches!(ca, UnitClass::Package(_)) || matches!(cb, UnitClass::Package(_)) {
        return Step::Blocked(ApartReason::Package);
    }
    if ca.is_measure() && cb.is_measure() {
        return match density_use(know, allow_ai) {
            Ok((d, confirms)) => match (grams(&a.amount, d), grams(&b.amount, d)) {
                (Some(x), Some(y)) => Step::Merged(Group { amount: Amount { min: x.min + y.min, max: x.max + y.max, unit: "g".into() }, estimate: true }, confirms),
                _ => Step::Blocked(ApartReason::NoDensity),
            },
            Err(reason) => Step::Blocked(reason),
        };
    }
    // a count or a count word against another unit: only through a conversion
    let tries: [(&Group, &Group, bool); 4] = [(b, a, false), (a, b, false), (b, a, true), (a, b, true)];
    for (from, into, reverse) in tries {
        if let Some((converted, confirms)) = convert_via(&from.amount, &into.amount.unit, know, allow_ai, reverse) {
            if let Some(sum) = add(&into.amount, &converted) {
                return Step::Merged(Group { amount: sum, estimate: true }, confirms);
            }
        }
    }
    Step::Blocked(ApartReason::NeedsConversion)
}

/// Put groups together while the rules allow: first the same class (so a total stays in the
/// unit of the first source), then across classes. Returns the groups left, why the rest stay
/// apart, and the confirmations the merges needed (only with `allow_ai`).
fn reduce(mut groups: Vec<Group>, know: &FoodKnowledge, allow_ai: bool) -> (Vec<Group>, Vec<ApartReason>, Vec<Confirm>) {
    let mut confirms: Vec<Confirm> = vec![];
    for same_class_only in [true, false] {
        loop {
            let mut reasons: Vec<ApartReason> = vec![];
            let mut merged = None;
            'pairs: for i in 0..groups.len() {
                for j in i + 1..groups.len() {
                    if same_class_only && groups[i].amount.class() != groups[j].amount.class() {
                        continue;
                    }
                    match try_merge(&groups[i], &groups[j], know, allow_ai) {
                        Step::Merged(g, c) => {
                            merged = Some((i, j, g, c));
                            break 'pairs;
                        }
                        Step::Blocked(r) => {
                            if !reasons.contains(&r) {
                                reasons.push(r);
                            }
                        }
                    }
                }
            }
            match merged {
                Some((i, j, g, c)) => {
                    groups[i] = g;
                    groups.remove(j);
                    for x in c {
                        if !confirms.contains(&x) {
                            confirms.push(x);
                        }
                    }
                }
                None => {
                    if !same_class_only {
                        let groups = groups.into_iter().map(|g| Group { amount: promote(&g.amount), estimate: g.estimate }).collect();
                        return (groups, reasons, confirms);
                    }
                    break;
                }
            }
        }
    }
    unreachable!("the second pass always returns")
}

/// The line the sources of one food make, with what is known about the food. Sources are in
/// the order they were added: the first decides the unit of a total.
pub fn combine(sources: &[Source], know: &FoodKnowledge) -> LineAmount {
    let mut groups: Vec<Group> = vec![];
    let mut to_taste = false;
    let mut plain_text = None;
    let mut notes: Vec<String> = vec![];
    for s in sources {
        match s.share() {
            Some(a) => groups.push(Group { amount: a, estimate: false }),
            None if s.kind == SourceKind::Recipe => to_taste = true,
            None => {
                if plain_text.is_none() {
                    plain_text = s.raw_text.as_ref().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                }
            }
        }
        if let Some(n) = s.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            if !notes.iter().any(|x| x.eq_ignore_ascii_case(n)) {
                notes.push(n.to_string());
            }
        }
    }
    let (groups, reasons, _) = reduce(groups, know, false);
    let total = (groups.len() == 1).then(|| groups[0].clone());
    let question = if groups.len() > 1 && reasons.iter().any(|r| matches!(r, ApartReason::DensityUnconfirmed | ApartReason::NeedsConversion)) {
        let kind = if reasons.contains(&ApartReason::NeedsConversion) { QuestionKind::Conversion } else { QuestionKind::Density };
        let (sg, _, confirms) = reduce(groups.clone(), know, true);
        let suggestion = (sg.len() < groups.len()).then(|| Suggestion { text: groups_text(&sg), groups: sg, confirms });
        Some(Question { food_key: know.food_key.clone(), kind, amounts_text: groups_text(&groups), amounts: groups.clone(), suggestion })
    } else {
        None
    };
    let apart = if groups.len() > 1 { reasons } else { vec![] };
    LineAmount { total, groups, to_taste, plain_text, notes, apart, question }
}

/// An answer to a question (section 7): `{"use": "suggestion"}`, `{"use": "apart"}` or
/// `{"use": "text", "text": "4 onions"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "use")]
pub enum Answer {
    Suggestion,
    Apart,
    Text { text: String },
}

/// What an answer does.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Answered {
    /// The line after the answer (with the confirmations applied for a suggestion).
    pub line: LineAmount,
    /// Set for a text answer: the line's new `override_text`.
    pub override_text: Option<String>,
    /// To store: the density to mark accepted, the conversions to save as `user`.
    pub confirms: Vec<Confirm>,
    /// The person chose to keep the amounts apart (or took a suggestion there was none of):
    /// the service should not ask again for this line.
    pub keep_apart: bool,
}

/// Apply an answer to the question of the line `sources` make. A suggestion stores its
/// confirmations and the line is combined again with them; "apart" leaves the line as it is;
/// a text becomes the line's override (its sources are still tracked underneath). An empty
/// text is taken as "apart".
pub fn apply_answer(sources: &[Source], know: &FoodKnowledge, answer: &Answer) -> Answered {
    let line = combine(sources, know);
    match answer {
        Answer::Suggestion => match line.question.as_ref().and_then(|q| q.suggestion.as_ref()) {
            Some(s) => {
                let confirms = s.confirms.clone();
                let line = combine(sources, &know.with_confirmed(&confirms));
                Answered { line, override_text: None, confirms, keep_apart: false }
            }
            None => Answered { line, override_text: None, confirms: vec![], keep_apart: true },
        },
        Answer::Apart => Answered { line, override_text: None, confirms: vec![], keep_apart: true },
        Answer::Text { text } => {
            let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if t.is_empty() {
                Answered { line, override_text: None, confirms: vec![], keep_apart: true }
            } else {
                Answered { line, override_text: Some(t), confirms: vec![], keep_apart: false }
            }
        }
    }
}

/// `a` in the unit `target` with what may be used without asking: the unit table, a density
/// from the table, an administrator or accepted by a person, a conversion a person confirmed.
pub(crate) fn express(a: &Amount, target: &str, know: &FoodKnowledge) -> Option<(Amount, bool)> {
    if let Some(x) = in_unit_of(a, target) {
        return Some((x, false));
    }
    let (ca, ct) = (a.class(), unit_class(target));
    if ca.is_measure() && ct.is_measure() {
        let (d, _) = density_use(know, false).ok()?;
        let g = grams(a, d)?;
        let out = match ct {
            UnitClass::Mass => in_unit_of(&g, target)?,
            _ => {
                let ml = Amount { min: g.min / d, max: g.max / d, unit: "ml".into() };
                in_unit_of(&ml, target)?
            }
        };
        return Some((out, true));
    }
    for reverse in [false, true] {
        if let Some((x, _)) = convert_via(a, target, know, false, reverse) {
            return Some((x, true));
        }
    }
    None
}

/// True when `a` and `b` are the same amount, give or take rounding.
pub(crate) fn about_equal(a: f64, b: f64) -> bool {
    (a - b).abs() <= EPS.max(1e-3 * a.abs().max(b.abs()))
}
