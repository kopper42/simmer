//! The gate for the search and facet rewrites (performance plan 1.1, item 7), on both
//! backends (`TEST_DATABASE_URL`; skipped when it is unset).
//!
//! * `the_rewritten_list_and_facet_queries_answer_exactly_as_before`: the list and facet
//!   queries against the statements they replaced (`simmer::db::testing::reference`), and the
//!   facet counts against the counting they replaced, on a generated corpus (recipes with no
//!   label, titles that tie, tag groups and labels outside them, persistent ids two files
//!   claim): the same hits in the same
//!   order, the same `total`, the same facet rows and counts, for every combination of search
//!   text, filter and page in the lists below.
//! * `search_matches_whole_words_and_word_prefixes`: what a search finds (docs/MCP.md,
//!   "Search"), the same on both backends: prefixes of stemmed words, plurals, a non-Latin
//!   token, punctuation, one- and two-letter prefixes, quoted phrases, negation, `or`, stop
//!   words, and no match in the middle of a word (the one intended change from the old
//!   substring search).

mod common;
#[path = "common/search_corpus.rs"]
mod search_corpus;

use common::{Fx, DB_LOCK};
use serde_json::{json, Value};
use simmer::db::{self, testing::reference};
use simmer::models::{FacetCount, FacetGroup, Facets, ListQuery};
use simmer::taxonomy::{self, DEFINITIONS_PATH};

/// Recipes in the generated corpus: enough for many pages, ties and every label.
const CORPUS: usize = 600;

fn q(text: Option<&str>) -> ListQuery {
    ListQuery { q: text.map(str::to_string), ..Default::default() }
}

/// The key a label is counted by: its lowercase name, as the index stores it.
fn key_of(name: &str) -> String {
    name.to_lowercase()
}

/// `AppService::facets` counted the plain way: everything from one row per matching recipe
/// (the reference facet rows).
async fn reference_facets(pool: &db::Pool, q: &ListQuery) -> Facets {
    let rows = reference::facet_rows(pool, q).await.unwrap();
    let groups = taxonomy::groups_from_state(db::get_state(pool, taxonomy::STATE_GROUPS).await.unwrap().as_deref());
    let selected = q.tag_filters();
    let category = q.category.as_deref().filter(|c| !c.trim().is_empty()).map(key_of);
    let has_category = |cats: &[String]| category.as_ref().is_none_or(|c| cats.contains(c));
    let has_tags = |tags: &[String], skip: &[String]| selected.iter().filter(|t| !skip.contains(t)).all(|t| tags.contains(t));
    let total = rows.iter().filter(|(t, c)| has_category(c) && has_tags(t, &[])).count() as i64;
    let categories = db::list_tags(pool, "category")
        .await
        .unwrap()
        .into_iter()
        .map(|c| {
            let key = key_of(&c.name);
            FacetCount { recipes: rows.iter().filter(|(t, cats)| has_tags(t, &[]) && cats.contains(&key)).count() as i64, name: c.name }
        })
        .collect();
    let names = db::list_tags(pool, "tag").await.unwrap();
    // the tags of no group: one more menu, which leaves out the selected tags of no group
    let grouped: Vec<String> = groups.iter().flat_map(|g| g.tags.iter().map(|t| key_of(t))).collect();
    let loose: Vec<String> = selected.iter().filter(|t| !grouped.contains(t)).cloned().collect();
    let other = names
        .iter()
        .map(|t| (t, key_of(&t.name)))
        .filter(|(_, key)| !grouped.contains(key))
        .map(|(t, key)| FacetCount { name: t.name.clone(), recipes: rows.iter().filter(|(tg, c)| has_category(c) && has_tags(tg, &loose) && tg.contains(&key)).count() as i64 })
        .collect();
    let groups = groups
        .into_iter()
        .map(|g| {
            let own: Vec<String> = g.tags.iter().map(|t| key_of(t)).collect();
            let tags = g
                .tags
                .iter()
                .zip(&own)
                .map(|(m, key)| FacetCount {
                    name: names.iter().find(|t| &key_of(&t.name) == key).map_or_else(|| m.clone(), |t| t.name.clone()),
                    recipes: rows.iter().filter(|(t, c)| has_category(c) && has_tags(t, &own) && t.contains(key)).count() as i64,
                })
                .collect();
            FacetGroup { name: g.name, tags }
        })
        .collect();
    Facets { total, categories, groups, other }
}

