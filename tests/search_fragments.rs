//! A partly typed word keeps its results (docs/MCP.md, "Search"; src/db/fts.rs): a fragment
//! that runs past the stem ("roasti" against the stem "roast") is completed through the
//! vocabulary of the index (`search_words`) to the whole words that start with it, on both
//! backends (`TEST_DATABASE_URL`; skipped when it is unset).
//!
//! * what a fragment finds, positive and negated, and what still does not match (a quoted
//!   fragment, the middle of a word);
//! * a fragment with more completions than are looked up still answers, as a prefix;
//! * typing a word letter by letter never loses the recipe, on either backend;
//! * the vocabulary follows the index: a single save adds its words without a full reindex,
//!   a full reindex rebuilds it without the words of deleted recipes;
//! * a new vocabulary cannot be served under an old validator (it changes only with the index
//!   generation).

mod common;

use common::{cook, rev, Fx, DB_LOCK};
use serde_json::{json, Value};
use simmer::db::{self, testing};
use simmer::models::{ListQuery, SyncRequest};

fn q(text: &str) -> ListQuery {
    ListQuery { q: Some(text.to_string()), ..Default::default() }
}

/// The recipes (file stems) a search finds, through the list; the facets must count the same.
async fn found(fx: &Fx, text: &str) -> Vec<String> {
    let list = db::list_recipes(&fx.svc.pool, &q(text)).await.unwrap_or_else(|e| panic!("{text:?}: {e}"));
    assert_eq!(list.total as usize, list.recipes.len(), "{text:?}");
    let facets: Value = serde_json::to_value(fx.svc.facets(q(text)).await.unwrap()).unwrap();
    assert_eq!(facets["total"], json!(list.total), "facets of {text:?}");
    let mut v: Vec<String> = list.recipes.into_iter().map(|r| r.path.trim_end_matches(".cook").to_string()).collect();
    v.sort();
    v
}

async fn words(fx: &Fx) -> Vec<String> {
    testing::strings(&fx.svc.pool, "SELECT word FROM search_words ORDER BY word", &[]).await
}

const ROAST: &str = "---\ntitle: Slow Roasting Vegetables\ndescription: Generously seasoned, quickly made and delicious.\ntags: [weeknight]\n---\n\n\
Start baking the @carrots{4} while running the @oven{}.\n\nServe with @strawberries{100%g}.\n";
const CHEESECAKE: &str = "---\ntitle: Cheesecake\n---\n\nWhisk @cream cheese{600%g} and @sugar{100%g}.\n";

const FILES: &[(&str, &str)] = &[("roast.cook", ROAST), ("cheesecake.cook", CHEESECAKE)];

#[tokio::test]
async fn a_fragment_past_the_stem_finds_the_recipe() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(FILES).await else { return };
    let none: Vec<String> = vec![];
    for t in ["roa", "roast", "roasti", "roastin", "roasting", "bakin", "runni", "Roasti", "ROASTIN", "bakin carro"] {
        assert_eq!(found(&fx, t).await, ["roast"], "{t:?}");
    }
    // negated: left out, also as a fragment
    assert_eq!(found(&fx, "-roasti").await, ["cheesecake"]);
    assert_eq!(found(&fx, "-roasti -cheese").await, none);
    assert_eq!(found(&fx, "cream -runni").await, ["cheesecake"]);
    // with `or`
    assert_eq!(found(&fx, "runni or whisk").await, ["cheesecake", "roast"]);
    // a quoted word is exact: no prefix, no completion
    assert_eq!(found(&fx, "\"roasti\"").await, none);
    assert_eq!(found(&fx, "\"roasting\"").await, ["roast"]);
    // still not the middle of a word
    assert_eq!(found(&fx, "berry").await, none, "strawberries");
    assert_eq!(found(&fx, "cake").await, none, "cheesecake");
    assert_eq!(found(&fx, "oasting").await, none);
    // multi-word unquoted terms are not completed (each part still a prefix)
    assert_eq!(found(&fx, "slow-roast").await, ["roast"]);
    // a fragment of no word, and punctuation, still answer
    assert_eq!(found(&fx, "zzzq").await, none);
    assert_eq!(found(&fx, "roasti' OR \"x").await, ["roast"], "roasti, or the word x");
}

