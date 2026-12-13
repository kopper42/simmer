//! Exports of other recipe apps, read by Import (docs/BACKUP.md, "Exports from other apps").
//!
//! Each adapter reads one app's recipe file into the schema.org shape the draft converter
//! knows ([`LdRecipe`]); [`to_cook`] then converts it without AI
//! ([`crate::draft::convert::structured_draft_from`]) and writes the `.cook` text with the
//! create path's own serialiser ([`crate::service::build_source`]). The staging area
//! (`src/backup.rs`) finds the files, reads the pictures and stages the result as if a
//! `.cook` file had been uploaded, so everything after that is the ordinary Import.
//!
//! * [`schemaorg`]: schema.org Recipe JSON (a Recipe, an array of them, an `@graph`), also
//!   Nextcloud Cookbook's `recipe.json` (picture `full.jpg` beside it).
//! * [`mealie`]: Mealie's `recipes/<slug>/<slug>.json` (picture `images/original.*`).
//! * [`tandoor`]: Tandoor's `recipe.json` inside one zip per recipe (picture `image.*`).
//! * [`paprika`]: Paprika's gzipped `.paprikarecipe` (picture in `photo_data`).
//!
//! Nothing is invented: a quantity, time or number of servings is taken only when the file
//! states it. What is left out or guessed is a note of the recipe.

pub mod mealie;
pub mod paprika;
pub mod schemaorg;
pub mod tandoor;

use std::collections::HashSet;

use serde_json::Value;

use crate::draft::convert::{structured_draft_from, Material};
use crate::draft::jsonld::{Instruction, LdRecipe};

/// The app a recipe file came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    Paprika,
    Mealie,
    Tandoor,
    NextcloudCookbook,
    SchemaOrg,
}

impl Format {
    /// The name in the report (`converted.format`).
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Paprika => "paprika",
            Format::Mealie => "mealie",
            Format::Tandoor => "tandoor",
            Format::NextcloudCookbook => "nextcloud-cookbook",
            Format::SchemaOrg => "schema-org",
        }
    }
}

/// One recipe read from another app's file, before it is converted to Cooklang.
#[derive(Debug, Clone)]
pub struct ConvertedRecipe {
    pub format: Format,
    pub ld: LdRecipe,
    /// The http(s) link to the original (the recipe's `source`).
    pub source_url: Option<String>,
    /// The picture's bytes when the file carries them (Paprika's `photo_data`, a `data:` URL).
    pub picture: Option<Vec<u8>>,
    /// Where the picture file is, relative to the folder of the recipe file, without its
    /// extension (`full`, `images/original`, `image`); tried in order with `.jpg`, `.jpeg`,
    /// `.png` and `.webp`.
    pub picture_files: Vec<&'static str>,
    /// The picture as a link (never downloaded): noted when no picture file is found.
    pub picture_link: Option<String>,
    /// What was left out or guessed while reading the file.
    pub notes: Vec<String>,
    /// The entry it came from, for the report (`recipes/x/x.json`, `export.zip: a.zip`).
    pub origin_name: String,
}

impl ConvertedRecipe {
    fn new(format: Format, origin_name: &str) -> Self {
        ConvertedRecipe { format, ld: LdRecipe::default(), source_url: None, picture: None, picture_files: vec![], picture_link: None, notes: vec![], origin_name: origin_name.to_string() }
    }

    /// Note what of the file is not taken over (`what`: the names of the fields that hold
    /// something), as one sentence.
    fn left_out(&mut self, what: &[&str]) {
        if !what.is_empty() {
            self.notes.push(format!("Not taken over: {}.", what.join(", ")));
        }
    }

    /// The note for a recipe whose picture is only a link (no picture file was found).
    pub fn picture_link_note(&self) -> Option<String> {
        let l = self.picture_link.as_deref().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("data:"))?;
        let shown: String = l.chars().take(200).collect();
        Some(format!("The picture is a link ({shown}); it was not downloaded."))
    }
}

/// The file names tried for a picture: every name of `picture_files` with each extension.
pub const PICTURE_EXTS: [&str; 4] = ["jpg", "jpeg", "png", "webp"];

/// Is `name` (an entry's path) one of the picture files of an app's export, by its last
/// components: `full.<ext>` (Nextcloud Cookbook), `images/original.<ext>` (Mealie),
/// `image.<ext>` (Tandoor)?
pub fn is_format_picture(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let mut parts = lower.rsplit('/');
    let Some(file) = parts.next() else { return false };
    let Some((stem, ext)) = file.rsplit_once('.') else { return false };
    if !PICTURE_EXTS.contains(&ext) {
        return false;
    }
    match stem {
        "full" | "image" => true,
        "original" => parts.next() == Some("images"),
        _ => false,
    }
}

