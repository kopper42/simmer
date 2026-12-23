//! schema.org `Recipe` extraction from JSON-LD (`<script type="application/ld+json">`):
//! `@graph` arrays, arrays of types, nested `mainEntity`, `HowToStep` / `HowToSection` /
//! `ItemList` instructions, ISO 8601 durations, `recipeYield` in its usual shapes,
//! `keywords`, `recipeCategory`, `recipeCuisine`, `author`.

use serde_json::Value;

use super::html::{ld_json_scripts, recipe_card_notes, value_text};
use super::one_line;

/// One block of the method.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Instruction {
    /// A `HowToSection` name ("For the sauce").
    Section(String),
    Step(String),
    /// A `HowToTip`.
    Tip(String),
}

/// What a page's schema.org Recipe says, cleaned to plain text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LdRecipe {
    pub name: Option<String>,
    pub description: Option<String>,
    /// `recipeYield` as written (first non-empty form).
    pub yield_text: Option<String>,
    pub prep_minutes: Option<i32>,
    pub cook_minutes: Option<i32>,
    pub total_minutes: Option<i32>,
    pub ingredients: Vec<String>,
    pub instructions: Vec<Instruction>,
    pub keywords: Vec<String>,
    pub categories: Vec<String>,
    /// `recipeCuisine` ("Italian", "Thai").
    pub cuisines: Vec<String>,
    pub author: Option<String>,
    /// `image`: the first picture address (a URL, an ImageObject's `url` / `contentUrl`),
    /// as written (may be relative to the page).
    pub image: Option<String>,
    /// The "Notes" of the page's recipe card, which schema.org has no field for: read from
    /// the page's HTML by [`find_recipe`] ([`super::html::recipe_card_notes`]), one plain
    /// text per note. Empty for data from anywhere else (a file import).
    pub notes: Vec<String>,
}

/// The first schema.org Recipe in the page's JSON-LD (one with ingredients preferred), with
/// the notes of the page's recipe card.
pub fn find_recipe(html: &str) -> Option<LdRecipe> {
    let mut nodes: Vec<Value> = vec![];
    for script in ld_json_scripts(html) {
        let Some(v) = parse_ld(&script) else { continue };
        collect_recipes(&v, 0, &mut nodes);
    }
    let pick = nodes.iter().find(|n| n.get("recipeIngredient").or_else(|| n.get("ingredients")).is_some_and(|i| !list_strings(i).is_empty())).or(nodes.first())?;
    let mut r = recipe_from_node(pick);
    r.notes = recipe_card_notes(html);
    Some(r)
}

/// JSON of one script, tolerating the wrappers some sites add (`<!-- -->`, `//<![CDATA[`).
fn parse_ld(script: &str) -> Option<Value> {
    let t = script.trim();
    if let Ok(v) = serde_json::from_str(t) {
        return Some(v);
    }
    let t = t.trim_start_matches("<!--").trim_end_matches("-->").trim();
    let t = t.trim_start_matches("//<![CDATA[").trim_end_matches("//]]>").trim();
    let t = t.trim_start_matches("<![CDATA[").trim_end_matches("]]>").trim();
    // a trailing semicolon from a script template
    let t = t.trim_end_matches(';').trim();
    serde_json::from_str(t).ok()
}

/// Is `v` a schema.org Recipe node (`@type` `Recipe`, also as a URL or in an array)?
pub fn is_recipe_type(v: &Value) -> bool {
    let one = |t: &str| {
        let last = t.rsplit(['/', ':', '#']).next().unwrap_or(t);
        last.trim().eq_ignore_ascii_case("recipe")
    };
    match v.get("@type") {
        Some(Value::String(t)) => one(t),
        Some(Value::Array(a)) => a.iter().any(|t| t.as_str().is_some_and(one)),
        _ => false,
    }
}

/// Every Recipe node in `v`: top level, arrays, `@graph`, and nested objects (e.g. a
/// WebPage's `mainEntity`), at most 12 levels deep.
fn collect_recipes(v: &Value, depth: usize, out: &mut Vec<Value>) {
    if depth > 12 || out.len() > 20 {
        return;
    }
    match v {
        Value::Array(a) => a.iter().for_each(|x| collect_recipes(x, depth + 1, out)),
        Value::Object(o) => {
            if is_recipe_type(v) {
                out.push(v.clone());
                return;
            }
            for (_, x) in o {
                if x.is_object() || x.is_array() {
                    collect_recipes(x, depth + 1, out);
                }
            }
        }
        _ => {}
    }
}

