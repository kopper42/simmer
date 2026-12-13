//! Variations in the index (docs/DRAFTS.md, "Variations of a saved recipe"): the front matter
//! key `adapted_from` is the one fact; the indexer writes it into `recipes.adapted_from`, the
//! list filters on it (`variation`, `adapted_from`) and says per summary whether a recipe is a
//! variation, and the detail names the id also when its recipe is gone (`adapted_from_id`).
//! An ordinary edit keeps the key, removing it clears the column, and an index of the previous
//! format is filled by the upgrade's reindex.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset); runs on
//! PostgreSQL and on SQLite.

mod common;

use axum::http::StatusCode;
use common::*;
use serde_json::{json, Value};
use simmer::models::{ListQuery, RecipeInput, RestoreRequest};
use simmer::service::AppService;

const ORIG: &str = "0b6f0bfa-3f39-4f6e-9a2e-6a3b9f0e5a11";
const SELF_ID: &str = "5b1e2c3d-0000-4000-8000-000000000001";
const GONE: &str = "7d3a3f0e-0000-4000-8000-000000000000";

fn files() -> Vec<(&'static str, String)> {
    vec![
        ("pancakes.cook", format!("---\ntitle: Pancakes\nid: {ORIG}\ntags: [breakfast]\n---\n\nMix @flour{{2%cups}}.\n")),
        // the value is trimmed and read as any UUID form (upper case here)
        ("oat-pancakes.cook", format!("---\ntitle: Oat pancakes\ntags: [breakfast, quick]\nadapted_from: \"  {}  \"\n---\n\nMix @oats{{2%cups}}.\n", ORIG.to_uppercase())),
        // the key's spelling is normalised like every key (`Adapted-From:`)
        ("vegan-pancakes.cook", format!("---\ntitle: Vegan pancakes\nAdapted-From: {ORIG}\n---\n\nMix @flour{{2%cups}} and @water{{1%cup}}.\n")),
        // its original was never indexed (deleted): still a variation
        ("orphan.cook", format!("---\ntitle: Orphan\nadapted_from: {GONE}\n---\n\nStir.\n")),
        ("bad.cook", "---\ntitle: Bad\nadapted_from: not-an-id\n---\n\nStir.\n".to_string()),
        ("self.cook", format!("---\ntitle: Self\nid: {SELF_ID}\nadapted_from: {SELF_ID}\n---\n\nStir.\n")),
        ("plain.cook", "---\ntitle: Plain\ntags: [quick]\n---\n\nStir.\n".to_string()),
    ]
}

macro_rules! variations_fixture {
    () => {{
        let owned = files();
        let refs: Vec<(&str, &str)> = owned.iter().map(|(p, c)| (*p, c.as_str())).collect();
        fixture!(&refs)
    }};
}

/// `recipes.adapted_from` per path, as text (NULL as None).
async fn column(svc: &AppService) -> Vec<(String, Option<String>)> {
    let paths = simmer::db::testing::strings(&svc.pool, "SELECT path FROM recipes ORDER BY path", &[]).await;
    let mut out = vec![];
    for p in paths {
        let v = simmer::db::testing::opt_string(&svc.pool, "SELECT CAST(adapted_from AS TEXT) FROM recipes WHERE path = $1", &[&p]).await;
        out.push((p, v));
    }
    out
}

fn expected_column() -> Vec<(String, Option<String>)> {
    [
        ("bad.cook", None),
        ("oat-pancakes.cook", Some(ORIG)),
        ("orphan.cook", Some(GONE)),
        ("pancakes.cook", None),
        ("plain.cook", None),
        ("self.cook", None),
        ("vegan-pancakes.cook", Some(ORIG)),
    ]
    .into_iter()
    .map(|(p, v)| (p.to_string(), v.map(str::to_string)))
    .collect()
}

