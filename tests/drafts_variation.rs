//! Variations (`POST /api/recipes/draft` with `source: "variation"`, docs/DRAFTS.md): a saved
//! recipe rewritten by the model as the user asks, answered as a draft of a new recipe that
//! names the original in `adapted_from`.
//!
//! The model is a local OpenAI-style stub on 127.0.0.1. The checks of the request need no
//! database; the tests that read or save recipes need `TEST_DATABASE_URL` and skip without it.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use common::*;
use simmer::config::Config;
use simmer::draft::DraftRequest;
use simmer::service::AppService;
use serde_json::{json, Value};
use tokio::net::TcpListener;

// ----- stubs ----------------------------------------------------------------------------------

struct Model {
    url: String,
    bodies: Arc<Mutex<Vec<Value>>>,
}

/// OpenAI-style stub answering every request with `answer`.
async fn model_server(answer: Value) -> Model {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let b = bodies.clone();
    let text = json!({"choices": [{"message": {"role": "assistant", "content": answer.to_string()}}]}).to_string();
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let (b, text) = (b.clone(), text.clone());
            async move {
                b.lock().unwrap().push(body);
                (StatusCode::OK, [("content-type", "application/json")], text)
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { url: format!("http://{addr}/v1"), bodies }
}

impl Model {
    fn asked(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }
    fn system(&self, n: usize) -> String {
        self.bodies.lock().unwrap()[n]["messages"][0]["content"].as_str().unwrap().to_string()
    }
    fn user(&self, n: usize) -> String {
        self.bodies.lock().unwrap()[n]["messages"][1]["content"].as_str().unwrap().to_string()
    }
}

fn with_model(cfg: &mut Config, model: &Model) {
    cfg.llm_base_url = model.url.clone();
    cfg.llm_base_url_fallback = String::new();
}

fn no_db_service(f: impl FnOnce(&mut Config)) -> AppService {
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(200)).connect_lazy(url).unwrap().into();
    let mut cfg = Config::for_tests(url);
    f(&mut cfg);
    AppService::from_parts(pool, cfg)
}

async fn draft(svc: &AppService, body: Value) -> (StatusCode, Value) {
    let app = common::app(svc);
    http(&app, "POST", "/api/recipes/draft", &[], body).await
}

