//! Tag and category labels spelled differently from an existing label of the same kind
//! (docs/RECIPE_WARNINGS.md, code `label_spelling`).
//!
//! Two spellings are the same label here when they are equal after lowercasing, treating
//! `-` and `_` as spaces and collapsing runs of whitespace ("make-ahead", "Make ahead",
//! "make_ahead"). "pasta" and "pasta maker" stay different.
//!
//! The existing labels are the declared ones (the definitions file, or legacy database-only
//! definitions) and the spellings that *other* recipes use: the recipe being checked is left
//! out by its path and by its persistent `id`, because the index still holds its previous
//! spelling while it is being edited (and already holds the new one right after a save).
//! The suggested spelling follows the display-name rule of `db::refresh_label_names`: the
//! definition's spelling, else the spelling most other recipes use, a tie going to the one
//! that sorts first by code point.

use std::collections::{BTreeSet, HashMap};

use uuid::Uuid;

use crate::cooklang::{Recipe, CATEGORY_KEYS, TAG_KEYS};
use crate::db;
use crate::models::RecipeWarning;

use super::AppService;

/// Warning code: a tag or category spelled differently from an existing one.
pub const LABEL_SPELLING: &str = "label_spelling";

/// The comparison key of a label: lowercase, `-`/`_` as spaces, whitespace collapsed.
pub(crate) fn label_key(name: &str) -> String {
    let lowered = name.to_lowercase().replace(['-', '_'], " ");
    lowered.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Existing spellings of one label key.
#[derive(Default)]
struct Known {
    /// Declared (defined) spellings.
    defined: BTreeSet<String>,
    /// Spelling -> number of recipes using it: the other recipes, plus this recipe's own
    /// spellings (added before [`Known::suggestion`] is asked).
    used: HashMap<String, i64>,
}

impl Known {
    /// The spelling a recipe should use, or None when `own` is already fine: the defined
    /// spelling, else the winner of `used` by the rule of `db::refresh_label_names`
    /// (most recipes, a tie to the first by code point). Since `used` counts this recipe
    /// too, it is warned only when its spelling loses, i.e. would not be the display name.
    fn suggestion(&self, own: &str) -> Option<(&str, bool)> {
        if !self.defined.is_empty() {
            if self.defined.contains(own) {
                return None;
            }
            // BTreeSet: the first defined spelling by code point (only several when the
            // file defines e.g. both "make ahead" and "make-ahead")
            return self.defined.iter().next().map(|s| (s.as_str(), true));
        }
        let best = self.used.iter().max_by(|(a, na), (b, nb)| na.cmp(nb).then_with(|| b.cmp(a)))?.0;
        (best != own).then_some((best.as_str(), false))
    }
}

impl AppService {
    /// The `label_spelling` check. `path` is the planned path, `editing_path` the current
    /// path of the recipe being edited (None for a new recipe); the recipe is left out of the
    /// comparison at both, and by its persistent `id`. With the `.cook` text `src`, warnings
    /// carry the position of the label in the front matter or `>>` lines (else null).
    pub async fn label_warnings_in(&self, recipe: &Recipe, src: Option<&str>, path: &str, editing_path: Option<&str>) -> Vec<RecipeWarning> {
        let d = recipe.derive(path);
        if d.tags.is_empty() && d.categories.is_empty() {
            return vec![];
        }
        let own_id = recipe
            .metadata
            .iter()
            .find(|(k, _)| k.trim().eq_ignore_ascii_case("id"))
            .and_then(|(_, v)| v.as_str())
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let own_paths: Vec<&str> = std::iter::once(path).chain(editing_path).collect();
        let wanted: BTreeSet<(String, String)> = [("tag", &d.tags), ("category", &d.categories)]
            .iter()
            .flat_map(|(kind, names)| names.iter().map(move |n| (kind.to_string(), label_key(n))))
            .collect();
        // every spelling other recipes use of the labels that can be these, with its count,
        // and every definition among them
        let odd = odd_kinds(&wanted);
        let rows = db::label_spellings(&self.pool, &own_paths, own_id, &|kind, name| may_be_wanted_in(&wanted, &odd, kind, name)).await;
        let Ok(rows) = rows else { return vec![] };

        let mut known: HashMap<(String, String), Known> = HashMap::new();
        for r in rows {
            let key = (r.kind, label_key(&r.spelling));
            if !wanted.contains(&key) {
                continue;
            }
            let k = known.entry(key).or_default();
            if r.defined {
                k.defined.insert(r.spelling);
            } else {
                *k.used.entry(r.spelling).or_insert(0) += r.n;
            }
        }

        // this recipe's own spellings count too (only for labels that exist elsewhere: the
        // sole user of a label is never warned)
        for (kind, names) in [("tag", &d.tags), ("category", &d.categories)] {
            for name in names {
                if let Some(k) = known.get_mut(&(kind.to_string(), label_key(name))) {
                    *k.used.entry(name.clone()).or_insert(0) += 1;
                }
            }
        }

        let mut out = vec![];
        for (kind, names, keys) in [("tag", &d.tags, TAG_KEYS), ("category", &d.categories, CATEGORY_KEYS)] {
            // the places of the list items, found once for all the names of this kind
            let mut places: Option<Places> = None;
            for name in names {
                let Some(k) = known.get(&(kind.to_string(), label_key(name))) else { continue };
                let Some((want, defined)) = k.suggestion(name) else { continue };
                let how = if defined { "defined as" } else { "already used as" };
                let (line, column) = match src.and_then(|s| places.get_or_insert_with(|| Places::new(s, keys)).locate(name)) {
                    Some((l, c)) => (Some(l), Some(c)),
                    None => (None, None),
                };
                out.push(RecipeWarning {
                    code: LABEL_SPELLING.into(),
                    message: format!("The {kind} \"{name}\" is {how} \"{want}\"; write \"{want}\" so there is one spelling."),
                    line,
                    column,
                });
            }
        }
        out
    }
}

#[cfg(feature = "testing")]
impl AppService {
    /// The rows the `label_spelling` check uses (those whose kind and [`label_key`] it asks
    /// about), as (kind, spelling, n, defined) sorted, read by `db::label_spellings` with the
    /// check's filter (`reference` false) or by the read of every label it replaced
    /// (`db::testing::reference::label_spellings`). For the parity test; never used by the server.
    pub async fn label_rows_for_test(&self, recipe: &Recipe, path: &str, editing_path: Option<&str>, reference: bool) -> Vec<(String, String, i64, bool)> {
        let d = recipe.derive(path);
        let own_id = recipe
            .metadata
            .iter()
            .find(|(k, _)| k.trim().eq_ignore_ascii_case("id"))
            .and_then(|(_, v)| v.as_str())
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        let own_paths: Vec<&str> = std::iter::once(path).chain(editing_path).collect();
        let wanted: BTreeSet<(String, String)> = [("tag", &d.tags), ("category", &d.categories)]
            .iter()
            .flat_map(|(kind, names)| names.iter().map(move |n| (kind.to_string(), label_key(n))))
            .collect();
        let rows = if reference {
            db::testing::reference::label_spellings(&self.pool, &own_paths, own_id).await
        } else {
            db::label_spellings(&self.pool, &own_paths, own_id, &|kind, name| may_be_wanted(&wanted, kind, name)).await
        };
        let mut out: Vec<(String, String, i64, bool)> = rows
            .unwrap()
            .into_iter()
            .filter(|r| wanted.contains(&(r.kind.clone(), label_key(&r.spelling))))
            .map(|r| (r.kind, r.spelling, r.n, r.defined))
            .collect();
        out.sort();
        out
    }
}

/// Whether a label row (`kind`, stored `name`) can carry a spelling whose [`label_key`] is
/// in `wanted`, so [`db::label_spellings`] must read its spellings. Each spelling of the row
/// equals `name` without regard to case, by the database's lowercasing (see there):
///
/// * on SQLite that is `str::to_lowercase`, and [`label_key`] depends only on it, so every
///   spelling has the key of `name`;
/// * on Postgres `lower` may differ from `str::to_lowercase` for letters outside ASCII (the
///   database's locale, a final sigma, dotted capital I), but two ASCII strings with the same
///   `lower` are the same up to ASCII case in any locale, hence have the same key. A spelling
///   outside ASCII has a key outside ASCII, since no letter but the Kelvin sign lowercases
///   to ASCII only (`only_the_kelvin_sign_lowercases_into_ascii`), and the Kelvin sign's
///   `lower` is `k` or itself.
///
/// So the row is read when its name has a wanted key, when its name is not ASCII, or when a
/// wanted key of its kind is not ASCII (then every row of the kind). This only decides what
/// is read: the rows are compared by [`label_key`] afterwards, exactly as before.
#[cfg(feature = "testing")]
fn may_be_wanted(wanted: &BTreeSet<(String, String)>, kind: &str, name: &str) -> bool {
    may_be_wanted_in(wanted, &odd_kinds(wanted), kind, name)
}

/// The kinds that have a wanted key outside ASCII (read once, not once per row).
fn odd_kinds(wanted: &BTreeSet<(String, String)>) -> BTreeSet<String> {
    wanted.iter().filter(|(_, w)| !w.is_ascii()).map(|(k, _)| k.clone()).collect()
}

/// [`may_be_wanted`] with [`odd_kinds`] worked out.
fn may_be_wanted_in(wanted: &BTreeSet<(String, String)>, odd: &BTreeSet<String>, kind: &str, name: &str) -> bool {
    let key = (kind.to_string(), label_key(name));
    wanted.contains(&key) || !name.is_ascii() || odd.contains(kind)
}

/// Characters that may stand right before a list item (with spaces between).
const ITEM_BEFORE: &[char] = &[':', '[', ',', '"', '\'', '\u{feff}'];
/// Characters that may stand right after a list item (with spaces between).
const ITEM_AFTER: &[char] = &[',', ']', '"', '\'', '#'];

/// Where each list item of the entries with some keys first stands: what [`locate`] answers
/// for every name, found in one pass over those lines (a [`locate`] per name went over all of
/// them again, for every warning).
struct Places<'a> {
    src: &'a str,
    keys: &'a [&'a str],
    first: HashMap<&'a str, (usize, usize)>,
    /// names [`locate`] was asked about because they hold a delimiter (see [`Places::locate`])
    scanned: usize,
}