/// Facet rows with each row's names sorted and the rows sorted: the order of either is not
/// part of the answer.
fn normalised(mut rows: Vec<(Vec<String>, Vec<String>)>) -> Vec<(Vec<String>, Vec<String>)> {
    for (t, c) in rows.iter_mut() {
        t.sort();
        c.sort();
    }
    rows.sort();
    rows
}

const TEXTS: &[Option<&str>] = &[
    None,
    Some(""),
    Some("   "),
    Some("tomato"),
    Some("tomatoes"),
    Some("boiling"),
    Some("roast"),
    Some("garl past"),
    Some("berry"),
    Some("寿司"),
    Some("jalap"),
    Some("crème"),
    Some("gluten-free"),
    Some("\"olive oil\""),
    Some("-cream"),
    Some("soup or stew"),
    Some("salmon -dill"),
    Some("zzzznomatch"),
    Some("the and"),
    Some("%"),
    Some("a"),
];

fn filters() -> Vec<(&'static str, ListQuery)> {
    let f = |tag: Option<&str>, tags: Option<&str>, category: Option<&str>, ingredient: Option<&str>| ListQuery {
        tag: tag.map(str::to_string),
        tags: tags.map(str::to_string),
        category: category.map(str::to_string),
        ingredient: ingredient.map(str::to_string),
        ..Default::default()
    };
    vec![
        ("none", f(None, None, None, None)),
        ("tags = []", f(None, Some(" , "), None, None)),
        ("one grouped tag", f(Some("quick"), None, None, None)),
        ("tags in groups", f(None, Some("italian,Vegetarian"), None, None)),
        ("tags in one group", f(None, Some("italian,thai"), None, None)),
        ("ungrouped tags", f(None, Some("spicy, ÉPICÉ"), None, None)),
        ("ungrouped and grouped", f(Some("make-ahead"), Some("quick"), None, None)),
        ("category only", f(None, None, Some("Dinner"), None)),
        ("category, other case", f(None, None, Some("side dish"), None)),
        ("category nobody uses", f(None, None, Some("Lunchbox"), None)),
        ("blank category", f(None, None, Some("  "), None)),
        ("ingredient only", f(None, None, None, Some("garlic"))),
        ("ingredient with spaces and case", f(None, None, None, Some(" Olive OIL "))),
        ("everything", f(Some("vegetarian"), None, Some("dinner"), Some("salt"))),
    ]
}

