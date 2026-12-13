//! Recipes that look like duplicates of an existing recipe (docs/RECIPE_WARNINGS.md, codes
//! `duplicate_*`).
//!
//! Two checks, each with its own code:
//!
//! * `duplicate_title`: another recipe has the same title after normalising ([`TitleKey`]:
//!   case, punctuation, spacing, a trailing word "Recipe", a leading "Copy of"), or one title
//!   is the other plus a copy marker (" 2", " (2)", " copy"); "X 1" and "X 2" (a numbered
//!   series) do not match;
//! * `duplicate_source`: another recipe names the same source link after [`normalize_url`]
//!   (scheme, `www.`, trailing slash, fragment and tracking parameters ignored; home pages
//!   and profile/channel pages never match) and one title contains the other as whole words
//!   ([`TitleKey::overlaps`]): one video or page can hold several recipes, each saved with
//!   the same link (a video's picks differ only in `t`, which is ignored).
//!
//! Query strategy: the index stores each recipe's title keys and normalised source links
//! ([`index_keys`], made by the functions below), and one query per check reads `path,
//! title, source` and the link-bearing metadata values of only the recipes those keys can
//! match ([`db::duplicate_candidates`] says why that is every recipe the rules accept); the
//! comparison then runs in Rust on those rows exactly as it would on every recipe. A database
//! error yields no warnings.
//!
//! A third check (high ingredient overlap with a similar title) was considered and left out:
//! variants of one dish ("Pizza Sauce" / "Best Pizza Sauce") share most ingredients, so it
//! could not be made precise enough.

use serde_json::{Map, Value};

use crate::cooklang::Recipe;
use crate::db;
use crate::models::RecipeWarning;

use super::AppService;

/// At most this many other recipes are named per code.
const MAX_PER_CODE: usize = 3;

/// Metadata keys whose value may be the recipe's source link (compared after key normalisation).
const LINK_KEYS: &[&str] = &["source", "source_url", "url"];

/// Hosts (after `www.`/`m.`) whose one-segment paths are profiles, not recipes.
const SOCIAL_HOSTS: &[&str] = &[
    "instagram.com", "youtube.com", "tiktok.com", "facebook.com", "pinterest.com", "x.com", "twitter.com", "threads.net",
];

/// Query parameters that only track a visit and never select content.
const TRACKING_PARAMS: &[&str] = &[
    "fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "yclid", "mc_cid", "mc_eid", "igshid", "igsh", "_ga", "_gl", "si",
    "ref_src", "spm", "share_id", "srsltid",
];

impl AppService {
    /// Warnings when another indexed recipe (never the one at `editing_path`) looks like the
    /// same recipe. `path` (the planned path) is not excluded: when editing renames a recipe
    /// onto another recipe's title, that other recipe is the duplicate.
    pub(crate) async fn duplicate_warnings(&self, recipe: &Recipe, path: &str, editing_path: Option<&str>) -> Vec<RecipeWarning> {
        let title = recipe.derive(path).title.unwrap_or_default();
        let key = TitleKey::new(&title);
        let links = recipe_links(&recipe.metadata);
        if key.full.is_empty() && links.is_empty() {
            return vec![];
        }
        // Only the recipes that can match, with their link-bearing metadata values: string
        // values of keys that normalise (like metadata_edit::norm_key) to source, source_url or url.
        let rows = match db::duplicate_candidates(&self.pool, editing_path, &key.full, key.stripped.as_deref(), &links).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::debug!("duplicate check skipped: {e}");
                return vec![];
            }
        };
        warnings_among(&key, &links, &rows)
    }

    /// [`Self::duplicate_warnings`] computed from the candidate query (`reference` false) or
    /// from the full scan it replaced (`db::testing::reference::duplicate_candidates`), for
    /// the parity test. Never used by the server.
    #[cfg(feature = "testing")]
    pub async fn duplicate_warnings_for_test(&self, recipe: &Recipe, path: &str, editing_path: Option<&str>, reference: bool) -> Vec<RecipeWarning> {
        if !reference {
            return self.duplicate_warnings(recipe, path, editing_path).await;
        }
        let key = TitleKey::new(&recipe.derive(path).title.unwrap_or_default());
        let links = recipe_links(&recipe.metadata);
        if key.full.is_empty() && links.is_empty() {
            return vec![];
        }
        match db::testing::reference::duplicate_candidates(&self.pool, editing_path).await {
            Ok(rows) => warnings_among(&key, &links, &rows),
            Err(_) => vec![],
        }
    }
}