impl<'a> Places<'a> {
    fn new(src: &'a str, keys: &'a [&'a str]) -> Self {
        let mut first: HashMap<&'a str, (usize, usize)> = HashMap::new();
        let lines: Vec<&str> = src.split('\n').collect();
        for (a, b) in crate::metadata_edit::entry_line_spans(src, keys) {
            for i in a..=b.min(lines.len().saturating_sub(1)) {
                let line = lines[i];
                let lead_boms = line.chars().take_while(|c| *c == '\u{feff}').count();
                // (byte, char index) of the start of the current segment, and what stood before it
                let mut seg = (0usize, 0usize);
                let mut before: Option<char> = None;
                let record = |from: (usize, usize), to: usize, before: Option<char>, after_ok: bool, first: &mut HashMap<&'a str, (usize, usize)>| {
                    if !after_ok || !before.is_none_or(|c| ITEM_BEFORE.contains(&c)) {
                        return;
                    }
                    let text = &line[from.0..to];
                    let lead = text.len() - text.trim_start().len();
                    let name = text.trim();
                    if name.is_empty() {
                        return;
                    }
                    let chars_before = from.1 + text[..lead].chars().count();
                    let col = chars_before - chars_before.min(lead_boms) + 1;
                    first.entry(name).or_insert((i + 1, col));
                    // `-` as a YAML list item marker at the start of the line
                    if before.is_none() {
                        if let Some(rest) = name.strip_prefix('-') {
                            let item = rest.trim_start();
                            if !item.is_empty() {
                                let at = from.0 + lead + 1 + (rest.len() - item.len());
                                let chars_before = from.1 + line[from.0..at].chars().count();
                                first.entry(item).or_insert((i + 1, chars_before - chars_before.min(lead_boms) + 1));
                            }
                        }
                    }
                };
                for (ci, (j, c)) in line.char_indices().enumerate() {
                    if ITEM_BEFORE.contains(&c) || ITEM_AFTER.contains(&c) {
                        record(seg, j, before, ITEM_AFTER.contains(&c), &mut first);
                        before = Some(c);
                        seg = (j + c.len_utf8(), ci + 1);
                    }
                }
                record(seg, line.len(), before, true, &mut first);
            }
        }
        Places { src, keys, first, scanned: 0 }
    }