#[tokio::test]
async fn typing_a_word_letter_by_letter_never_loses_the_recipe() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(FILES).await else { return };
    for word in ["generously", "quickly", "delicious", "roasting", "vegetables", "seasoned", "baking", "running", "strawberries", "weeknight", "carrots"] {
        let chars: Vec<char> = word.chars().collect();
        for n in 3..=chars.len() {
            let typed: String = chars[..n].iter().collect();
            let hits = found(&fx, &typed).await;
            assert!(hits.contains(&"roast".to_string()), "{typed:?} (typing {word:?}) lost the recipe: {hits:?}");
            // and in a search with a whole word before it
            let hits = found(&fx, &format!("carrots {typed}")).await;
            assert_eq!(hits, ["roast"], "carrots {typed:?}");
        }
    }
}

#[tokio::test]
async fn a_fragment_with_more_completions_than_are_looked_up_still_matches_as_a_prefix() {
    let _g = DB_LOCK.lock().await;
    // 50 words that start with `qux0`; only 40 are looked up (the shortest, then in order)
    let many: String = (1..=50).map(|i| format!("qux{i:04} ")).collect();
    let big = format!("---\ntitle: Many\n---\n\nStir @water{{}} {many}.\n");
    let late = "---\ntitle: Late\n---\n\nStir @salt{} qux0050.\n";
    let Some(fx) = Fx::new(&[("many.cook", big.as_str()), ("late.cook", late)]).await else { return };
    assert_eq!(testing::int(&fx.svc.pool, "SELECT count(*) FROM search_words WHERE word LIKE 'qux0%'", &[]).await, 50);
    assert_eq!(found(&fx, "qux0").await, ["late", "many"]);
    assert_eq!(found(&fx, "qux00").await, ["late", "many"]);
    assert_eq!(found(&fx, "qux005").await, ["late", "many"]);
    assert_eq!(found(&fx, "-qux0").await, Vec::<String>::new());
}

#[tokio::test]
async fn the_vocabulary_follows_the_index() {
    let _g = DB_LOCK.lock().await;
    let gone = "---\ntitle: Zucchini Fritters\n---\n\nGrate the @zucchinis{2}.\n";
    let Some(fx) = Fx::new(&[("roast.cook", ROAST), ("cheesecake.cook", CHEESECAKE), ("gone.cook", gone)]).await else { return };
    let w = words(&fx).await;
    for expected in ["roasting", "generously", "carrots", "strawberries", "weeknight", "oven", "cheesecake", "whisk", "zucchinis", "fritters"] {
        assert!(w.contains(&expected.to_string()), "{expected} missing from {w:?}");
    }
    // no stop words, nothing shorter than 3 letters, every word lower case
    for absent in ["the", "and", "with", "while", "4"] {
        assert!(!w.contains(&absent.to_string()), "{absent} in {w:?}");
    }
    assert!(w.iter().all(|x| x.chars().count() >= 3 && *x == x.to_lowercase()), "{w:?}");

    // a single save: its words are found without a full reindex
    let generation = db::get_state(&fx.svc.pool, db::STATE_INDEX_GENERATION).await.unwrap();
    assert_eq!(found(&fx, "caramelisi").await, Vec::<String>::new());
    fx.svc.create_recipe(cook("---\ntitle: Onions\n---\n\nKeep caramelising the @onions{3}.\n")).await.unwrap();
    assert_eq!(found(&fx, "caramelisi").await, ["onions"]);
    assert!(words(&fx).await.contains(&"caramelising".to_string()));
    let after = db::get_state(&fx.svc.pool, db::STATE_INDEX_GENERATION).await.unwrap();
    assert_ne!(generation, after, "the vocabulary changed with the index generation, so no validator can stay the same");

    // a single delete leaves the word (it matches nothing) and the search still answers
    let blob = db::list_recipes(&fx.svc.pool, &q("zucchini")).await.unwrap().recipes[0].blob_sha.clone();
    fx.svc.delete_recipe_opts("gone.cook", rev(&blob)).await.unwrap();
    assert!(words(&fx).await.contains(&"zucchinis".to_string()), "a single delete does not thin the vocabulary");
    assert_eq!(found(&fx, "zucchin").await, Vec::<String>::new());

    // a full reindex rebuilds it from the recipes there are now
    fx.svc.sync(SyncRequest { full: true }).await.unwrap();
    let w = words(&fx).await;
    assert!(!w.contains(&"zucchinis".to_string()) && !w.contains(&"fritters".to_string()), "{w:?}");
    assert!(w.contains(&"caramelising".to_string()) && w.contains(&"roasting".to_string()), "{w:?}");
    assert_eq!(found(&fx, "roasti").await, ["roast"]);
}