fn warnings(v: &Value) -> Vec<String> {
    v["warnings"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

/// The recipe a variation is made of: credited, linked, labelled, with a picture key the
/// model must never see.
const PANCAKES: &str = "---\ntitle: Pancakes\ndescription: Light and quick.\nservings: 4\nauthor: Ann Example\nsource: https://example.com/pancakes\n\
tags: [breakfast, Quick]\ncategory: Breakfast\n---\n\nMix @flour{2%cups}, @milk{1%cup} and @lemon juice{1%tbsp}.\n\nFry for ~{3%minutes} per side.\n";

/// What a model answers for a "low acid" variation: it also tries to set the fields that are
/// not its to choose (author, source, tags).
fn low_acid_answer() -> Value {
    json!({"recipe": {"title": "Pancakes (low acid)", "description": "Light and quick.", "author": "The Model", "source": "https://model.example/x",
        "servings": 4, "tags": ["invented"], "categories": [], "suggested_tags": ["Quick", "Dessert", "Gentle"], "suggested_categories": [],
        "body": "Mix @flour{2%cups} and @oat milk{1%cup}.\n\nFry for ~{3%minutes} per side.\n"},
        "changes": ["Left out the lemon juice: citrus is a common reflux trigger", "Replaced the milk with oat milk, which is lower in fat"],
        "warnings": []})
}

const HEARTBURN: &str = "Modify this recipe to minimize heartburn (acid reflux) triggers while keeping it as close as possible to the original flavor and method.";

// ----- the request (no database) --------------------------------------------------------------

#[tokio::test]
async fn the_request_is_checked_before_anything_is_asked() {
    let model = model_server(low_acid_answer()).await;
    let svc = no_db_service(|c| with_model(c, &model));
    let ok = || json!({"source": "variation", "recipe": "pancakes", "instruction": "less acid"});
    let with = |k: &str, v: Value| {
        let mut b = ok();
        b[k] = v;
        b
    };
    let without = |k: &str| {
        let mut b = ok();
        b.as_object_mut().unwrap().remove(k);
        b
    };
    let cases = [
        (without("recipe"), "needs `recipe`"),
        (with("recipe", json!("  ")), "needs `recipe`"),
        (without("instruction"), "needs `instruction`"),
        (with("instruction", json!(" \n ")), "needs `instruction`"),
        (with("instruction", json!("x".repeat(2001))), "the instruction is too long (2001 characters; the limit is 2000"),
        (with("context", json!("x".repeat(8001))), "`context` is too long (8001 characters; the limit is 8000)"),
        (with("instruction", json!("less\u{0}acid")), "NUL"),
        (with("url", json!("https://example.com/p")), "`url` cannot be used with source=variation"),
        (with("text", json!("Pancakes")), "`text` cannot be used with source=variation"),
        (with("images", json!([{"media_type": "image/png", "data": "iVBORw0KGgo="}])), "`images` cannot be used"),
        (with("choices", json!(true)), "`choices` cannot be used"),
        (with("pick", json!({"title": "Pancakes"})), "`pick` cannot be used"),
        (with("combine", json!(true)), "`combine` cannot be used"),
        // and the variation fields mean nothing to the other sources
        (json!({"source": "text", "text": "Pancakes: mix flour and milk.", "instruction": "less acid"}), "`instruction` is only for source=variation"),
        (json!({"source": "url", "url": "https://example.com/p", "recipe": "pancakes"}), "`recipe` is only for source=variation"),
        (json!({"source": "text", "text": "Pancakes: mix flour and milk.", "copy_image": true}), "`copy_image` is only for source=variation"),
    ];
    for (body, want) in cases {
        let (st, v) = draft(&svc, body.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}: {v}");
        assert_eq!(v["error"]["code"], "bad_request", "{v}");
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.contains(want), "{body}: {msg}");
        assert!(!msg.contains("xxxxxxxxxx"), "the message never quotes the user's words");
    }
    assert_eq!(model.asked(), 0);
    // exactly the limit is fine as far as the checks go (the lazy pool then fails to find the recipe)
    let (st, v) = draft(&svc, with("instruction", json!("x".repeat(2000)))).await;
    assert_ne!(st, StatusCode::BAD_REQUEST, "{v}");
}

#[tokio::test]
async fn a_variation_needs_the_drafts_and_the_ask_feature() {
    let model = model_server(low_acid_answer()).await;
    for (off, feature) in [("ask", "ask"), ("drafts", "drafts")] {
        let svc = no_db_service(|c| {
            with_model(c, &model);
            match off {
                "ask" => c.ai.ask = false,
                _ => c.ai.drafts = false,
            }
        });
        let (st, v) = draft(&svc, json!({"source": "variation", "recipe": "pancakes", "instruction": "less acid"})).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
        assert_eq!(v["error"]["code"], "feature_off", "{v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(&format!("ai.features.{feature}")), "{v}");
    }
    // no model configured: 503, as for Ask
    let svc = no_db_service(|c| c.llm_model = String::new());
    let (st, v) = draft(&svc, json!({"source": "variation", "recipe": "pancakes", "instruction": "less acid"})).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(model.asked(), 0);
}

// ----- with a database ------------------------------------------------------------------------

#[tokio::test]
async fn a_variation_is_a_new_draft_that_names_its_original() {
    let (_g, fx) = fixture!(&[("pancakes.cook", PANCAKES), ("crepes.cook", "---\ntitle: Crepes\ntags: [Dessert]\n---\n\nStir @egg{1}.\n")]);
    let model = model_server(low_acid_answer()).await;
    let mut cfg = fx.cfg.clone();
    with_model(&mut cfg, &model);
    let svc = fx.service_with(cfg);
    let parent = svc.get_recipe("pancakes").await.unwrap();
    assert!(parent.adapted_from.is_none());

    let (st, v) = draft(&svc, json!({"source": "variation", "recipe": "pancakes", "instruction": HEARTBURN})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["kind"].as_str(), v["method"].as_str(), v["model"].as_str()), (Some("draft"), Some("ai"), Some("test-model")));
    let d = &v["draft"];
    assert_eq!(d["title"], "Pancakes (low acid)");
    assert_eq!(d["adapted_from"], parent.summary.id.to_string());
    // the original's labels, respelled as they exist; nothing of its origin, credit or picture
    assert_eq!(d["tags"], json!(["breakfast", "Quick"]));
    assert_eq!(d["categories"], json!(["Breakfast"]));
    assert_eq!((d["source"].clone(), d["author"].clone()), (Value::Null, Value::Null));
    assert!(d.get("image").is_none(), "{d}");
    // suggestions are existing labels the draft does not have yet
    assert_eq!(d["suggested_tags"], json!(["Dessert"]));
    assert_eq!(d["body"], "Mix @flour{2%cups} and @oat milk{1%cup}.\n\nFry for ~{3%minutes} per side.\n");
    let w = warnings(&v);
    assert_eq!(w[0], "Adapted by AI from \"Pancakes\"; check the amounts and that the change does what you asked.");
    assert_eq!(w[1], "Changed: Left out the lemon juice: citrus is a common reflux trigger");
    assert_eq!(w[2], "Changed: Replaced the milk with oat milk, which is lower in fat");
    // the preview is the recipe as it would be saved, with the key
    let p = &v["preview"];
    assert_eq!(p["ok"], true, "{p}");
    let src = p["source"].as_str().unwrap();
    assert!(src.contains(&format!("adapted_from: {}\n", parent.summary.id)), "{src}");
    assert!(!src.contains("author:") && !src.contains("source:"), "{src}");

    // what the model was given: the variation prompt, the recipe without its front matter, the request
    assert!(model.system(0).contains("Change only what the request needs"));
    let u = model.user(0);
    assert!(u.contains("titled \"Pancakes\"") && u.contains("Mix @flour{2%cups}, @milk{1%cup} and @lemon juice{1%tbsp}."), "{u}");
    assert!(u.contains(&format!("<<<REQUEST\n{HEARTBURN}\nREQUEST>>>")), "{u}");
    assert!(u.contains("Description: Light and quick.\nServings: 4\n"), "{u}");
    for absent in ["Ann Example", "example.com", "id:", "<<<PLAN"] {
        assert!(!u.contains(absent), "{absent}: {u}");
    }
    assert!(u.contains("tags: [") && u.contains("\"Dessert\""), "the existing labels are offered: {u}");

    // with an answer from Ask as the plan
    let (st, _) = draft(&svc, json!({"source": "variation", "recipe": parent.summary.id.to_string(), "instruction": "Make it so", "context": "1. Leave out the lemon juice."})).await;
    assert_eq!(st, StatusCode::OK);
    assert!(model.user(1).contains("<<<PLAN\n1. Leave out the lemon juice.\nPLAN>>>"), "{}", model.user(1));

    // saved through the create path, the new recipe names its original, which is unchanged
    let r = svc
        .draft_recipe(DraftRequest { source: "variation".into(), recipe: Some("pancakes".into()), instruction: Some("less acid".into()), ..Default::default() })
        .await
        .unwrap()
        .into_draft()
        .unwrap();
    assert_eq!(r.draft.adapted_from, Some(parent.summary.id));
    let saved = svc.create_recipe(r.draft.to_input()).await.unwrap();
    assert_eq!(saved.recipe.as_ref().and_then(|d| d.adapted_from.as_ref()).map(|l| l.title.as_str()), Some("Pancakes"));
    let child = svc.get_recipe(&saved.id.unwrap().to_string()).await.unwrap();
    let link = child.adapted_from.expect("adapted_from resolves");
    assert_eq!((link.id, link.title.as_str(), link.slug.as_str()), (parent.summary.id, "Pancakes", "pancakes"));
    assert_eq!(child.metadata.get("adapted_from"), Some(&json!(parent.summary.id.to_string())));
    let again = svc.get_recipe("pancakes").await.unwrap();
    assert_eq!(again.summary.blob_sha, parent.summary.blob_sha, "the original is never changed");

    // the original gone: nothing to show, and no error
    svc.delete_recipe_opts("pancakes", rev(&parent.summary.blob_sha)).await.unwrap();
    let child = svc.get_recipe(&saved.id.unwrap().to_string()).await.unwrap();
    assert!(child.adapted_from.is_none());
}

/// A main picture the variation may copy: a real picture path, marked made by AI, plus a
/// gallery picture that must not come along.
const PIC: &str = "images/aa/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.jpg";
const GALLERY: &str = "images/bb/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.jpg";

#[tokio::test]
async fn a_variation_can_copy_the_original_main_picture() {
    let pictured = format!(
        "---\ntitle: Pancakes\nimage: {PIC}\nimage_generated: true\nimages:\n  - {GALLERY}\n---\n\nMix @flour{{1%cup}}.\n"
    );
    let (_g, fx) = fixture!(&[
        ("pancakes.cook", pictured.as_str()),
        ("rice.cook", "---\ntitle: Rice\n---\n\nCook @rice{1%cup}.\n"),
        ("stew.cook", "---\ntitle: Stew\nimage: https://example.com/stew.jpg\n---\n\nSimmer @beef{1%kg}.\n"),
    ]);
    let model = model_server(low_acid_answer()).await;
    let mut cfg = fx.cfg.clone();
    with_model(&mut cfg, &model);
    let svc = fx.service_with(cfg);

    // absent and false leave the picture off, as before
    for body in [
        json!({"source": "variation", "recipe": "pancakes", "instruction": "less acid"}),
        json!({"source": "variation", "recipe": "pancakes", "instruction": "less acid", "copy_image": false}),
    ] {
        let (st, v) = draft(&svc, body).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert!(v["draft"].get("image").is_none(), "{v}");
        assert!(v["draft"].get("image_generated").is_none(), "{v}");
        let src = v["preview"]["source"].as_str().unwrap();
        assert!(!src.contains("image:"), "{src}");
    }

    let (st, v) = draft(&svc, json!({"source": "variation", "recipe": "pancakes", "instruction": "less acid", "copy_image": true})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["draft"]["image"], PIC);
    assert_eq!(v["draft"]["image_generated"], true);
    let src = v["preview"]["source"].as_str().unwrap();
    assert!(src.contains(&format!("image: {PIC}\n")), "{src}");
    assert!(src.contains("image_generated: true\n"), "{src}");
    assert!(!src.contains("bbbbbbbb"), "the gallery is not copied: {src}");
    // the model still does not see the picture
    let u = model.user(model.asked() - 1);
    assert!(!u.contains("aaaaaaaa"), "{u}");

    // nothing of its own to copy: a warning, and still no picture
    for slug in ["rice", "stew"] {
        let (st, v) = draft(&svc, json!({"source": "variation", "recipe": slug, "instruction": "less acid", "copy_image": true})).await;
        assert_eq!(st, StatusCode::OK, "{slug}: {v}");
        assert!(v["draft"].get("image").is_none(), "{slug}: {v}");
        let w = warnings(&v);
        assert_eq!(w.last().map(String::as_str), Some("The original has no picture to copy."), "{slug}: {w:?}");
    }
}

#[tokio::test]
async fn an_unknown_recipe_is_404_and_odd_keys_resolve_to_nothing() {
    let (_g, fx) = fixture!(&[
        ("a.cook", "---\ntitle: A\nadapted_from: not-an-id\n---\n\nStir.\n"),
        ("b.cook", "---\ntitle: B\nadapted_from: 7d3a3f0e-0000-4000-8000-000000000000\n---\n\nStir.\n"),
        // a recipe that names itself is not its own original
        ("c.cook", "---\ntitle: C\nid: 5b1e2c3d-0000-4000-8000-000000000001\nadapted_from: 5b1e2c3d-0000-4000-8000-000000000001\n---\n\nStir.\n"),
    ]);
    let model = model_server(low_acid_answer()).await;
    let mut cfg = fx.cfg.clone();
    with_model(&mut cfg, &model);
    let svc = fx.service_with(cfg);
    let (st, v) = draft(&svc, json!({"source": "variation", "recipe": "no-such-recipe", "instruction": "less acid"})).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["error"]["code"], "not_found");
    assert_eq!(model.asked(), 0);
    for slug in ["a", "b", "c"] {
        assert!(svc.get_recipe(slug).await.unwrap().adapted_from.is_none(), "{slug}");
    }
    let a = svc.get_recipe("a").await.unwrap();
    // the HTTP detail carries the field (null here)
    let app = common::app(&svc);
    let (st, v) = http(&app, "GET", &format!("/api/recipes/{}", a.summary.id), &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v.as_object().unwrap().contains_key("adapted_from") && v["adapted_from"].is_null(), "{v}");
}
