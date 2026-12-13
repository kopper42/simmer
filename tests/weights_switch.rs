//! "Amounts by weight" on the recipe page: `weighable` on the recipe detail (src/density.rs
//! `weighable`) and `converted_to_weights` on `PUT /api/recipes/{id}` and `recipes_update`,
//! which only changes the commit subject ("Keep these weights"; docs/MCP.md).
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset).

use axum::http::StatusCode;
use serde_json::{json, Value};

mod common;
use common::*;

const CAKE: &str = "---\ntitle: Cake\n---\n\nMix @flour{2%cups}(sifted) with @butter{4%oz} and @eggs{2}.\n";
const CAKE_G: &str = "---\ntitle: Cake\n---\n\nMix @flour{250%g}(2 cups, sifted) with @butter{113%g} and @eggs{2}.\n";
const GRAMS: &str = "---\ntitle: Grams\n---\n\nMix @flour{250%g}, @salt{1%tsp}, @oil{=2%tbsp}, @./dough{1%cup} and @eggs{2}.\n";

impl Fx {
    async fn revision(&self, id: &str) -> String {
        self.svc.get_recipe(id).await.unwrap().summary.blob_sha
    }
}

fn subject(fx: &Fx) -> String {
    fx.last_message().lines().next().unwrap_or_default().to_string()
}

#[tokio::test]
async fn the_detail_says_whether_weights_could_change_an_amount() {
    let (_g, fx) = fixture!(&[("cake.cook", CAKE), ("grams.cook", GRAMS)]);
    let app = app(&fx.svc);
    let (st, v) = http(&app, "GET", "/api/recipes/cake", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["weighable"], true, "{v}");
    let (st, v) = http(&app, "GET", "/api/recipes/grams", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["weighable"], false, "only grams, a teaspoon, a fixed volume, a reference and a count");

    // the MCP tool serves the same detail
    let (err, r) = mcp(&app, "recipes_get", json!({"id": "cake"})).await;
    assert!(!err, "{r}");
    assert!(r.to_string().contains("weighable"), "{r}");
}