/// The ETag of a fragment search changes when a save adds a completion of it: the validator
/// is keyed on the index generation, which the same transaction raises.
#[tokio::test]
async fn a_new_completion_is_never_hidden_behind_a_304() {
    use tower::ServiceExt;
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(FILES).await else { return };
    let (svc, login) = common::session::offline(&fx.svc, common::session::USER, false);
    let app = simmer::routes::app(svc);
    let get = |etag: Option<String>| {
        let app = app.clone();
        let mut b = axum::http::Request::get("/api/recipes?q=caramelisi");
        for (k, v) in login.headers() {
            b = b.header(k, v);
        }
        if let Some(e) = etag {
            b = b.header("if-none-match", e);
        }
        let req = b.body(axum::body::Body::empty()).unwrap();
        async move {
            let res = app.oneshot(req).await.unwrap();
            let status = res.status();
            let etag = res.headers().get("etag").map(|v| v.to_str().unwrap().to_string());
            let body = http_body_util::BodyExt::collect(res.into_body()).await.unwrap().to_bytes();
            (status, etag, body)
        }
    };
    let (status, etag, body) = get(None).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["total"], json!(0));
    let etag = etag.expect("a validator");
    assert_eq!(get(Some(etag.clone())).await.0, axum::http::StatusCode::NOT_MODIFIED);
    fx.svc.create_recipe(cook("---\ntitle: Onions\n---\n\nKeep caramelising the @onions{3}.\n")).await.unwrap();
    let (status, _, body) = get(Some(etag)).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["total"], json!(1), "{v}");
}

/// The collection says "roasted", "baked" and "runs", never "roasting", "baking" or "running":
/// typing those words letter by letter still never loses the recipe (the started ending is
/// finished and matched through its stem), and a word that is not there stays not found.
#[tokio::test]
async fn a_word_the_collection_only_has_in_another_form_is_found_while_it_is_typed() {
    let _g = DB_LOCK.lock().await;
    const TRAY: &str = "---\ntitle: Roasted Roots\ndescription: Generous and quick.\n---\n\nThe @roots{500%g} are baked until the juice runs.\n";
    let Some(fx) = Fx::new(&[("tray.cook", TRAY), ("cheesecake.cook", CHEESECAKE)]).await else { return };
    let none: Vec<String> = vec![];
    for word in ["roasting", "roasted", "baking", "running", "generously"] {
        assert_eq!(found(&fx, word).await, ["tray"], "{word:?} as a whole word");
        for n in 3..=word.len() {
            assert_eq!(found(&fx, &word[..n]).await, ["tray"], "{:?} on the way to {word:?}", &word[..n]);
        }
    }
    assert_eq!(found(&fx, "-roasti").await, ["cheesecake"]);
    assert_eq!(found(&fx, "\"roasti\"").await, none);
    // no ending started, or nothing behind the finished word
    assert_eq!(found(&fx, "roastx").await, none);
    assert_eq!(found(&fx, "pastrami").await, none);
}