#[tokio::test]
async fn the_rewritten_list_and_facet_queries_answer_exactly_as_before() {
    let _g = DB_LOCK.lock().await;
    let mut files = search_corpus::recipes(CORPUS);
    files.push((DEFINITIONS_PATH.to_string(), search_corpus::DEFINITIONS.to_string()));
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
    let Some(fx) = Fx::new(&refs).await else { return };
    let pool = &fx.svc.pool;

    // the corpus has what the comparison needs
    let all = db::list_recipes(pool, &ListQuery { limit: Some(200), ..Default::default() }).await.unwrap();
    assert_eq!(all.total as usize, CORPUS);
    let unlabelled = db::facet_rows(pool, &ListQuery::default()).await.unwrap().iter().filter(|(t, c)| t.is_empty() && c.is_empty()).count();
    assert!(unlabelled >= CORPUS / 10, "recipes with no label: {unlabelled}");
    let titles: Vec<String> = all.recipes.iter().map(|r| r.title.to_lowercase()).collect();
    assert!(titles.windows(2).any(|w| w[0] == w[1]), "titles that tie");
    assert!(db::list_tags(pool, "tag").await.unwrap().len() >= 9);
    let mut conflicts = 0;
    for offset in (0..CORPUS as i64).step_by(200) {
        let page = db::list_recipes(pool, &ListQuery { limit: Some(200), offset: Some(offset), ..Default::default() }).await.unwrap();
        conflicts += page.recipes.iter().filter(|r| !r.id_conflict_paths.is_empty()).count();
    }
    assert!(conflicts >= 20, "recipes in an id conflict: {conflicts}");

    let mut compared = 0;
    for text in TEXTS {
        for (name, filter) in filters() {
            let base = ListQuery { q: text.map(str::to_string), ..filter };
            let what = format!("q={text:?}, {name}");

            // the default page, a small page through the whole list, a page past the end, the largest page
            let mut pages = vec![(None, None), (Some(200), Some(0)), (Some(7), Some(1_000_000))];
            let total = reference::list_recipes(pool, &base).await.unwrap().total;
            pages.extend((0..total.min(60)).step_by(7).map(|o| (Some(7), Some(o))));
            for (limit, offset) in pages {
                let lq = ListQuery { limit, offset, ..base.clone() };
                let new = serde_json::to_value(db::list_recipes(pool, &lq).await.unwrap()).unwrap();
                let old = serde_json::to_value(reference::list_recipes(pool, &lq).await.unwrap()).unwrap();
                assert_eq!(new, old, "list, {what}, limit {limit:?}, offset {offset:?}");
                compared += 1;
            }

            let new_rows = normalised(db::facet_rows(pool, &base).await.unwrap());
            let old_rows = normalised(reference::facet_rows(pool, &base).await.unwrap());
            assert_eq!(new_rows, old_rows, "facet rows, {what}");
            let new = serde_json::to_value(fx.svc.facets(base.clone()).await.unwrap()).unwrap();
            let old = serde_json::to_value(reference_facets(pool, &base).await).unwrap();
            assert_eq!(new, old, "facets, {what}");
            // the facet total is the list's total
            assert_eq!(new["total"], json!(db::list_recipes(pool, &base).await.unwrap().total), "facet total, {what}");
        }
    }
    assert!(compared > 1000, "{compared} pages compared");
}