/// Strings of a value that may be a string, an array of strings or objects with `name`/`text`.
fn list_strings(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => {
            let t = value_text(s);
            if t.is_empty() { vec![] } else { vec![t] }
        }
        Value::Array(a) => a.iter().flat_map(list_strings).collect(),
        Value::Object(o) => o.get("name").or_else(|| o.get("text")).map(list_strings).unwrap_or_default(),
        Value::Number(n) => vec![n.to_string()],
        _ => vec![],
    }
}

fn text_of(v: Option<&Value>) -> Option<String> {
    let s = list_strings(v?).into_iter().next()?;
    let s = one_line(&s);
    (!s.is_empty()).then_some(s)
}

/// Comma separated lists and arrays alike, trimmed, de-duplicated (case-insensitive). The
/// parts seen are kept in a set: comparing each part with all before it would cost the square
/// of their number, and a page may send a hundred thousand.
fn split_list(v: Option<&Value>) -> Vec<String> {
    let Some(v) = v else { return vec![] };
    let mut out: Vec<String> = vec![];
    let mut seen = std::collections::HashSet::new();
    for s in list_strings(v) {
        for part in s.split(',') {
            let p = one_line(part);
            if !p.is_empty() && seen.insert(p.to_ascii_lowercase()) {
                out.push(p);
            }
        }
    }
    out
}

/// The recipe of one schema.org Recipe node (a JSON object).
pub fn recipe_from_node(n: &Value) -> LdRecipe {
    let mut instructions = vec![];
    if let Some(i) = n.get("recipeInstructions") {
        collect_instructions(i, 0, &mut instructions);
    }
    let ingredients: Vec<String> = n
        .get("recipeIngredient")
        .or_else(|| n.get("ingredients"))
        .map(list_strings)
        .unwrap_or_default()
        .into_iter()
        .map(|s| one_line(&s))
        .filter(|s| !s.is_empty())
        .collect();
    let author = n.get("author").map(list_strings).map(|v| v.into_iter().map(|s| one_line(&s)).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ")).filter(|s| !s.is_empty());
    LdRecipe {
        name: text_of(n.get("name")).or_else(|| text_of(n.get("headline"))),
        description: n.get("description").and_then(|d| list_strings(d).into_iter().next()).map(|d| one_line(&d)).filter(|d| !d.is_empty()),
        yield_text: n.get("recipeYield").or_else(|| n.get("yield")).and_then(yield_text),
        prep_minutes: n.get("prepTime").and_then(Value::as_str).and_then(duration_minutes),
        cook_minutes: n.get("cookTime").and_then(Value::as_str).and_then(duration_minutes),
        total_minutes: n.get("totalTime").and_then(Value::as_str).and_then(duration_minutes),
        ingredients,
        instructions,
        keywords: split_list(n.get("keywords")),
        categories: split_list(n.get("recipeCategory")),
        cuisines: split_list(n.get("recipeCuisine")),
        author,
        image: n.get("image").and_then(|v| image_url(v, 0)),
        notes: vec![],
    }
}

/// The first picture address of a schema.org `image` value: a string, an ImageObject
/// (`url` or `contentUrl`), or an array of either.
fn image_url(v: &Value, depth: usize) -> Option<String> {
    if depth > 4 {
        return None;
    }
    match v {
        Value::String(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty() && s.len() <= 2000),
        Value::Array(a) => a.iter().find_map(|x| image_url(x, depth + 1)),
        Value::Object(o) => o.get("url").or_else(|| o.get("contentUrl")).and_then(|x| image_url(x, depth + 1)),
        _ => None,
    }
}

fn type_is(v: &Value, name: &str) -> bool {
    match v.get("@type") {
        Some(Value::String(t)) => t.rsplit(['/', ':']).next().is_some_and(|t| t.eq_ignore_ascii_case(name)),
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).any(|t| t.rsplit(['/', ':']).next().is_some_and(|t| t.eq_ignore_ascii_case(name))),
        _ => false,
    }
}