#[tokio::test]
async fn converted_to_weights_names_the_commit_and_the_history_shows_it() {
    let (_g, fx) = fixture!(&[("cake.cook", CAKE)]);
    let app = app(&fx.svc);
    let rev = fx.revision("cake").await;
    let (st, v) = http(&app, "PUT", "/api/recipes/cake", &[], json!({"cook": CAKE_G, "expected_revision": rev, "converted_to_weights": true})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], true, "{v}");
    assert_eq!(subject(&fx), "Convert recipe amounts to weights: Cake");
    let trailers = fx.last_trailers();
    assert!(trailers.contains("Recipe-Server-Op-Type: update"), "{trailers}");
    assert_eq!(fx.remote_file("cake.cook").unwrap(), CAKE_G);
    let (st, h) = http(&app, "GET", "/api/recipes/cake/history", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{h}");
    assert_eq!(h["versions"][0]["subject"], "Convert recipe amounts to weights: Cake");
    // the converted recipe has nothing left to weigh
    let (_, d) = http(&app, "GET", "/api/recipes/cake", &[], Value::Null).await;
    assert_eq!(d["weighable"], false, "{d}");

    // false is an ordinary update
    let rev = fx.revision("cake").await;
    let (st, v) = http(&app, "PUT", "/api/recipes/cake", &[], json!({"cook": CAKE, "expected_revision": rev, "converted_to_weights": false})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(subject(&fx), "Update recipe: Cake");
}

#[tokio::test]
async fn converted_to_weights_and_a_variation_instruction_are_refused_together() {
    let (_g, fx) = fixture!(&[("cake.cook", CAKE)]);
    let app = app(&fx.svc);
    let rev = fx.revision("cake").await;
    let commits = fx.commit_count();
    let (st, e) = http(&app, "PUT", "/api/recipes/cake", &[], json!({"cook": CAKE_G, "expected_revision": rev, "converted_to_weights": true, "variation_instruction": "make it vegan"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    assert_eq!(fx.commit_count(), commits);
    // a blank instruction is no instruction
    let (st, v) = http(&app, "PUT", "/api/recipes/cake", &[], json!({"cook": CAKE_G, "expected_revision": rev, "converted_to_weights": true, "variation_instruction": "  "})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(subject(&fx), "Convert recipe amounts to weights: Cake");
    // over MCP too
    let rev = fx.revision("cake").await;
    let (err, r) = mcp(&app, "recipes_update", json!({"id": "cake", "cook": CAKE, "expected_revision": rev, "converted_to_weights": true, "variation_instruction": "add salt"})).await;
    assert!(err, "{r}");
}

#[tokio::test]
async fn the_flag_is_part_of_the_idempotent_request_and_absent_hashes_as_before() {
    let (_g, fx) = fixture!(&[("cake.cook", CAKE)]);
    let app = app(&fx.svc);
    let rev = fx.revision("cake").await;
    let body = json!({"cook": CAKE_G, "expected_revision": rev, "converted_to_weights": true});
    let key = [("Idempotency-Key", "weights-1")];
    let (st, first) = http(&app, "PUT", "/api/recipes/cake", &key, body.clone()).await;
    assert_eq!(st, StatusCode::OK, "{first}");
    let hash = fx.last_trailers().lines().find_map(|l| l.strip_prefix("Recipe-Server-Request-Hash: ").map(str::to_string)).unwrap();
    let payload = serde_json::to_value(simmer::models::RecipeInput { partial: true, ..cook(CAKE_G) }).unwrap();
    let with_flag = simmer::service::request_hash("update", "cake", &json!({ "input": payload, "converted_to_weights": true }), Some(&rev));
    assert_eq!(hash, with_flag);
    let commits = fx.commit_count();
    let (st, again) = http(&app, "PUT", "/api/recipes/cake", &key, body.clone()).await;
    assert_eq!((st, &again["operation_id"]), (StatusCode::OK, &first["operation_id"]), "{again}");
    // the same key without the flag is another request
    let mut plain = body.clone();
    plain["converted_to_weights"] = json!(false);
    let (st, e) = http(&app, "PUT", "/api/recipes/cake", &key, plain).await;
    assert_eq!((st, e["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("idempotency_key_reused")), "{e}");
    assert_eq!(fx.commit_count(), commits);

    // false hashes exactly as an update without the field
    let rev = fx.revision("cake").await;
    let (st, v) = http(&app, "PUT", "/api/recipes/cake", &[], json!({"cook": CAKE, "expected_revision": rev, "converted_to_weights": false})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let hash = fx.last_trailers().lines().find_map(|l| l.strip_prefix("Recipe-Server-Request-Hash: ").map(str::to_string)).unwrap();
    let payload = serde_json::to_value(simmer::models::RecipeInput { partial: true, ..cook(CAKE) }).unwrap();
    assert_eq!(hash, simmer::service::request_hash("update", "cake", &json!({ "input": payload }), Some(&rev)));
}

#[tokio::test]
async fn recipes_update_over_mcp_takes_the_flag() {
    let (_g, fx) = fixture!(&[("cake.cook", CAKE)]);
    let app = app(&fx.svc);
    let schema = serde_json::to_value(schemars::schema_for!(simmer::mcp::UpdateParams)).unwrap();
    let doc = schema["properties"]["converted_to_weights"]["description"].as_str().unwrap_or_default();
    assert!(doc.contains("weights"), "documented in the tool schema: {schema}");
    let rev = fx.revision("cake").await;
    let (err, r) = mcp(&app, "recipes_update", json!({"id": "cake", "cook": CAKE_G, "expected_revision": rev, "converted_to_weights": true})).await;
    assert!(!err, "{r}");
    assert_eq!(subject(&fx), "Convert recipe amounts to weights: Cake");
}

/// Not in standard form: `>>` lines, a block comment with a step picture, a two-line note block,
/// `@pepper{}`, `0.5`, `3.14159`, CRLF line ends and a trailing Notes section.
const ODD: &str = "---\r\ntitle: Odd\r\ntags: [a, b]\r\n---\r\n\r\n>> servings: 2\r\n\r\nMix @flour{2%cups} [- image: pics/mix.jpg -] with @salt{0.5%tsp}, @sugar{3.14159%g}, @pepper{} and @milk{1%cup}.\r\n\r\n\r\n> A note block\r\n> on two lines.\r\n\r\n== Notes ==\r\n\r\n> keep cold\r\n";

#[tokio::test]
async fn converting_as_it_is_answers_the_file_with_only_the_converted_tokens_changed() {
    let (_g, fx) = fixture!(&[("odd.cook", ODD)]);
    let app = app(&fx.svc);
    let (st, v) = http(&app, "POST", "/api/recipes/odd/scale", &[], json!({"weights": "dry"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let expected = ODD.replace("@flour{2%cups}", "@flour{250%g}(2 cups)").replace("@milk{1%cup}", "@milk{235%ml}");
    assert_eq!(v["cook_as_written"], expected, "{v}");
    assert_ne!(v["cook"], expected, "cook is the standard form");

    // saved, the file is exactly that (a whole-file save writes LF line ends, as every save does)
    let rev = fx.revision("odd").await;
    let (st, u) = http(&app, "PUT", "/api/recipes/odd", &[], json!({"cook": expected, "expected_revision": rev, "converted_to_weights": true})).await;
    assert_eq!(st, StatusCode::OK, "{u}");
    assert_eq!(fx.remote_file("odd.cook").unwrap(), expected.replace("\r\n", "\n"));

    // with a target, or with weights off, there is none
    for body in [json!({"weights": "dry", "factor": 1}), json!({"weights": "dry", "factor": 2}), json!({"factor": 2}), json!({"weights": "off", "servings": 4})] {
        let (st, v) = http(&app, "POST", "/api/recipes/odd/scale", &[], body.clone()).await;
        assert_eq!(st, StatusCode::OK, "{body} {v}");
        assert!(v["cook_as_written"].is_null(), "{body} {v}");
    }

    // the MCP tool answers it too
    let (err, r) = mcp(&app, "recipes_scale", json!({"id": "odd", "weights": "all"})).await;
    assert!(!err, "{r}");
    assert!(r.to_string().contains("cook_as_written"), "{r}");
}