/// The paths a search finds, in order.
async fn found(fx: &Fx, text: &str) -> Vec<String> {
    let list = db::list_recipes(&fx.svc.pool, &q(Some(text))).await.unwrap_or_else(|e| panic!("{text:?}: {e}"));
    assert_eq!(list.total as usize, list.recipes.len(), "{text:?}");
    // facets count the same recipes
    let facets: Value = serde_json::to_value(fx.svc.facets(q(Some(text))).await.unwrap()).unwrap();
    assert_eq!(facets["total"], json!(list.total), "facets of {text:?}");
    list.recipes.into_iter().map(|r| r.path.trim_end_matches(".cook").to_string()).collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

const SMALL: &[(&str, &str)] = &[
    ("pasta.cook", "---\ntitle: Garlic Pasta\ntags: [quick]\n---\n\nBoil the @spaghetti{200%g}.\n\nFry @garlic{2%cloves} in @olive oil{1%tbsp}.\n"),
    ("soup.cook", "---\ntitle: Roasted Tomato Soup\ntags: [vegetarian]\n---\n\nRoast the @tomatoes{6} and simmer with @cream{100%ml}.\n"),
    ("jam.cook", "---\ntitle: Strawberry Jam\ndescription: Running out of jars? Halve it.\n---\n\nCook @strawberries{1%kg} with @sugar{500%g}.\n"),
    ("cheesecake.cook", "---\ntitle: Cheesecake\ncategory: Dessert\ntags: [gluten-free]\n---\n\nWhisk @cream cheese{600%g} and @eggs{3}.\n"),
    ("sushi.cook", "---\ntitle: 寿司 Rice\n---\n\nRinse the @sushi rice{300%g}; season with @rice vinegar{3%tbsp}.\n"),
    ("salsa.cook", "---\ntitle: Jalapeño Salsa\n---\n\nChop @jalapeños{2} and @onion{1}. Add @walnut oil{1%tsp}.\n"),
];

#[tokio::test]
async fn search_matches_whole_words_and_word_prefixes() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(SMALL).await else { return };
    let none: Vec<String> = vec![];

    // whole words, stemmed, in any case
    assert_eq!(found(&fx, "garlic").await, ["pasta"]);
    assert_eq!(found(&fx, "GARLIC PASTA").await, ["pasta"]);
    assert_eq!(found(&fx, "boiling").await, ["pasta"], "the stem of boiling is boil");
    // a plural and its singular, both ways
    assert_eq!(found(&fx, "tomato").await, ["soup"]);
    assert_eq!(found(&fx, "tomatoes").await, ["soup"]);
    assert_eq!(found(&fx, "strawberries").await, ["jam"]);
    // a prefix of a word, and of a stemmed word ("roasted" and "roast" are indexed as "roast")
    assert_eq!(found(&fx, "garl").await, ["pasta"]);
    assert_eq!(found(&fx, "tomat").await, ["soup"]);
    assert_eq!(found(&fx, "roa").await, ["soup"]);
    assert_eq!(found(&fx, "roasting").await, ["soup"]);
    // a fragment past the stem ("running" is indexed as "run") is completed to the whole words
    // of the index that start with it (tests/search_fragments.rs)
    assert_eq!(found(&fx, "runni").await, ["jam"]);
    assert_eq!(found(&fx, "running").await, ["jam"]);
    // one- and two-letter prefixes
    assert_eq!(sorted(found(&fx, "j").await), ["jam", "salsa"], "jam, jars, jalapeño");
    assert_eq!(found(&fx, "ja").await.len(), 2);
    assert_eq!(found(&fx, "wh").await, ["cheesecake"], "whisk");
    // a non-Latin token, and a word with an accent
    assert_eq!(found(&fx, "寿司").await, ["sushi"]);
    assert_eq!(found(&fx, "jalapeño").await, ["salsa"]);
    assert_eq!(found(&fx, "jalap").await, ["salsa"]);
    assert_eq!(found(&fx, "jalapeno").await, none, "accents are letters of their own");
    // punctuation splits words; each unquoted part is a prefix
    assert_eq!(found(&fx, "gluten-free").await, ["cheesecake"]);
    assert_eq!(found(&fx, "glut-fr").await, ["cheesecake"]);
    assert_eq!(found(&fx, "jars?").await, ["jam"]);
    // a quoted phrase is exact: whole words, in order
    assert_eq!(found(&fx, "\"olive oil\"").await, ["pasta"]);
    assert_eq!(found(&fx, "\"olive oi\"").await, none);
    assert_eq!(found(&fx, "\"oil olive\"").await, none);
    assert_eq!(sorted(found(&fx, "oil").await), ["pasta", "salsa"]);
    // negation, also of a prefix and on its own; a quoted negation is exact
    assert_eq!(found(&fx, "cream -tomato").await, ["cheesecake"]);
    assert_eq!(found(&fx, "cream -tom").await, ["cheesecake"]);
    assert_eq!(sorted(found(&fx, "-cream -rice").await), ["jam", "pasta", "salsa"]);
    assert_eq!(sorted(found(&fx, "rice -\"vin\"").await), ["sushi"]);
    assert_eq!(found(&fx, "rice -vin").await, none);
    // or
    assert_eq!(sorted(found(&fx, "jam or salsa").await), ["jam", "salsa"]);
    assert_eq!(sorted(found(&fx, "garlic or -cream").await), ["jam", "pasta", "salsa", "sushi"]);
    // stop words and punctuation alone find nothing
    assert_eq!(found(&fx, "the and of").await, none);
    assert_eq!(found(&fx, "%").await, none);
    assert_eq!(found(&fx, "?!").await, none);
    // no match in the middle of a word: the intended change from the substring search
    assert_eq!(found(&fx, "berry").await, none, "strawberry");
    assert_eq!(found(&fx, "cake").await, none, "cheesecake");
    assert_eq!(found(&fx, "nut").await, none, "walnut");
    assert_eq!(found(&fx, "eño").await, none, "jalapeño");
    // rank: a match in the title comes before a match in the steps
    assert_eq!(found(&fx, "rice or onion").await, ["sushi", "salsa"]);
}