fn collect_instructions(v: &Value, depth: usize, out: &mut Vec<Instruction>) {
    if depth > 8 {
        return;
    }
    match v {
        Value::String(s) => {
            // one string: one step per line (sites put the whole method in one text)
            for line in value_text(s).lines() {
                let l = one_line(line);
                if !l.is_empty() {
                    out.push(Instruction::Step(l));
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_instructions(x, depth + 1, out)),
        Value::Object(o) => {
            if type_is(v, "HowToSection") {
                if let Some(name) = text_of(o.get("name")) {
                    out.push(Instruction::Section(name));
                }
                if let Some(items) = o.get("itemListElement") {
                    collect_instructions(items, depth + 1, out);
                }
                return;
            }
            if type_is(v, "HowToTip") {
                if let Some(t) = o.get("text").or_else(|| o.get("name")).and_then(Value::as_str).map(|t| one_line(&value_text(t))).filter(|t| !t.is_empty()) {
                    out.push(Instruction::Tip(t));
                }
                return;
            }
            if let Some(t) = o.get("text").and_then(Value::as_str).map(value_text) {
                for line in t.lines() {
                    let l = one_line(line);
                    if !l.is_empty() {
                        out.push(Instruction::Step(l));
                    }
                }
                // HowToStep may carry directions and tips as well
                if let Some(items) = o.get("itemListElement") {
                    collect_instructions(items, depth + 1, out);
                }
                return;
            }
            if let Some(items) = o.get("itemListElement") {
                collect_instructions(items, depth + 1, out);
                return;
            }
            if let Some(n) = o.get("name").and_then(Value::as_str).map(|t| one_line(&value_text(t))).filter(|t| !t.is_empty()) {
                out.push(Instruction::Step(n));
            }
        }
        _ => {}
    }
}

/// `recipeYield` as written: a number, a string, or the most descriptive entry of an array
/// (sites often send `["4", "4 servings"]`).
fn yield_text(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(one_line(&value_text(s))).filter(|s| !s.is_empty()),
        Value::Array(a) => {
            let all: Vec<String> = a.iter().filter_map(yield_text).collect();
            all.iter().find(|s| s.chars().any(char::is_alphabetic)).or(all.first()).cloned()
        }
        Value::Object(o) => o.get("value").and_then(yield_text).map(|q| match o.get("unitText").and_then(Value::as_str) {
            Some(u) => format!("{q} {u}"),
            None => q,
        }),
        _ => None,
    }
}

/// Servings from a yield text, only when it is one plain number of servings: a bare
/// number ("4"), or a text that speaks of servings, portions or people and holds exactly one
/// number ("4 servings", "Serves 6"). A range ("Serves 4-6", "5 - 6 people"), several numbers
/// or anything else ("1 loaf", "12 cookies") is not, and gives `None` (the text is then kept
/// as the servings text).
pub fn servings_from_yield(text: &str) -> Option<i32> {
    let t = text.trim().to_lowercase();
    if !t.is_empty() && t.len() < 6 && t.bytes().all(|b| b.is_ascii_digit()) {
        return t.parse().ok().filter(|n| (1..=1000).contains(n));
    }
    let words = ["serving", "serves", "serve", "portion", "people", "persons", "person", "personen", "portionen", "makes enough for"];
    if !words.iter().any(|w| t.contains(w)) {
        return None;
    }
    // a fraction, a decimal or a range is not one plain number
    if t.contains(['/', '.', ',', '½', '¼', '¾']) || t.contains(" to ") || t.contains(" or ") {
        return None;
    }
    let numbers: Vec<&str> = t.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).collect();
    match numbers.as_slice() {
        [n] if n.len() < 6 => n.parse().ok().filter(|n| (1..=1000).contains(n)),
        _ => None,
    }
}

