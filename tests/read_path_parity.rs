//! The gate for the read-path changes of performance plan 2.2, on both backends
//! (`TEST_DATABASE_URL`; skipped when it is unset). Each new read is compared with the read it
//! replaced (`simmer::db::testing::reference`) on a generated corpus:
//!
//! * `the_duplicate_check_warns_exactly_as_with_the_full_scan`: `db::duplicate_candidates`
//!   (only the recipes the title keys and source links can match) against the scan of every
//!   recipe, through the unchanged comparison: the same warnings in the same order for every
//!   recipe of the corpus edited in place and for new recipes. The corpus has copy markers,
//!   numbered series, overlapping titles with a shared source, tracking parameters, several
//!   source metadata keys, home and profile pages, links inside text, non-string values, and
//!   more matches than a warning names. Then again with rows written before index format 10
//!   (no keys yet).
//! * `label_spellings_read_for_the_asked_labels_are_the_rows_the_check_used`: the rows of the
//!   `label_spelling` check from the filtered read against the read of every label, for case,
//!   separator and non-ASCII variants, definitions in file and legacy mode.
//! * `the_stored_author_is_the_expression_it_replaced`: `recipes.author` against the summary
//!   expression it replaced, for odd metadata; and the backfill of the migration.

mod common;

use common::{Fx, DB_LOCK};
use simmer::cooklang;
use simmer::db::{self, testing, testing::reference};
use simmer::taxonomy::DEFINITIONS_PATH;

/// A small deterministic generator (an LCG), so the corpus is the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize
    }
    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.next() % from.len()]
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.next() % 100 < percent
    }
}

const DISHES: &[&str] = &[
    "Pulled Pork",
    "Garlic Confit",
    "Danish Dough",
    "Pizza Sauce",
    "Chocolate Chip Cookies",
    "Crème Brûlée",
    "Mac & Cheese",
    "Grandma's Apple Pie",
    "Pho",
    "Sourdough Day",
];

/// Title forms of a dish: copy markers, numbered series, "Copy of", a trailing "Recipe",
/// longer titles that contain the dish (overlaps), case and punctuation.
const FORMS: &[&str] = &[
    "{}", "{}", "{}", "{} 2", "{} (2)", "{} copy", "{} Copy 2", "Copy of {}", "{} Recipe", "Easy {}", "{} with Rice", "{} 1", "{} 3",
    "{} 12", "{} 123", "{}!!", "the {}", "BEST {} EVER", "{} recipe 2", "Copy of {} copy",
];

/// Source texts; `{s}` is a dish slug, `{v}` a video id.
const SOURCES: &[&str] = &[
    "https://www.example.com/recipes/{s}/?utm_source=x&utm_medium=y",
    "http://example.com/recipes/{s}",
    "https://EXAMPLE.com/recipes/{s}#comments",
    "https://example.com/recipes/{s}?fbclid=abc",
    "https://example.com/recipes/{s}?page=2",
    "https://youtu.be/{v}?si=zz",
    "https://www.youtube.com/watch?v={v}&t=42s",
    "https://m.youtube.com/watch?v={v}",
    "https://www.seriouseats.com/",
    "https://instagram.com/somecook/",
    "Serious Eats (https://www.seriouseats.com/{s}).",
    "Grandma",
    "https://cooking.example.org/{s}?id=7&utm_campaign=z",
];

/// Metadata keys that may hold a source link, as people write them, and keys that do not.
const LINK_KEYS: &[&str] =
    &["source", "source_url", "Source URL", "url", "source-url", "Source.Url", "SOURCE", "URL", "source url", "website", "link"];