/// The slugs a list query finds, in list order, and its total.
async fn slugs(svc: &AppService, q: ListQuery) -> (Vec<String>, i64) {
    let l = svc.list_recipes(q).await.unwrap();
    (l.recipes.iter().map(|r| r.slug.clone()).collect(), l.total)
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn only(variation: bool) -> ListQuery {
    ListQuery { variation: Some(variation), ..Default::default() }
}

fn of(reference: &str) -> ListQuery {
    ListQuery { adapted_from: Some(reference.to_string()), ..Default::default() }
}

#[tokio::test]
async fn the_index_column_holds_the_original_a_recipe_names() {
    let (_g, fx) = variations_fixture!();
    let svc = &fx.svc;
    assert_eq!(column(svc).await, expected_column());

    // the summary flag comes from the column, in every list answer
    let all = svc.list_recipes(ListQuery::default()).await.unwrap();
    let flags: Vec<(&str, bool)> = all.recipes.iter().map(|r| (r.slug.as_str(), r.variation)).collect();
    assert_eq!(
        flags,
        [("bad", false), ("oat-pancakes", true), ("orphan", true), ("pancakes", false), ("plain", false), ("self", false), ("vegan-pancakes", true)]
    );

    // the detail: a resolvable original, one that is gone, and keys that name nothing
    let oat = svc.get_recipe("oat-pancakes").await.unwrap();
    assert!(oat.summary.variation);
    assert_eq!(oat.adapted_from_id.map(|i| i.to_string()).as_deref(), Some(ORIG));
    assert_eq!(oat.adapted_from.as_ref().map(|l| (l.title.as_str(), l.slug.as_str())), Some(("Pancakes", "pancakes")));
    let orphan = svc.get_recipe("orphan").await.unwrap();
    assert!(orphan.summary.variation && orphan.adapted_from.is_none());
    assert_eq!(orphan.adapted_from_id.map(|i| i.to_string()).as_deref(), Some(GONE));
    for slug in ["bad", "self", "plain", "pancakes"] {
        let d = svc.get_recipe(slug).await.unwrap();
        assert!(!d.summary.variation && d.adapted_from.is_none() && d.adapted_from_id.is_none(), "{slug}");
    }

    // over HTTP: `variation` on every summary and on the detail, `adapted_from_id` on the detail
    let app = common::app(svc);
    let (st, v) = http(&app, "GET", "/api/recipes", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["recipes"].as_array().unwrap().iter().all(|r| r["variation"].is_boolean()), "{v}");
    assert!(v["recipes"].as_array().unwrap().iter().all(|r| r.get("adapted_from_id").is_none()), "summaries carry only the flag: {v}");
    let (_, d) = http(&app, "GET", "/api/recipes/orphan", &[], Value::Null).await;
    assert_eq!((d["variation"].clone(), d["adapted_from"].clone(), d["adapted_from_id"].clone()), (json!(true), Value::Null, json!(GONE)));
    let (_, d) = http(&app, "GET", "/api/recipes/plain", &[], Value::Null).await;
    assert_eq!((d["variation"].clone(), d["adapted_from_id"].clone()), (json!(false), Value::Null));
}

#[tokio::test]
async fn the_list_filters_on_variations_and_on_their_original() {
    let (_g, fx) = variations_fixture!();
    let svc = &fx.svc;
    assert_eq!(slugs(svc, only(true)).await, (names(&["oat-pancakes", "orphan", "vegan-pancakes"]), 3));
    assert_eq!(slugs(svc, only(false)).await, (names(&["bad", "pancakes", "plain", "self"]), 4));
    assert_eq!(slugs(svc, ListQuery::default()).await.1, 7);

    // the original by id (any UUID form), path or slug
    let two = (names(&["oat-pancakes", "vegan-pancakes"]), 2);
    for r in [ORIG.to_string(), ORIG.to_uppercase(), "pancakes".into(), "pancakes.cook".into(), format!(" {ORIG} ")] {
        assert_eq!(slugs(svc, of(&r)).await, two, "{r}");
    }
    assert_eq!(slugs(svc, of(GONE)).await, (names(&["orphan"]), 1), "an original that is gone, by its id");
    assert_eq!(slugs(svc, of("plain")).await, (vec![], 0), "a recipe without variations");
    assert_eq!(slugs(svc, of("no-such-recipe")).await, (vec![], 0), "a reference to nothing matches nothing");
    assert_eq!(slugs(svc, of("")).await.1, 7, "an empty value is no filter");

    // with the other filters, paging and the total
    let q = ListQuery { tag: Some("quick".into()), ..only(true) };
    assert_eq!(slugs(svc, q).await, (names(&["oat-pancakes"]), 1));
    let q = ListQuery { tag: Some("quick".into()), ..only(false) };
    assert_eq!(slugs(svc, q).await, (names(&["plain"]), 1));
    let q = ListQuery { q: Some("pancakes".into()), ..only(true) };
    assert_eq!(slugs(svc, q).await.1, 2);
    let q = ListQuery { ingredient: Some("oats".into()), ..of("pancakes") };
    assert_eq!(slugs(svc, q).await, (names(&["oat-pancakes"]), 1));
    let q = ListQuery { variation: Some(false), ..of("pancakes") };
    assert_eq!(slugs(svc, q).await, (vec![], 0));
    let q = ListQuery { limit: Some(1), offset: Some(1), ..only(true) };
    assert_eq!(slugs(svc, q).await, (names(&["orphan"]), 3));
    let q = ListQuery { limit: Some(1), offset: Some(1), ..of(ORIG) };
    assert_eq!(slugs(svc, q).await, (names(&["vegan-pancakes"]), 2));

    // the facet counts take the same filters
    let f = svc.facets(only(true)).await.unwrap();
    assert_eq!(f.total, 3);
    assert_eq!(svc.facets(ListQuery { tag: Some("breakfast".into()), ..only(true) }).await.unwrap().total, 1);
    assert_eq!(svc.facets(of("pancakes")).await.unwrap().total, 2);
    assert_eq!(svc.facets(of("no-such-recipe")).await.unwrap().total, 0);
    assert_eq!(svc.facets(ListQuery::default()).await.unwrap().total, 7);

    // over HTTP, and the entity tag differs per filter
    let app = common::app(svc);
    let (st, v) = http(&app, "GET", "/api/recipes?variation=true&limit=2", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["total"].clone(), v["recipes"].as_array().unwrap().len()), (json!(3), 2));
    assert!(v["recipes"].as_array().unwrap().iter().all(|r| r["variation"] == true));
    let (_, v) = http(&app, "GET", "/api/recipes?adapted_from=pancakes&tag=quick", &[], Value::Null).await;
    assert_eq!(v["recipes"].as_array().unwrap().iter().map(|r| r["slug"].as_str().unwrap()).collect::<Vec<_>>(), ["oat-pancakes"]);
    let (_, v) = http(&app, "GET", "/api/facets?variation=false", &[], Value::Null).await;
    assert_eq!(v["total"], 4, "{v}");
    let (st, v) = http(&app, "GET", "/api/recipes?variation=maybe", &[], Value::Null).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let mut tags = vec![];
    for uri in ["/api/recipes", "/api/recipes?variation=true", "/api/recipes?variation=false", "/api/recipes?adapted_from=pancakes"] {
        let (st, h) = etag_of(&app, uri).await;
        assert_eq!(st, StatusCode::OK, "{uri}");
        tags.push(h);
    }
    for (i, a) in tags.iter().enumerate() {
        assert!(!a.is_empty());
        for b in &tags[i + 1..] {
            assert_ne!(a, b, "{tags:?}");
        }
    }
}