    /// [`locate`] of `name`. A name that holds one of the delimiters is not one segment
    /// between two of them: [`locate`] itself looks for it, for the first
    /// [`super::warnings::MAX_WARNINGS`] such names (more could not be reported anyway).
    fn locate(&mut self, name: &str) -> Option<(usize, usize)> {
        if name.contains(|c: char| ITEM_BEFORE.contains(&c) || ITEM_AFTER.contains(&c)) || name.trim() != name {
            self.scanned += 1;
            return (self.scanned <= super::warnings::MAX_WARNINGS).then(|| locate(self.src, self.keys, name)).flatten();
        }
        self.first.get(name).copied()
    }
}

/// 1-based line and column of `name` as an item of a metadata entry with one of `keys`
/// (front matter or `>>` line), if it can be found as a whole list item.
fn locate(src: &str, keys: &[&str], name: &str) -> Option<(usize, usize)> {
    let lines: Vec<&str> = src.split('\n').collect();
    for (first, last) in crate::metadata_edit::entry_line_spans(src, keys) {
        for i in first..=last.min(lines.len().saturating_sub(1)) {
            let line = lines[i];
            let mut from = 0;
            while let Some(off) = line[from..].find(name) {
                let at = from + off;
                let prefix = line[..at].trim_end();
                let before = prefix.chars().last();
                let after = line[at + name.len()..].trim_start().chars().next();
                // `-` only as a YAML list item marker, not inside another label ("no-bake")
                let item = before == Some('-') && prefix[..prefix.len() - 1].trim().is_empty();
                let starts = item || matches!(before, None | Some(':' | '[' | ',' | '"' | '\'' | '\u{feff}'));
                let ends = matches!(after, None | Some(',' | ']' | '"' | '\'' | '#' | '\r'));
                if starts && ends {
                    let col = line[..at].trim_start_matches('\u{feff}').chars().count() + 1;
                    return Some((i + 1, col));
                }
                from = at + name.len().max(1);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestion_prefers_definitions_then_majority_then_code_point() {
        // counts include the recipe's own spelling
        let mut k = Known::default();
        k.used.insert("pantry".into(), 1);
        k.used.insert("Pantry".into(), 1);
        assert_eq!(k.suggestion("pantry"), Some(("Pantry", false)), "tie: capitals first");
        assert_eq!(k.suggestion("Pantry"), None);
        k.used.insert("pantry".into(), 2);
        assert_eq!(k.suggestion("Pantry"), Some(("pantry", false)), "majority");
        k.defined.insert("PANTRY".into());
        assert_eq!(k.suggestion("pantry"), Some(("PANTRY", true)), "definition wins");
        assert_eq!(k.suggestion("PANTRY"), None);
    }

    #[test]
    fn only_the_kelvin_sign_lowercases_into_ascii() {
        // the premise of `may_be_wanted`: a string outside ASCII has a key outside ASCII
        // unless its only such letters are Kelvin signs
        let odd: Vec<char> = (0x80..=0x10FFFFu32).filter_map(char::from_u32).filter(|c| c.to_lowercase().all(|l| l.is_ascii())).collect();
        assert_eq!(odd, ['\u{212A}']);
    }

    #[test]
    fn places_answer_as_locate() {
        let docs = [
            "---\ntitle: X\ntags: [quick, pasta maker, pasta]\ncategory:\n  - Main Course\n---\n>> tags: make ahead\nStep.\n",
            "---\ntags: no-bake, bake\n---\nS\n",
            "\u{feff}---\ntags: [ 'a b' , \"c\",d#e, f ] # g\ncategories:\n  -x\n  - y # z\n  -  - w\n---\n>> tags:  h ,i,\u{feff}j\r\n>> tag: [k]\n",
            "---\ntags:\n  - pasta\n  - pasta maker\n  - Pasta\n---\n>> tags: pasta, PASTA\n",
        ];
        let names = ["quick", "pasta", "pasta maker", "Main Course", "make ahead", "bake", "no-bake", "a b", "c", "d", "e", "f", "g", "x", "y", "w", "- w", "h", "i", "j", "k", "Pasta", "PASTA", "missing", "-x"];
        for src in docs {
            for keys in [TAG_KEYS, CATEGORY_KEYS] {
                let mut p = Places::new(src, keys);
                for name in names {
                    assert_eq!(p.locate(name), locate(src, keys, name), "{name:?} in {src:?}");
                }
            }
        }
    }

    #[test]
    fn locates_list_items() {
        let src = "---\ntitle: X\ntags: [quick, pasta maker, pasta]\ncategory:\n  - Main Course\n---\n>> tags: make ahead\nStep.\n";
        assert_eq!(locate(src, TAG_KEYS, "pasta"), Some((3, 28)));
        assert_eq!(locate(src, TAG_KEYS, "quick"), Some((3, 8)));
        assert_eq!(locate(src, CATEGORY_KEYS, "Main Course"), Some((5, 5)));
        assert_eq!(locate(src, TAG_KEYS, "make ahead"), Some((7, 10)));
        assert_eq!(locate(src, TAG_KEYS, "Main Course"), None);
        assert_eq!(locate("---\ntags: no-bake, bake\n---\nS\n", TAG_KEYS, "bake"), Some((2, 16)));
    }
}