/// The warnings for a recipe with title key `key` and normalised source links `links`, from
/// `rows` in their order (at most [`MAX_PER_CODE`] per code; title warnings first).
fn warnings_among(key: &TitleKey, links: &[String], rows: &[db::DuplicateCandidate]) -> Vec<RecipeWarning> {
    let mut by_title = vec![];
    let mut by_link = vec![];
    for row in rows {
        let (other_path, other_title) = (&row.path, &row.title);
        let other_key = TitleKey::new(other_title);
        if by_title.len() < MAX_PER_CODE && same_title(key, &other_key) {
            by_title.push(warning(
                "duplicate_title",
                format!(
                    "Another recipe has the same title: \"{other_title}\" ({other_path}); if this is a copy of it, edit or merge that recipe instead, otherwise give this one a distinct title."
                ),
            ));
        }
        // one link is not enough: a video or page with several recipes gives each its own
        // recipe with the same link, so the titles must agree too (one contains the other)
        if !links.is_empty() && by_link.len() < MAX_PER_CODE && key.overlaps(&other_key) {
            let mut texts: Vec<String> = row.source.clone().into_iter().collect();
            texts.extend(row.links.iter().flatten().cloned());
            let other_links: Vec<String> = texts.iter().filter_map(|t| extract_url(t)).filter_map(|u| normalize_url(&u)).collect();
            if let Some(link) = shared_source(key, links, &other_key, &other_links) {
                by_link.push(warning(
                    "duplicate_source",
                    format!(
                        "Another recipe comes from the same source link ({link}): \"{other_title}\" ({other_path}); if this is a copy of it, edit or merge that recipe instead."
                    ),
                ));
            }
        }
    }
    by_title.extend(by_link);
    by_title
}

/// The `duplicate_title` rule: the titles are the same after normalising ([`TitleKey::matches`]).
/// Also what Import calls a probable match (`service/backup.rs`).
pub(super) fn same_title(a: &TitleKey, b: &TitleKey) -> bool {
    !a.full.is_empty() && a.matches(b)
}

/// The `duplicate_source` rule: a source link both recipes name (links already normalised,
/// [`recipe_links`]), when one title contains the other ([`TitleKey::overlaps`]).
pub(super) fn shared_source<'a>(a: &TitleKey, a_links: &'a [String], b: &TitleKey, b_links: &[String]) -> Option<&'a String> {
    if a_links.is_empty() || !a.overlaps(b) {
        return None;
    }
    a_links.iter().find(|l| b_links.contains(l))
}

fn warning(code: &str, message: String) -> RecipeWarning {
    RecipeWarning { code: code.into(), message, line: None, column: None }
}

/// The normalised source links named by `source`, `source_url` or `url` (string values), without repeats.
pub(super) fn recipe_links(meta: &Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for (k, v) in meta {
        if !LINK_KEYS.contains(&crate::metadata_edit::norm_key(k).as_str()) {
            continue;
        }
        let text = v.as_str();
        if let Some(n) = text.and_then(extract_url).and_then(|u| normalize_url(&u)) {
            if !out.contains(&n) {
                out.push(n);
            }
        }
    }
    out
}

/// The duplicate-check keys the index stores for one recipe (`recipes.title_norm`,
/// `title_norm_stripped`, `recipe_source_links`), so [`db::duplicate_candidates`] can read
/// only the recipes that can match. Made by the functions the comparison uses.
pub(crate) struct IndexKeys {
    /// [`TitleKey::full`] of the stored title.
    pub title_norm: String,
    /// [`TitleKey::stripped`] of the stored title.
    pub title_norm_stripped: Option<String>,
    /// Every link the comparison can find in this recipe's row when another recipe is checked
    /// against it: [`extract_url`] then [`normalize_url`] of `recipes.source` and of each string
    /// metadata value whose key is a link key, without repeats.
    pub source_links: Vec<String>,
}