/// The status and `ETag` of an anonymous GET (reading is open in the test configuration).
async fn etag_of(app: &axum::Router, uri: &str) -> (StatusCode, String) {
    use axum::body::Body;
    use tower::ServiceExt;
    let resp = app.clone().oneshot(axum::http::Request::builder().method("GET").uri(uri).body(Body::empty()).unwrap()).await.unwrap();
    let tag = resp.headers().get("etag").and_then(|h| h.to_str().ok()).unwrap_or_default().to_string();
    (resp.status(), tag)
}

#[tokio::test]
async fn mcp_recipes_search_takes_the_variation_filters() {
    let (_g, fx) = variations_fixture!();
    let app = common::app(&fx.svc);
    let (err, v) = mcp(&app, "recipes_search", json!({"variation": true})).await;
    assert!(!err, "{v}");
    assert_eq!(v["total"], 3, "{v}");
    assert!(v["recipes"].as_array().unwrap().iter().all(|r| r["variation"] == true), "{v}");
    let (err, v) = mcp(&app, "recipes_search", json!({"adapted_from": "pancakes", "tag": "quick"})).await;
    assert!(!err, "{v}");
    assert_eq!(v["recipes"].as_array().unwrap().iter().map(|r| r["slug"].as_str().unwrap()).collect::<Vec<_>>(), ["oat-pancakes"]);
    let (err, v) = mcp(&app, "recipes_search", json!({"variation": false, "limit": 2})).await;
    assert!(!err, "{v}");
    assert_eq!((v["total"].clone(), v["recipes"].as_array().unwrap().len()), (json!(4), 2));
    assert!(v["recipes"].as_array().unwrap().iter().all(|r| r["variation"] == false), "{v}");
    // the menu counts have no MCP tool; the REST route takes the same filter
    let (st, v) = http(&app, "GET", &format!("/api/facets?adapted_from={ORIG}"), &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["total"], 2, "{v}");
}