/// ISO 8601 duration (`PT1H30M`, `P0DT0H20M`, `PT90M`, `PT0.5H`, `P1DT2H`, `PT15M30S`) in
/// whole minutes (seconds rounded). Also accepts a plain text duration ("45 minutes") as
/// some sites send. `None` when it cannot be read.
pub fn duration_minutes(s: &str) -> Option<i32> {
    let t = s.trim();
    let upper = t.to_ascii_uppercase();
    let Some(rest) = upper.strip_prefix('P') else {
        return crate::cooklang::parse_duration_minutes(t).filter(|m| *m >= 0);
    };
    let mut total = 0f64;
    let mut num = String::new();
    let mut in_time = false;
    let mut any = false;
    for c in rest.chars() {
        match c {
            '0'..='9' | '.' | ',' => num.push(if c == ',' { '.' } else { c }),
            'T' => {
                if !num.is_empty() {
                    return None;
                }
                in_time = true;
            }
            'Y' | 'M' | 'W' | 'D' | 'H' | 'S' => {
                let v: f64 = num.parse().ok()?;
                num.clear();
                any = true;
                total += match (c, in_time) {
                    ('Y', false) => v * 525_600.0,
                    ('M', false) => v * 43_200.0,
                    ('W', false) => v * 10_080.0,
                    ('D', false) => v * 1_440.0,
                    ('H', true) => v * 60.0,
                    ('M', true) => v,
                    ('S', true) => v / 60.0,
                    _ => return None,
                };
            }
            _ => return None,
        }
    }
    if !num.is_empty() || !any || !total.is_finite() || total > i32::MAX as f64 {
        return None;
    }
    Some(total.round() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn iso_durations() {
        assert_eq!(duration_minutes("PT15M"), Some(15));
        assert_eq!(duration_minutes("PT1H30M"), Some(90));
        assert_eq!(duration_minutes("P0DT0H20M"), Some(20));
        assert_eq!(duration_minutes("PT90M"), Some(90));
        assert_eq!(duration_minutes("PT0.5H"), Some(30));
        assert_eq!(duration_minutes("P1DT2H"), Some(1560));
        assert_eq!(duration_minutes("PT15M30S"), Some(16));
        assert_eq!(duration_minutes("PT45S"), Some(1));
        assert_eq!(duration_minutes("P0Y0M0DT0H35M0.000S"), Some(35));
        assert_eq!(duration_minutes("pt10m"), Some(10));
        assert_eq!(duration_minutes("PT0M"), Some(0));
        assert_eq!(duration_minutes("45 minutes"), Some(45));
        for bad in ["P", "PT", "PTM", "PT10", "P10H", "PT1X", "hello", "", "PT1H-5M"] {
            assert_eq!(duration_minutes(bad), None, "{bad}");
        }
    }

    #[test]
    fn yields() {
        assert_eq!(yield_text(&json!(4)).as_deref(), Some("4"));
        assert_eq!(yield_text(&json!(["4", "4 servings"])).as_deref(), Some("4 servings"));
        assert_eq!(yield_text(&json!("Serves 6")).as_deref(), Some("Serves 6"));
        assert_eq!(yield_text(&json!({"@type": "QuantitativeValue", "value": 2, "unitText": "loaves"})).as_deref(), Some("2 loaves"));
        assert_eq!(servings_from_yield("4"), Some(4));
        assert_eq!(servings_from_yield("4 servings"), Some(4));
        assert_eq!(servings_from_yield("Makes 4 portions"), Some(4));
        // a range is not read as its first number; it stays text
        assert_eq!(servings_from_yield("Serves 4-6"), None);
        assert_eq!(servings_from_yield("5 - 6 people"), None);
        assert_eq!(servings_from_yield("4 to 6 servings"), None);
        assert_eq!(servings_from_yield("12 cookies"), None);
        assert_eq!(servings_from_yield("14–16 4-inch pancakes"), None);
        assert_eq!(servings_from_yield("1 loaf"), None);
        assert_eq!(servings_from_yield("0"), None);
        assert_eq!(servings_from_yield("serves many"), None);
    }

    #[test]
    fn graph_types_and_instruction_shapes() {
        let html = r#"<script type="application/ld+json">{"@context":"https://schema.org","@graph":[
            {"@type":"WebSite","name":"Site"},
            {"@type":["Recipe","NewsArticle"],"name":"Tomato &amp; Bean Soup","description":"<p>Warming.</p>",
             "author":[{"@type":"Person","name":"Ann"},{"@type":"Person","name":"Bo"}],
             "recipeYield":["4","4 bowls"],"prepTime":"PT10M","cookTime":"PT1H","totalTime":"PT1H10M",
             "keywords":"soup, vegan, Soup","recipeCategory":["Dinner"],"recipeCuisine":"Italian, Nordic",
             "recipeIngredient":["1 can beans","2 tomatoes"],
             "recipeInstructions":[
               {"@type":"HowToSection","name":"Base","itemListElement":[{"@type":"HowToStep","text":"Chop the tomatoes."}]},
               {"@type":"HowToSection","name":"Finish","itemListElement":[{"@type":"HowToStep","name":"Simmer","text":"Add beans &amp; simmer."},{"@type":"HowToTip","text":"Freezes well."}]}
             ]}]}</script>"#;
        let r = find_recipe(html).unwrap();
        assert_eq!(r.name.as_deref(), Some("Tomato & Bean Soup"));
        assert_eq!(r.description.as_deref(), Some("Warming."));
        assert_eq!(r.author.as_deref(), Some("Ann, Bo"));
        assert_eq!(r.yield_text.as_deref(), Some("4 bowls"));
        assert_eq!((r.prep_minutes, r.cook_minutes, r.total_minutes), (Some(10), Some(60), Some(70)));
        assert_eq!(r.keywords, vec!["soup", "vegan"]);
        assert_eq!(r.categories, vec!["Dinner"]);
        assert_eq!(r.cuisines, vec!["Italian", "Nordic"]);
        assert_eq!(r.ingredients, vec!["1 can beans", "2 tomatoes"]);
        assert_eq!(
            r.instructions,
            vec![
                Instruction::Section("Base".into()),
                Instruction::Step("Chop the tomatoes.".into()),
                Instruction::Section("Finish".into()),
                Instruction::Step("Add beans & simmer.".into()),
                Instruction::Tip("Freezes well.".into()),
            ]
        );
    }

    #[test]
    fn other_shapes() {
        // a plain string method, nested mainEntity, legacy `ingredients`, a URL type
        let html = r#"<script type="application/ld+json">
            {"@type":"WebPage","mainEntity":{"@type":"http://schema.org/Recipe","name":"Toast",
             "ingredients":["2 slices bread"],"recipeInstructions":"Toast the bread.\nButter it."}}</script>"#;
        let r = find_recipe(html).unwrap();
        assert_eq!(r.name.as_deref(), Some("Toast"));
        assert_eq!(r.instructions, vec![Instruction::Step("Toast the bread.".into()), Instruction::Step("Butter it.".into())]);
        assert_eq!(r.ingredients, vec!["2 slices bread"]);
        // several scripts: the one with ingredients wins; broken JSON is skipped
        let html = r#"<script type="application/ld+json">{oops</script>
            <script type="application/ld+json">[{"@type":"Recipe","name":"Empty"},{"@type":"Recipe","name":"Full","recipeIngredient":["1 egg"],
            "recipeInstructions":[{"@type":"ItemList","itemListElement":[{"@type":"HowToStep","text":"Boil the egg."}]}]}]</script>"#;
        let r = find_recipe(html).unwrap();
        assert_eq!(r.name.as_deref(), Some("Full"));
        assert_eq!(r.instructions, vec![Instruction::Step("Boil the egg.".into())]);
        assert!(find_recipe(r#"<script type="application/ld+json">{"@type":"Article","name":"x"}</script>"#).is_none());
        assert!(find_recipe("<p>no data</p>").is_none());
    }

    #[test]
    fn many_keywords_are_deduplicated_with_a_set() {
        // a hundred thousand different keywords (quadratic de-duplication took minutes here),
        // case-insensitive duplicates dropped, first spelling kept
        let kw: Vec<String> = (0..100_000).map(|i| format!("k{i}")).collect();
        let html = format!(r#"<script type="application/ld+json">{{"@type":"Recipe","name":"x","keywords":"{}, K1, k2","recipeCategory":["A","a"]}}</script>"#, kw.join(","));
        let r = find_recipe(&html).unwrap();
        assert_eq!(r.keywords.len(), 100_000);
        assert_eq!(r.categories, vec!["A"]);
    }
}