/// The recipes of a JSON document of one of the formats, or why it is not one. `entry` is
/// its name in the upload (the file name decides between schema.org and Nextcloud Cookbook,
/// whose `recipe.json` is schema.org).
pub fn from_json(v: &Value, entry: &str) -> Result<Vec<ConvertedRecipe>, String> {
    let nodes = schemaorg::nodes(v);
    if !nodes.is_empty() {
        let base = entry.rsplit('/').next().unwrap_or(entry);
        let format = if base.eq_ignore_ascii_case("recipe.json") { Format::NextcloudCookbook } else { Format::SchemaOrg };
        let many = nodes.len() > 1;
        return Ok(nodes
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                let name = if many { format!("{entry} (recipe {})", i + 1) } else { entry.to_string() };
                schemaorg::convert(n, format, &name)
            })
            .collect());
    }
    let Some(o) = v.as_object() else {
        return Err("a JSON file that is not a recipe (no schema.org Recipe in it)".into());
    };
    if o.get("@type").is_none() {
        if o.get("steps").is_some_and(Value::is_array) && (o.contains_key("working_time") || o.contains_key("waiting_time") || o.contains_key("servings")) {
            return Ok(vec![tandoor::convert(v, entry)]);
        }
        if o.get("recipeIngredient").or_else(|| o.get("recipeInstructions")).is_some_and(Value::is_array) {
            return Ok(vec![mealie::convert(v, entry)]);
        }
        if o.get("ingredients").or_else(|| o.get("directions")).is_some_and(Value::is_string) {
            return Ok(vec![paprika::convert(v, entry)]);
        }
    }
    Err("a JSON file that is not a recipe (not a schema.org Recipe, and not a recipe of Paprika, Mealie, Tandoor or Nextcloud Cookbook)".into())
}

/// A converted recipe as Cooklang.
#[derive(Debug, Clone)]
pub struct Cooked {
    pub title: String,
    pub text: String,
    /// The converter's warnings (without its first, general line) and the notes of the
    /// adapter.
    pub warnings: Vec<String>,
}

/// Convert to the `.cook` text the create path would write for it. `picture`: the
/// repository path of its staged picture (`images/<hh>/<sha256>.<ext>`), written as `image`.
pub fn to_cook(c: &ConvertedRecipe, picture: Option<&str>) -> Result<Cooked, String> {
    if c.ld.name.as_deref().is_none_or(|n| n.trim().is_empty()) {
        return Err("the recipe has no name; it was not converted".into());
    }
    let conv = structured_draft_from(&c.ld, "", Material::File).ok_or_else(|| "the recipe has neither ingredients nor steps; it was not converted".to_string())?;
    let mut draft = conv.draft;
    draft.source = c.source_url.clone();
    draft.image = picture.map(str::to_string);
    let input = draft.to_input();
    let text = crate::service::build_source(&input).map_err(|e| format!("cannot be written as a Cooklang file ({e})"))?;
    // the converter's first line says that the recipe was converted without AI and the
    // ingredients should be checked: the same for every recipe, so the report says it once
    // (`converted` itself), and only what is particular to this recipe is listed
    let mut warnings: Vec<String> = conv.warnings.into_iter().skip(1).collect();
    warnings.extend(c.notes.iter().cloned());
    Ok(Cooked { title: draft.title, text, warnings })
}

/// A free file name for a converted recipe, from its title (the create path's rule,
/// [`crate::service::slugify`]): `<slug>.cook`, else `<slug>-2.cook`, ... `used` holds the
/// lowercased names taken so far.
pub fn file_name(title: &str, used: &mut HashSet<String>) -> String {
    let stem = crate::service::slugify(title);
    let stem = if stem.is_empty() { crate::service::fallback_stem(title) } else { stem };
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{stem}.cook") } else { format!("{stem}-{n}.cook") };
        if used.insert(name.to_lowercase()) {
            return name;
        }
        n += 1;
    }
}

// ----- small helpers of the adapters -------------------------------------------------------------

/// Collapse whitespace; `None` when nothing is left.
pub(crate) fn clean(s: &str) -> Option<String> {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty()).then_some(t)
}

/// A string field, cleaned.
pub(crate) fn text(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).and_then(clean)
}

/// `name` of an object (Mealie's `{name}`, Tandoor's `{name}`), or a plain string.
pub(crate) fn name_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => clean(s),
        Value::Object(o) => text(o.get("name")),
        _ => None,
    }
}

/// The names of a list of `{name}` objects or strings, without repeats.
pub(crate) fn names(v: Option<&Value>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for n in v.and_then(Value::as_array).into_iter().flatten().filter_map(name_of) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&n)) {
            out.push(n);
        }
    }
    out
}

/// An http(s) link, as it may be the recipe's `source`.
pub(crate) fn http_url(s: Option<&str>) -> Option<String> {
    let t = s?.trim();
    let lower = t.to_ascii_lowercase();
    ((lower.starts_with("http://") || lower.starts_with("https://")) && t.len() > 8 && t.len() <= 2000 && !t.chars().any(char::is_whitespace)).then(|| t.to_string())
}