/// [`IndexKeys`] of a recipe with the stored `title`, `source` column and `metadata`.
///
/// A metadata value counts when its key is a link key by either rule in use: the one the
/// candidate query applies to the stored metadata (`translate(lower(btrim(key)), ' -.',
/// '___')`, spaces trimmed; `lower` folds no other character into these ASCII keys) or
/// [`crate::metadata_edit::norm_key`], which [`recipe_links`] applies to the recipe being
/// checked. Taking both can only add links, never lose one the comparison would find.
pub(crate) fn index_keys(title: &str, source: Option<&str>, metadata: &Map<String, Value>) -> IndexKeys {
    let key = TitleKey::new(title);
    let sql_key = |k: &str| k.trim_matches(' ').to_lowercase().replace([' ', '-', '.'], "_");
    let mut texts: Vec<&str> = source.into_iter().collect();
    for (k, v) in metadata {
        let is_link = |n: String| LINK_KEYS.contains(&n.as_str());
        if let Some(text) = v.as_str().filter(|_| is_link(sql_key(k)) || is_link(crate::metadata_edit::norm_key(k))) {
            texts.push(text);
        }
    }
    let mut source_links: Vec<String> = vec![];
    for n in texts.into_iter().filter_map(extract_url).filter_map(|u| normalize_url(&u)) {
        if !source_links.contains(&n) {
            source_links.push(n);
        }
    }
    IndexKeys { title_norm: key.full, title_norm_stripped: key.stripped, source_links }
}

/// The first `http://` or `https://` link in `text` ("Serious Eats (https://…)" gives the link).
fn extract_url(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let start = [lower.find("https://"), lower.find("http://")].into_iter().flatten().min()?;
    let rest = &text[start..];
    let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']')).unwrap_or(rest.len());
    let url = rest[..end].trim_end_matches(['.', ',', ';']);
    Some(url.to_string())
}