fn slug(dish: &str) -> String {
    dish.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

fn quote(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A recipe file: a title from `FORMS`, up to three link-bearing keys with values from
/// `SOURCES`, sometimes a non-string value under a link key.
/// Words put before a dish half of the time, so most titles match only a few others and
/// "Smoky Pulled Pork" overlaps "Pulled Pork".
const ADJECTIVES: &[&str] = &["Smoky", "Lemon", "Spicy", "Herb", "Vegan", "Weeknight", "Slow", "Crispy", "Sticky"];

fn duplicate_recipe(rng: &mut Rng) -> String {
    let base = rng.pick(DISHES);
    let d = if rng.chance(50) { format!("{} {base}", rng.pick(ADJECTIVES)) } else { base.to_string() };
    let d = d.as_str();
    let title = rng.pick(FORMS).replace("{}", d);
    let mut front = format!("title: {}\n", quote(&title));
    let mut used: Vec<&str> = vec![];
    for _ in 0..rng.next() % 4 {
        let key = rng.pick(LINK_KEYS);
        if used.iter().any(|k| k.to_lowercase() == key.to_lowercase()) {
            continue;
        }
        used.push(key);
        // most links name the recipe's own dish; some another dish (same link, other title)
        let dish = if rng.chance(80) { base } else { rng.pick(DISHES) };
        let video = format!("vid{}", DISHES.iter().position(|x| *x == dish).unwrap());
        let value = rng.pick(SOURCES).replace("{s}", &slug(dish)).replace("{v}", &video);
        match rng.next() % 12 {
            0 => front.push_str(&format!("{key}: 42\n")),
            1 => front.push_str(&format!("{key}: [{}]\n", quote(&value))),
            _ => front.push_str(&format!("{key}: {}\n", quote(&value))),
        }
    }
    format!("---\n{front}---\n\nCook @thing{{1}}.\n")
}

#[tokio::test]
async fn the_duplicate_check_warns_exactly_as_with_the_full_scan() {
    let _g = DB_LOCK.lock().await;
    let mut rng = Rng(0xd0b1e);
    let files: Vec<(String, String)> = (0..320).map(|i| (format!("dups/r{i:03}.cook"), duplicate_recipe(&mut rng))).collect();
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
    let Some(fx) = Fx::new(&refs).await else { return };
    let svc = &fx.svc;

    // new recipes, and every recipe of the corpus edited in place
    let mut probes: Vec<(String, String, Option<String>)> = (0..240).map(|i| (format!("new/p{i:03}.cook"), duplicate_recipe(&mut rng), None)).collect();
    probes.extend(files.iter().map(|(p, s)| (p.clone(), s.clone(), Some(p.clone()))));
    // an edit that renames a recipe onto another one's path keeps that other recipe in view
    probes.push(("dups/r001.cook".into(), files[0].1.clone(), Some("dups/r000.cook".into())));

    let compare = |label: &'static str| {
        let probes = &probes;
        async move {
            let (mut warned, mut capped, mut by_source, mut read, mut scanned) = (0, 0, 0, 0, 0);
            for (path, text, editing) in probes {
                let recipe = cooklang::parse(text);
                let new = svc.duplicate_warnings_for_test(&recipe, path, editing.as_deref(), false).await;
                let old = svc.duplicate_warnings_for_test(&recipe, path, editing.as_deref(), true).await;
                assert_eq!(serde_json::to_value(&new).unwrap(), serde_json::to_value(&old).unwrap(), "{label}: {path} (editing {editing:?})\n{text}");
                warned += usize::from(!new.is_empty());
                capped += usize::from(new.iter().filter(|w| w.code == "duplicate_title").count() == 3);
                by_source += new.iter().filter(|w| w.code == "duplicate_source").count();

                // the candidates are some of the scanned rows, in the same order
                let key = simmer::service::duplicates::TitleKey::new(&recipe.derive(path).title.unwrap_or_default());
                let links: Vec<String> = ["source", "source_url", "url"]
                    .iter()
                    .flat_map(|k| recipe.metadata.iter().filter(move |(m, _)| simmer::metadata_edit::norm_key(m) == *k))
                    .filter_map(|(_, v)| v.as_str())
                    .filter_map(|t| t.find("http").map(|i| t[i..].trim_end_matches(['.', ')']).to_string()))
                    .filter_map(|u| simmer::service::duplicates::normalize_url(&u))
                    .collect();
                let cand = db::duplicate_candidates(&svc.pool, editing.as_deref(), &key.full, key.stripped.as_deref(), &links).await.unwrap();
                let all = reference::duplicate_candidates(&svc.pool, editing.as_deref()).await.unwrap();
                let all_paths: Vec<&str> = all.iter().map(|c| c.path.as_str()).collect();
                let mut at = 0;
                for c in &cand {
                    let i = all_paths[at..].iter().position(|p| *p == c.path).unwrap_or_else(|| panic!("{label}: {} out of order", c.path)) + at;
                    assert_eq!((&c.title, &c.source, &c.links), (&all[i].title, &all[i].source, &all[i].links), "{label}: the row of {}", c.path);
                    at = i + 1;
                }
                read += cand.len();
                scanned += all.len();
            }
            (warned, capped, by_source, read, scanned)
        }
    };

    let (warned, capped, by_source, read, scanned) = compare("indexed").await;
    // the corpus exercises what it should, and the candidate query reads few rows
    assert!(warned > probes.len() / 2, "probes with a warning: {warned}");
    assert!(capped > 20, "probes with more title matches than a warning names: {capped}");
    assert!(by_source > 50, "duplicate_source warnings: {by_source}");
    assert!(read * 5 < scanned, "candidates read {read} of {scanned} rows scanned");

    // rows written before index format 10 have no keys and no links yet: always candidates
    testing::execute(&svc.pool, "UPDATE recipes SET title_norm = NULL, title_norm_stripped = NULL WHERE path LIKE '%5.cook' OR path LIKE '%0.cook'", &[]).await;
    testing::execute(&svc.pool, "DELETE FROM recipe_source_links WHERE recipe_path LIKE '%5.cook' OR recipe_path LIKE '%0.cook'", &[]).await;
    compare("rows without keys").await;
}

/// Label spellings: case, separators and letters outside ASCII (`str::to_lowercase` and the
/// database's `lower` differ for some of them).
const LABELS: &[&str] = &[
    "make-ahead", "Make Ahead", "make_ahead", "MAKE  ahead", "Quick", "quick", "QUICK", "pasta", "Pasta", "pasta maker", "Épicé", "épicé",
    "ÉPICÉ", "Straße", "STRASSE", "İstanbul", "istanbul", "ΟΔΟΣ", "οδος", "Kelvin", "\u{212A}elvin", "vegan", "Vegan",
];
const CATEGORIES: &[&str] = &["Main Course", "main course", "Main-Course", "Dessert", "dessert", "Crème", "CRÈME"];

fn label_recipe(rng: &mut Rng, id: Option<uuid::Uuid>) -> String {
    let tags: Vec<String> = (0..rng.next() % 4).map(|_| quote(rng.pick(LABELS))).collect();
    let mut front = format!("title: Label {}\ntags: [{}]\n", rng.next() % 1000, tags.join(", "));
    if rng.chance(70) {
        front.push_str(&format!("category: {}\n", quote(rng.pick(CATEGORIES))));
    }
    if let Some(id) = id {
        front.push_str(&format!("id: {id}\n"));
    }
    format!("---\n{front}---\n\nStir.\n")
}

#[tokio::test]
async fn label_spellings_read_for_the_asked_labels_are_the_rows_the_check_used() {
    let _g = DB_LOCK.lock().await;
    let mut rng = Rng(0x1abe1);
    let mut files: Vec<(String, String)> =
        (0..160).map(|i| (format!("labels/l{i:03}.cook"), label_recipe(&mut rng, (i % 3 == 0).then(uuid::Uuid::new_v4)))).collect();
    files.push((
        DEFINITIONS_PATH.to_string(),
        "{\"version\": 2, \"tags\": [\"Make Ahead\", \"Épicé\", \"unused-tag\"], \"categories\": [\"Main Course\"]}\n".to_string(),
    ));
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
    let Some(fx) = Fx::new(&refs).await else { return };
    let svc = &fx.svc;

    let mut probes: Vec<(String, String, Option<String>)> =
        (0..120).map(|i| (format!("new/p{i:03}.cook"), label_recipe(&mut rng, None), None)).collect();
    probes.extend(files.iter().filter(|(p, _)| p.ends_with(".cook")).map(|(p, s)| (p.clone(), s.clone(), Some(p.clone()))));
    // a new file that claims the persistent id of an indexed one (that one is left out by id)
    let claimed = files.iter().find(|(_, s)| s.contains("id: ")).unwrap().1.clone();
    probes.push(("new/claims.cook".into(), claimed, None));

    for mode in ["file", "legacy"] {
        if mode == "legacy" {
            // database-only definitions: a declared label that recipes use is named by them
            testing::execute(&svc.pool, "UPDATE repo_state SET value = 'database' WHERE key = 'taxonomy_source'", &[]).await;
        }
        let mut nonempty = 0;
        for (path, text, editing) in &probes {
            let recipe = cooklang::parse(text);
            let new = svc.label_rows_for_test(&recipe, path, editing.as_deref(), false).await;
            let old = svc.label_rows_for_test(&recipe, path, editing.as_deref(), true).await;
            assert_eq!(new, old, "{mode}: {path} (editing {editing:?})\n{text}");
            nonempty += usize::from(!new.is_empty());
        }
        assert!(nonempty > probes.len() / 2, "{mode}: probes with label rows: {nonempty}");
    }
}

/// Metadata with odd `author` values and keys: precedence of the key spelled exactly
/// `author`, then code-point order of the others; trimming; numbers; lists with non-strings;
/// empty and blank values; booleans, maps and null.
const AUTHORS: &[&str] = &[
    "author: Ann",
    "author: \"  Ann \\t\"",
    "Author: Bob\nauthor: Ann",
    "AUTHOR: Zed\nAuthor: Bob",
    " Author : Bob",
    "author: \"\"",
    "author: \"   \"",
    "author: 42",
    "author: 1.50",
    "author: -0.0",
    "author: 1e2",
    "author: 12345678901234567890",
    "author: [Ann, Bob]",
    "author: [Ann, 3, true, Bob]",
    "author: [1, 2]",
    "author: []",
    "author: true",
    "author: null",
    "author:\n  name: Ann",
    "Author-: Carl",
    "Au.thor: Dee",
    "author_name: Eve",
    "writer: Fay",
    "Author: [\"\", \" \"]",
    "author: Ünal Øster",
    "author: \"Ann\\nBob\"",
];

#[tokio::test]
async fn the_stored_author_is_the_expression_it_replaced() {
    let _g = DB_LOCK.lock().await;
    let mut files: Vec<(String, String)> =
        AUTHORS.iter().enumerate().map(|(i, a)| (format!("a/a{i:02}.cook"), format!("---\ntitle: A {i}\n{a}\n---\n\nStir.\n"))).collect();
    files.push(("a/plain.cook".into(), "Stir @salt{}.\n".into()));
    files.push(("a/inline.cook".into(), ">> author: Inline Ann\n\nStir.\n".into()));
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
    let Some(fx) = Fx::new(&refs).await else { return };
    let pool = &fx.svc.pool;

    let n = files.len();
    let check = |label: &'static str| async move {
        let rows = reference::authors(pool).await.unwrap();
        assert_eq!(rows.len(), n);
        for (path, stored, old) in &rows {
            assert_eq!(stored, old, "{label}: {path}");
        }
        rows.iter().filter(|(_, s, _)| s.is_some()).count()
    };
    let found = check("indexed").await;
    assert!(found >= 15, "recipes with an author: {found}");
    // the summary reads the stored column
    let detail = db::get_detail(pool, "a/a02.cook").await.unwrap();
    assert_eq!(detail.summary.author.as_deref(), Some("Ann"), "the key spelled exactly author wins");

    // the migration's backfill computes the same for rows written before it
    let migration = if pool.as_pg().is_some() {
        include_str!("../migrations/0012_read_path_indexes.sql")
    } else {
        include_str!("../migrations-sqlite/0003_read_path_indexes.sql")
    };
    let backfill = &migration[migration.find("UPDATE recipes").expect("the backfill statement")..];
    testing::execute(pool, "UPDATE recipes SET author = NULL", &[]).await;
    testing::execute(pool, backfill.trim().trim_end_matches(';'), &[]).await;
    assert_eq!(check("backfilled").await, found);
}
