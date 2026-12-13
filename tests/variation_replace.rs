//! Replacing a recipe with an AI variation of it (docs/MCP.md, "Replacing a recipe with a
//! variation"): `variation_instruction` on `PUT /api/recipes/{id}` and `recipes_update` only
//! changes the commit subject, which the recipe history shows; it is part of the idempotency
//! request; empty or absent is an ordinary update.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset).

use axum::http::StatusCode;
use serde_json::{json, Value};

mod common;
use common::*;

const PASTA_V1: &str = "---\ntitle: Pasta\n---\n\nBoil @pasta{200%g} in @water{2%l}.\n";
const PASTA_V2: &str = "---\ntitle: Pasta\n---\n\nBoil @pasta{200%g} in @water{2%l} with @salt{1%tsp}.\n";
const PASTA_V3: &str = "---\ntitle: Pasta\n---\n\nBoil @pasta{250%g} in @water{2%l}.\n";

impl Fx {
    async fn revision(&self, id: &str) -> String {
        self.svc.get_recipe(id).await.unwrap().summary.blob_sha
    }
}

fn subject(fx: &Fx) -> String {
    fx.last_message().lines().next().unwrap_or_default().to_string()
}

async fn newest_history_subject(app: &axum::Router) -> Value {
    let (st, h) = http(app, "GET", "/api/recipes/pasta/history", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{h}");
    h["versions"][0].clone()
}

#[tokio::test]
async fn variation_instruction_names_the_commit_and_the_history_shows_it() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1)]);
    let app = app(&fx.svc);
    let rev = fx.revision("pasta").await;
    let (st, v) = http(&app, "PUT", "/api/recipes/pasta", &[], json!({"cook": PASTA_V2, "expected_revision": rev, "variation_instruction": "  add salt\n"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["changed"], true, "{v}");
    assert_eq!(subject(&fx), "Replace recipe with a variation: Pasta (add salt)");
    // the same trailers and op type as any update
    let trailers = fx.last_trailers();
    assert!(trailers.contains("Recipe-Server-Op-Type: update"), "{trailers}");
    assert!(trailers.contains("Created-by: tester"), "{trailers}");
    assert_eq!(fx.remote_file("pasta.cook").unwrap(), PASTA_V2);

    let e = newest_history_subject(&app).await;
    assert_eq!(e["subject"], "Replace recipe with a variation: Pasta (add salt)");
    assert_eq!(e["op_type"], "update");
    assert_eq!(e["created_by"], "tester");
}

#[tokio::test]
async fn a_long_instruction_is_cut_not_refused() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1)]);
    let app = app(&fx.svc);
    let rev = fx.revision("pasta").await;
    let long = format!("make it\nspicy {}", "and smoky ".repeat(100));
    let (st, v) = http(&app, "PUT", "/api/recipes/pasta", &[], json!({"cook": PASTA_V2, "expected_revision": rev, "variation_instruction": long})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let s = subject(&fx);
    assert!(s.starts_with("Replace recipe with a variation: Pasta (make it spicy and smoky"), "{s}");
    assert!(s.ends_with('…'), "{s}");
    assert_eq!(s.chars().count(), 151, "150 characters and the ellipsis: {s}");
    assert_eq!(newest_history_subject(&app).await["subject"], s.as_str());
}

#[tokio::test]
async fn empty_blank_or_absent_instruction_is_an_ordinary_update() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1)]);
    let app = app(&fx.svc);
    for (i, (text, extra)) in [(PASTA_V2, json!("")), (PASTA_V3, json!(" \t\n ")), (PASTA_V1, Value::Null)].into_iter().enumerate() {
        let rev = fx.revision("pasta").await;
        let mut body = json!({"cook": text, "expected_revision": rev});
        if !extra.is_null() {
            body["variation_instruction"] = extra;
        }
        let (st, v) = http(&app, "PUT", "/api/recipes/pasta", &[], body).await;
        assert_eq!(st, StatusCode::OK, "case {i}: {v}");
        assert_eq!(subject(&fx), "Update recipe: Pasta", "case {i}");
        assert_eq!(newest_history_subject(&app).await["subject"], "Update recipe: Pasta", "case {i}");
    }
    // `null` is the same as absent
    let rev = fx.revision("pasta").await;
    let (st, v) = http(&app, "PUT", "/api/recipes/pasta", &[], json!({"cook": PASTA_V2, "expected_revision": rev, "variation_instruction": null})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(subject(&fx), "Update recipe: Pasta");
}