/// A comparable form of a source link: host without `www.` (and `m.youtube.com`, `youtu.be`
/// folded into `youtube.com/watch?v=`), path without a trailing slash, no scheme, no
/// fragment, no tracking parameters (`utm_*`, `fbclid`, …), other parameters sorted.
/// Every address of one video the server reads ([`crate::draft::video::video_ref`]) is its
/// canonical address first, so a Facebook `/reel/<id>` and `/watch/?v=<id>` compare equal.
/// `None` for a link that is not http(s), or that names a site's home page only (two recipes
/// citing the same site are not the same recipe).
pub fn normalize_url(raw: &str) -> Option<String> {
    let mut u = url::Url::parse(raw.trim()).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    if let Some(c) = crate::draft::video::video_ref(&u).and_then(|r| url::Url::parse(&r.canonical_url()).ok()) {
        u = c;
    }
    let mut host = u.host_str()?.to_ascii_lowercase();
    if let Some(h) = host.strip_prefix("www.") {
        host = h.to_string();
    }
    let mut path = u.path().trim_end_matches('/').to_string();
    let mut params: Vec<(String, String)> = u
        .query_pairs()
        .filter(|(k, _)| {
            let k = k.to_ascii_lowercase();
            !k.starts_with("utm_") && !TRACKING_PARAMS.contains(&k.as_str())
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if let Some(h) = host.strip_prefix("m.").filter(|h| SOCIAL_HOSTS.contains(h)) {
        host = h.to_string();
    }
    if host == "youtube.com" {
        params.retain(|(k, _)| k != "t" && k != "feature");
    }
    if host == "youtu.be" && path.len() > 1 {
        params.push(("v".into(), path[1..].to_string()));
        host = "youtube.com".into();
        path = "/watch".into();
    }
    if path.is_empty() && params.is_empty() {
        return None;
    }
    // a profile or channel page names an author, not a recipe: treated like a home page
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let social = SOCIAL_HOSTS.contains(&host.as_str());
    if segs.first().is_some_and(|s| s.starts_with('@')) && !segs.contains(&"video") {
        return None; // youtube.com/@channel, medium.com/@author; tiktok.com/@user/video/1 is kept
    }
    if social && segs.len() == 1 && segs[0] != "watch" {
        return None; // instagram.com/halfbakedharvest, facebook.com/page
    }
    if social && segs.len() <= 3 && matches!(segs.first(), Some(&"c") | Some(&"channel") | Some(&"user")) {
        return None; // youtube.com/c/name, /channel/ID, /user/name (with a tab)
    }
    params.sort();
    let mut out = format!("{host}{path}");
    if !params.is_empty() {
        let q: Vec<String> = params.iter().map(|(k, v)| if v.is_empty() { k.clone() } else { format!("{k}={v}") }).collect();
        out.push('?');
        out.push_str(&q.join("&"));
    }
    Some(out)
}

/// Comparable forms of a recipe title. `full`: lower case, `&` read as "and", apostrophes
/// dropped, other punctuation as spaces, spaces collapsed, a leading "copy of" and a trailing
/// word "recipe" removed. `stripped`: `full` without one trailing copy marker (" 2", " (2)",
/// " copy", " copy 2"; a number of one or two digits), when it had one.
#[derive(Debug, PartialEq, Eq)]
pub struct TitleKey {
    pub full: String,
    pub stripped: Option<String>,
}

impl TitleKey {
    pub fn new(title: &str) -> Self {
        let lower = title.to_lowercase();
        let mut cleaned = String::with_capacity(lower.len());
        for c in lower.chars() {
            match c {
                '\'' | '\u{2019}' | '\u{2018}' | '`' => {}
                '&' => cleaned.push_str(" and "),
                c if c.is_alphanumeric() => cleaned.push(c),
                _ => cleaned.push(' '),
            }
        }
        let mut words: Vec<&str> = cleaned.split_whitespace().collect();
        if words.len() > 2 && words[0] == "copy" && words[1] == "of" {
            words.drain(..2);
        }
        strip_recipe(&mut words);
        let full = words.join(" ");
        let before = words.len();
        if words.len() > 1 && words.last().is_some_and(|w| w.len() <= 2 && w.chars().all(|c| c.is_ascii_digit())) {
            words.pop();
        }
        if words.len() > 1 && words.last() == Some(&"copy") {
            words.pop();
        }
        let stripped = (words.len() < before).then(|| {
            strip_recipe(&mut words);
            words.join(" ")
        });
        TitleKey { full, stripped }
    }

    /// Same recipe: equal full keys, or one title minus its copy marker equals the other in
    /// full ("X 2" ~ "X", "X copy" ~ "X"; but "X 1" !~ "X 2", a numbered series).
    pub fn matches(&self, other: &TitleKey) -> bool {
        self.full == other.full || self.stripped.as_ref() == Some(&other.full) || other.stripped.as_ref() == Some(&self.full)
    }
}

impl TitleKey {
    /// Titles close enough for two recipes with the same source link to be one recipe: one
    /// full key contains the other as whole words ("Garlic Confit" / "Easy Garlic Confit"),
    /// the rule of the draft flow's `same_recipe`. Empty titles never overlap.
    pub fn overlaps(&self, other: &TitleKey) -> bool {
        let (a, b) = (&self.full, &other.full);
        if a.is_empty() || b.is_empty() {
            return false;
        }
        let (a, b) = (format!(" {a} "), format!(" {b} "));
        a.contains(&b) || b.contains(&a)
    }
}

fn strip_recipe(words: &mut Vec<&str>) {
    if words.len() > 1 && words.last() == Some(&"recipe") {
        words.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_overlap() {
        let o = |a: &str, b: &str| TitleKey::new(a).overlaps(&TitleKey::new(b));
        assert!(o("Garlic Confit", "Easy Garlic Confit"));
        assert!(o("Pulled Pork 2", "Pulled pork"));
        assert!(o("Danish Dough", "Danish Dough"));
        assert!(!o("Garlic Confit", "Confit Garlic Pasta"));
        assert!(!o("Pie", "Pierogi"));
        assert!(!o("Chimichurri", "Grilled Flank Steak"));
        assert!(!o("", "Soup"));
    }

    #[test]
    fn profile_pages_never_match() {
        let n = |s: &str| normalize_url(s);
        for u in [
            "https://instagram.com/halfbakedharvest/",
            "https://www.instagram.com/halfbakedharvest",
            "https://www.youtube.com/@channel",
            "https://youtube.com/@channel/videos",
            "https://www.youtube.com/c/SomeCook",
            "https://www.youtube.com/channel/UC123",
            "https://www.tiktok.com/@cook",
            "https://m.facebook.com/somepage",
            "https://www.pinterest.com/someone/",
            "https://medium.com/@author",
        ] {
            assert_eq!(n(u), None, "{u}");
        }
        assert!(n("https://www.instagram.com/p/AbC123/").is_some());
        assert!(n("https://www.tiktok.com/@cook/video/123").is_some());
        assert!(n("https://www.pinterest.com/pin/123/").is_some());
        assert_eq!(n("https://www.youtube.com/watch?v=abc&t=42s"), n("https://youtu.be/abc"));
        assert_ne!(n("https://www.youtube.com/watch?v=abc"), n("https://www.youtube.com/watch?v=abd"));
        assert!(n("https://example.com/pulled-pork").is_some());
    }

    #[test]
    fn every_address_of_one_video_is_the_same_link() {
        let n = |s: &str| normalize_url(s);
        for (a, b) in [
            ("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s", "https://youtu.be/dQw4w9WgXcQ?si=zz"),
            ("https://www.youtube.com/shorts/dQw4w9WgXcQ", "https://music.youtube.com/watch?list=x&v=dQw4w9WgXcQ"),
            ("https://www.facebook.com/reel/1834574887663460/?mibextid=x", "https://m.facebook.com/watch/?v=1834574887663460"),
            ("https://www.facebook.com/some.page/videos/a-slug/1834574887663460", "https://web.facebook.com/reel/1834574887663460"),
            ("https://www.tiktok.com/@some.cook/video/7716282466570407190?lang=en", "https://m.tiktok.com/v/7716282466570407190.html"),
            ("https://www.instagram.com/p/DaSCSoWCdAx/", "https://instagram.com/some.cook/reel/DaSCSoWCdAx/?igsh=x"),
            ("https://vimeo.com/channels/staffpicks/76979871", "https://player.vimeo.com/video/76979871?autoplay=1"),
            ("https://www.dailymotion.com/video/xa50n0q_a-title", "https://dai.ly/xa50n0q"),
        ] {
            assert!(n(a).is_some(), "{a}");
            assert_eq!(n(a), n(b), "{a} {b}");
        }
        assert_eq!(n("https://www.facebook.com/watch/?v=1834574887663460").as_deref(), Some("facebook.com/reel/1834574887663460"));
        assert_eq!(n("https://www.tiktok.com/@some.cook/video/7716282466570407190").as_deref(), Some("tiktok.com/@_/video/7716282466570407190"));
        assert_ne!(n("https://www.facebook.com/reel/1834574887663460"), n("https://www.facebook.com/reel/1834574887663461"));
        assert_ne!(n("https://vimeo.com/76979871"), n("https://vimeo.com/76979872"));
        // a short link does not say which video it leads to: compared as written
        assert_ne!(n("https://vm.tiktok.com/ZMabc12Xy/"), n("https://www.tiktok.com/@_/video/7716282466570407190"));
    }

    #[test]
    fn urls() {
        let n = |s: &str| normalize_url(s);
        let a = n("https://www.example.com/recipes/pulled-pork/?utm_source=x&utm_medium=y#jump");
        assert_eq!(a.as_deref(), Some("example.com/recipes/pulled-pork"));
        assert_eq!(n("http://example.com/recipes/pulled-pork"), a);
        assert_eq!(n("https://EXAMPLE.com/recipes/pulled-pork?fbclid=1"), a);
        assert_ne!(n("https://example.com/recipes/Pulled-Pork"), a);
        assert_eq!(n("https://example.com/r?id=5&utm_x=1").as_deref(), Some("example.com/r?id=5"));
        assert_ne!(n("https://example.com/r?id=5"), n("https://example.com/r?id=6"));
        assert_eq!(n("https://youtu.be/abc?si=zz"), n("https://www.youtube.com/watch?v=abc"));
        assert_eq!(n("https://www.seriouseats.com/"), None);
        assert_eq!(n("ftp://example.com/x"), None);
        assert_eq!(extract_url("Serious Eats (https://www.seriouseats.com/x).").as_deref(), Some("https://www.seriouseats.com/x"));
        assert_eq!(extract_url("Grandma"), None);
    }
}