/// A number given as a JSON number or a numeric string.
pub(crate) fn number(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|f| f.is_finite())
}

/// A quantity as a recipe writes it: `2`, `0.5`, `1.25` (at most three decimals).
pub(crate) fn amount_text(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e12 {
        return format!("{}", f as i64);
    }
    let s = format!("{f:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Whole minutes from a number of minutes (0 and less: none).
pub(crate) fn minutes(v: Option<&Value>) -> Option<i32> {
    number(v).filter(|m| *m > 0.0 && *m < 1e6).map(|m| m.round() as i32)
}

/// A free text or ISO 8601 duration ("30 Minutes", "1 hour 15 minutes", "PT1H") in minutes;
/// `None` when it cannot be read.
pub(crate) fn duration(v: Option<&Value>) -> Option<i32> {
    match v? {
        Value::String(s) => crate::draft::jsonld::duration_minutes(s).filter(|m| *m > 0),
        n @ Value::Number(_) => minutes(Some(n)),
        _ => None,
    }
}

/// Steps from a block of text: one step per non-empty line.
pub(crate) fn line_steps(s: &str, out: &mut Vec<Instruction>) {
    for line in s.lines() {
        if let Some(l) = clean(line) {
            out.push(Instruction::Step(l));
        }
    }
}

/// The bytes of a `data:image/...;base64,` URL.
pub(crate) fn data_url_bytes(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let rest = s.trim().strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if !meta.ends_with(";base64") || !meta.starts_with("image/") {
        return None;
    }
    base64_bytes(data)
        .or_else(|| base64::engine::general_purpose::URL_SAFE.decode(data.trim()).ok())
}

/// Standard base64, ignoring whitespace and line breaks.
pub(crate) fn base64_bytes(s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.is_empty() {
        return None;
    }
    base64::engine::general_purpose::STANDARD.decode(compact.as_bytes()).ok()
}

/// Does a JSON value hold anything (not null, not empty, not zero)?
pub(crate) fn has_content(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(a)) => a.iter().any(|x| has_content(Some(x))),
        Some(Value::Object(o)) => o.iter().any(|(k, x)| !k.starts_with('@') && k != "id" && has_content(Some(x))),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::Bool(b)) => *b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picture_names() {
        for yes in ["x/full.jpg", "full.JPG", "recipes/a/images/original.webp", "image.png", "a/image.jpeg"] {
            assert!(is_format_picture(yes), "{yes}");
        }
        for no in ["x/thumb.jpg", "x/thumb16.jpg", "recipes/a/images/min-original.webp", "original.jpg", "x/full.gif", "images/ab/abc.jpg"] {
            assert!(!is_format_picture(no), "{no}");
        }
    }

    #[test]
    fn amounts_and_times() {
        assert_eq!(amount_text(2.0), "2");
        assert_eq!(amount_text(0.5), "0.5");
        assert_eq!(amount_text(1.333333), "1.333");
        assert_eq!(duration(Some(&json!("30 Minutes"))), Some(30));
        assert_eq!(duration(Some(&json!("1 hour 15 minutes"))), Some(75));
        assert_eq!(duration(Some(&json!("1h 5min"))), Some(65));
        assert_eq!(duration(Some(&json!("PT20M"))), Some(20));
        assert_eq!(duration(Some(&json!("a while"))), None);
        assert_eq!(duration(Some(&json!(""))), None);
    }

    #[test]
    fn file_names_are_unique() {
        let mut used = HashSet::new();
        assert_eq!(file_name("Crème Brûlée", &mut used), "creme-brulee.cook");
        assert_eq!(file_name("Creme brulee", &mut used), "creme-brulee-2.cook");
        assert!(file_name("日本", &mut used).starts_with("recipe-"));
    }

    #[test]
    fn detection() {
        assert!(from_json(&json!({"name": "x"}), "a.json").is_err());
        assert!(from_json(&json!([1, 2]), "a.json").is_err());
        assert_eq!(from_json(&json!({"@type": "Recipe", "name": "A"}), "d/recipe.json").unwrap()[0].format, Format::NextcloudCookbook);
        assert_eq!(from_json(&json!({"@graph": [{"@type": "Recipe", "name": "A"}, {"@type": ["Recipe"], "name": "B"}]}), "a.json").unwrap().len(), 2);
        assert_eq!(from_json(&json!({"name": "A", "recipeIngredient": [], "slug": "a"}), "a.json").unwrap()[0].format, Format::Mealie);
        assert_eq!(from_json(&json!({"name": "A", "steps": [], "working_time": 5}), "recipe.json").unwrap()[0].format, Format::Tandoor);
        assert_eq!(from_json(&json!({"name": "A", "ingredients": "1 egg", "directions": "Boil."}), "a.json").unwrap()[0].format, Format::Paprika);
    }
}