/// An edit through the web editor sends the whole file with only the changed keys rewritten,
/// and an update from fields (API and MCP clients) starts from the file's metadata: neither
/// drops `adapted_from`. Removing the key ends the variation everywhere; a restore of an older
/// version brings it back, and the index follows each step.
#[tokio::test]
async fn an_edit_keeps_the_link_and_removing_the_key_ends_it() {
    let (_g, fx) = variations_fixture!();
    let svc = &fx.svc;
    let oat = svc.get_recipe("oat-pancakes").await.unwrap();
    let first = oat.summary.blob_sha.clone();
    let commit0 = oat.summary.commit_sha.clone().unwrap();

    // 1. the editor: the file as loaded, a changed step
    let edited = oat.cook_source.replace("Mix @oats{2%cups}.", "Mix @oats{3%cups} well.");
    let r = svc.update_recipe_opts("oat-pancakes", cook(&edited), rev(&first)).await.unwrap();
    let d = r.recipe.unwrap();
    assert!(d.summary.variation, "an ordinary edit keeps the link");
    assert_eq!(d.adapted_from.as_ref().map(|l| l.slug.as_str()), Some("pancakes"));
    assert!(fx.remote_file("oat-pancakes.cook").unwrap().contains("adapted_from:"));

    // 2. an update from fields (the body and a title), as API and MCP clients send it
    let input = RecipeInput { title: Some("Oat pancakes II".into()), body: Some("Mix @oats{4%cups}.\n".into()), ..Default::default() };
    let r = svc.update_recipe_opts("oat-pancakes", input, rev(&r.revision.unwrap())).await.unwrap();
    let d = r.recipe.unwrap();
    assert_eq!(d.summary.title, "Oat pancakes II");
    assert!(d.summary.variation, "an update from fields keeps the key");
    assert_eq!(slugs(svc, of("pancakes")).await.0, names(&["oat-pancakes", "vegan-pancakes"]));

    // 3. Remove: the key is gone from the file, and so is everything that follows from it
    let text = fx.remote_file("oat-pancakes.cook").unwrap();
    let without: String = text.lines().filter(|l| !l.starts_with("adapted_from:")).map(|l| format!("{l}\n")).collect();
    assert_ne!(without, text);
    let r = svc.update_recipe_opts("oat-pancakes", cook(&without), rev(&r.revision.unwrap())).await.unwrap();
    let d = r.recipe.unwrap();
    assert!(!d.summary.variation && d.adapted_from.is_none() && d.adapted_from_id.is_none());
    assert_eq!(simmer::db::testing::opt_string(&svc.pool, "SELECT CAST(adapted_from AS TEXT) FROM recipes WHERE path = 'oat-pancakes.cook'", &[]).await, None);
    assert_eq!(slugs(svc, of("pancakes")).await.0, names(&["vegan-pancakes"]));
    assert_eq!(slugs(svc, only(true)).await.0, names(&["orphan", "vegan-pancakes"]));
    assert!(slugs(svc, only(false)).await.0.contains(&"oat-pancakes".to_string()));

    // 4. the old version still says it was a variation; restoring it brings the link back
    let old = svc.recipe_version("oat-pancakes", &commit0).await.unwrap();
    assert!(old.detail.summary.variation, "a version is read by its own front matter");
    assert_eq!(old.detail.adapted_from_id.map(|i| i.to_string()).as_deref(), Some(ORIG));
    let cur = svc.get_recipe("oat-pancakes").await.unwrap();
    let r = svc.restore_recipe_opts("oat-pancakes", RestoreRequest { commit: commit0, ..Default::default() }, rev(&cur.summary.blob_sha)).await.unwrap();
    assert!(r.result.recipe.unwrap().summary.variation);
    assert_eq!(slugs(svc, of(ORIG)).await.0, names(&["oat-pancakes", "vegan-pancakes"]));

    // 5. a variation made by hand (the key typed into the raw text) counts the same
    let plain = svc.get_recipe("plain").await.unwrap();
    let typed = plain.cook_source.replace("tags: [quick]\n", &format!("tags: [quick]\nadapted_from: {ORIG}\n"));
    svc.update_recipe_opts("plain", cook(&typed), rev(&plain.summary.blob_sha)).await.unwrap();
    assert_eq!(slugs(svc, of("pancakes")).await.0, names(&["oat-pancakes", "plain", "vegan-pancakes"]));
}