const PIES: &[(&str, &str)] = &[
    ("apple-pie.cook", "---\ntitle: Apple Pie\n---\n\nBake the @apples{4} in a pie dish.\n"),
    ("mini-pies.cook", "---\ntitle: Mini Pies\n---\n\nFill the pies with @cherries{200%g}.\n"),
    ("stew.cook", "---\ntitle: Beef Stew\n---\n\nCut the @beef{500%g} into pieces. Pierce the @potatoes{3}.\n"),
    ("spice-cake.cook", "---\ntitle: Spice Cake\n---\n\nGrate the @nutmeg{1%tsp} over the @flour{200%g}.\n"),
    ("brittle.cook", "---\ntitle: Brittle\n---\n\nStir the @nuts{200%g} into the @tomato jam{2%tbsp}.\n"),
];

/// A typed word that is a word of the collection matches as a whole word only (docs/MCP.md,
/// "Search"): `pie` no longer finds "pieces"; a word that is not one keeps its prefix; `pie*`
/// is a prefix; a plural or singular in the collection makes a known word both ways, also on
/// SQLite, where Porter stems "pies" to "pi" and "pie" to "pie".
#[tokio::test]
async fn a_word_of_the_collection_matches_as_a_whole_word_only() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(PIES).await else { return };
    let all = ["apple-pie", "brittle", "mini-pies", "spice-cake", "stew"];
    let without = |gone: &[&str]| -> Vec<String> { all.iter().filter(|p| !gone.contains(p)).map(|p| p.to_string()).collect() };

    // a known word: the word and its plural, not the longer words that start with it
    assert_eq!(sorted(found(&fx, "pie").await), ["apple-pie", "mini-pies"], "not pieces or pierce");
    assert_eq!(sorted(found(&fx, "Pies").await), ["apple-pie", "mini-pies"]);
    // `word*`: every word that starts with it
    assert_eq!(sorted(found(&fx, "pie*").await), ["apple-pie", "mini-pies", "stew"]);
    assert_eq!(found(&fx, "pie* -pie").await, ["stew"]);
    // the collection says only "pieces", "nuts", "brittle": the other form is a known word too
    assert_eq!(found(&fx, "piece").await, ["stew"]);
    assert_eq!(found(&fx, "nut").await, ["brittle"], "not nutmeg");
    assert_eq!(found(&fx, "brittles").await, ["brittle"]);
    // not a word of the collection: a prefix, completed as before
    assert_eq!(found(&fx, "nutm").await, ["spice-cake"]);
    assert_eq!(found(&fx, "tom").await, ["brittle"]);
    assert_eq!(found(&fx, "potat").await, ["stew"]);
    assert_eq!(found(&fx, "pierci").await, ["stew"], "completed with an ending");
    // too short for the vocabulary: a prefix
    assert_eq!(sorted(found(&fx, "pi").await), ["apple-pie", "mini-pies", "stew"]);
    // negated: the whole word, or with a star every word that starts with it
    assert_eq!(sorted(found(&fx, "-nut").await), without(&["brittle"]));
    assert_eq!(sorted(found(&fx, "-nut*").await), without(&["brittle", "spice-cake"]));
    assert_eq!(sorted(found(&fx, "-pie").await), without(&["apple-pie", "mini-pies"]));
    assert_eq!(sorted(found(&fx, "-pie*").await), without(&["apple-pie", "mini-pies", "stew"]));
    assert_eq!(found(&fx, "stew or -nut* -pie*").await.len(), 1, "the stew only");
}