#[tokio::test]
async fn identical_text_with_an_instruction_is_unchanged_and_the_revision_is_checked() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1)]);
    let app = app(&fx.svc);
    let rev = fx.revision("pasta").await;
    let commits = fx.commit_count();
    let (st, v) = http(&app, "PUT", "/api/recipes/pasta", &[], json!({"cook": PASTA_V1, "expected_revision": rev, "variation_instruction": "nothing"})).await;
    assert_eq!((st, v["changed"].as_bool()), (StatusCode::OK, Some(false)), "{v}");
    assert_eq!(fx.commit_count(), commits, "no commit for identical text");

    let (st, v) = http(&app, "PUT", "/api/recipes/pasta", &[], json!({"cook": PASTA_V2, "expected_revision": "0".repeat(40), "variation_instruction": "add salt"})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(fx.commit_count(), commits);
}

#[tokio::test]
async fn the_instruction_is_part_of_the_idempotent_request() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1)]);
    let app = app(&fx.svc);
    let rev = fx.revision("pasta").await;
    let body = json!({"cook": PASTA_V2, "expected_revision": rev, "variation_instruction": "add salt"});
    let key = [("Idempotency-Key", "var-once-1")];
    let (st, first) = http(&app, "PUT", "/api/recipes/pasta", &key, body.clone()).await;
    assert_eq!(st, StatusCode::OK, "{first}");
    let commits = fx.commit_count();

    // same key, same body: the first result again, no second commit
    let (st, again) = http(&app, "PUT", "/api/recipes/pasta", &key, body.clone()).await;
    assert_eq!(st, StatusCode::OK, "{again}");
    assert_eq!(again["operation_id"], first["operation_id"]);
    assert_eq!(again["revision"], first["revision"]);
    assert_eq!(fx.commit_count(), commits);

    // the same instruction with other surrounding blanks is the same request
    let mut padded = body.clone();
    padded["variation_instruction"] = json!("  add salt ");
    let (st, again) = http(&app, "PUT", "/api/recipes/pasta", &key, padded).await;
    assert_eq!((st, &again["operation_id"]), (StatusCode::OK, &first["operation_id"]), "{again}");

    // same key, another instruction, or none: refused like any reused key
    let mut other = body.clone();
    other["variation_instruction"] = json!("add pepper");
    let (st, e) = http(&app, "PUT", "/api/recipes/pasta", &key, other).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["error"]["code"], "idempotency_key_reused", "{e}");
    let mut none = body.clone();
    none.as_object_mut().unwrap().remove("variation_instruction");
    let (st, e) = http(&app, "PUT", "/api/recipes/pasta", &key, none).await;
    assert_eq!((st, e["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("idempotency_key_reused")), "{e}");
    assert_eq!(fx.commit_count(), commits);
}

#[tokio::test]
async fn an_update_without_the_field_hashes_as_before() {
    // The request hash of an ordinary update must not change, so a key from before this field
    // existed still replays. The service call without an instruction and the one with an empty
    // instruction are the same request.
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1)]);
    let rev = fx.revision("pasta").await;
    let first = fx.svc.update_recipe_opts("pasta", cook(PASTA_V2), key_rev("plain-1", &rev)).await.unwrap();
    let again = fx.svc.update_recipe_as("pasta", cook(PASTA_V2), Some("   "), key_rev("plain-1", &rev)).await.unwrap();
    assert_eq!(again.operation_id, first.operation_id);
    let hash = fx.last_trailers().lines().find_map(|l| l.strip_prefix("Recipe-Server-Request-Hash: ").map(str::to_string)).unwrap();
    let payload = serde_json::to_value(simmer::models::RecipeInput { partial: true, ..cook(PASTA_V2) }).unwrap();
    let expected = simmer::service::request_hash("update", "pasta", &json!({ "input": payload }), Some(&rev));
    assert_eq!(hash, expected);
}

#[tokio::test]
async fn recipes_update_over_mcp_takes_the_instruction() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1)]);
    let app = app(&fx.svc);
    let schema = serde_json::to_value(schemars::schema_for!(simmer::mcp::UpdateParams)).unwrap();
    let doc = schema["properties"]["variation_instruction"]["description"].as_str().unwrap_or_default();
    assert!(doc.contains("variation"), "documented in the tool schema: {schema}");

    let rev = fx.revision("pasta").await;
    let (err, r) = mcp(&app, "recipes_update", json!({"id": "pasta", "cook": PASTA_V2, "expected_revision": rev, "variation_instruction": "add salt"})).await;
    assert!(!err, "{r}");
    assert_eq!(subject(&fx), "Replace recipe with a variation: Pasta (add salt)");
    let rev = fx.revision("pasta").await;
    let (err, r) = mcp(&app, "recipes_update", json!({"id": "pasta", "cook": PASTA_V3, "expected_revision": rev})).await;
    assert!(!err, "{r}");
    assert_eq!(subject(&fx), "Update recipe: Pasta");
}