/// Deleting the original leaves its variations variations: the column keeps the id, the list
/// finds them by that id, and the detail names the id without a recipe.
#[tokio::test]
async fn a_variation_whose_original_was_deleted_is_still_a_variation() {
    let (_g, fx) = variations_fixture!();
    let svc = &fx.svc;
    let orig = svc.get_recipe("pancakes").await.unwrap();
    svc.delete_recipe_opts("pancakes", rev(&orig.summary.blob_sha)).await.unwrap();
    assert_eq!(slugs(svc, only(true)).await.0, names(&["oat-pancakes", "orphan", "vegan-pancakes"]));
    assert_eq!(slugs(svc, of(ORIG)).await.0, names(&["oat-pancakes", "vegan-pancakes"]));
    assert_eq!(slugs(svc, of("pancakes")).await, (vec![], 0), "the slug names nothing any more");
    let oat = svc.get_recipe("oat-pancakes").await.unwrap();
    assert!(oat.summary.variation && oat.adapted_from.is_none());
    assert_eq!(oat.adapted_from_id.map(|i| i.to_string()).as_deref(), Some(ORIG));
}

/// A database indexed before index format 12 has the column but no values (migration 0014 /
/// SQLite 0005 add it empty): the format bump makes the next sync a full reindex, which fills it.
#[tokio::test]
async fn the_upgrade_reindex_fills_the_column() {
    let (_g, fx) = variations_fixture!();
    let pool = &fx.svc.pool;
    simmer::db::testing::execute(pool, "UPDATE recipes SET adapted_from = NULL", &[]).await;
    simmer::db::testing::execute(pool, "UPDATE repo_state SET value = '11' WHERE key = 'index_format_version'", &[]).await;
    assert!(column(&fx.svc).await.iter().all(|(_, v)| v.is_none()));
    assert_eq!(slugs(&fx.svc, only(true)).await.1, 0, "as the previous format left it");
    let rep = fx.svc.sync_inner(false, "test").await.unwrap();
    assert!(rep.full, "the format bump forces a full reindex: {rep:?}");
    assert_eq!(column(&fx.svc).await, expected_column());
    assert_eq!(
        simmer::db::testing::opt_string(pool, "SELECT value FROM repo_state WHERE key = 'index_format_version'", &[]).await,
        Some(simmer::db::INDEX_FORMAT_VERSION.to_string())
    );
    assert_eq!(simmer::db::INDEX_FORMAT_VERSION, 12);
}
