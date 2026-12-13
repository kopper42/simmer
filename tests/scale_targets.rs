//! `POST /api/recipes/{id}/scale` through the real routes: the three targets (factor, servings,
//! an ingredient), the 400 for none or several, and AI mode against a mock model on 127.0.0.1.
//! Needs `TEST_DATABASE_URL` (skips quietly without it).

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::routes;
use simmer::service::AppService;
use tokio::net::TcpListener;
use tower::ServiceExt;

mod common;
use common::*;

const PASTA: &str = "---\ntitle: Garlic Pasta\nservings: 2\n---\n\nCook @spaghetti{200%g} in a #pot{} for ~{9%minutes}.\nAdd @garlic{4%cloves}, @olive oil{3%tbsp}, @salt{=1%tsp} and @black pepper{1%tsp}.\n";
const BREAD: &str = "---\ntitle: Bread\n---\n\nMix @flour{500%g}, @water{350%ml} and @yeast{7%g}.\n";
const PANCAKES: &str = "---\ntitle: Pancakes\nservings: 14-16 4-inch pancakes\n---\n\nWhisk @eggs{2}, @milk{300%ml} and @flour{200%g}.\n\nFry in a #pan{} for ~{2%minutes} a side.\n";

/// A model that answers every request with `content` and keeps the prompts it got.
struct Model {
    url: String,
    prompts: Arc<Mutex<Vec<String>>>,
}

async fn model(content: Value) -> Model {
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let p = prompts.clone();
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let (p, content) = (p.clone(), content.clone());
            async move {
                let user = body["messages"].as_array().and_then(|m| m.last()).and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
                p.lock().unwrap().push(user);
                let reply = json!({"choices": [{"message": {"role": "assistant", "content": content.to_string()}}]});
                ([("content-type", "application/json")], reply.to_string())
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { url: format!("http://{addr}/v1"), prompts }
}

async fn fixture(m: &Model) -> Option<Fx> {
    let url = m.url.clone();
    Fx::with(&[("garlic-pasta.cook", PASTA), ("bread.cook", BREAD), ("pancakes.cook", PANCAKES)], move |c| {
        c.llm_base_url = url;
        c.llm_base_url_fallback = String::new();
        c.llm_model = "text-test".into();
    })
    .await
}

/// A request to the REST routes without the login gate (linear scaling).
async fn open(svc: &AppService, id: &str, body: Value) -> (StatusCode, Value) {
    send(routes::api_router(svc.clone()), id, body, &[]).await
}

/// A request through the gate as a logged-in user (AI scaling).
async fn logged_in(svc: &AppService, id: &str, body: Value) -> (StatusCode, Value) {
    let (svc, login) = session::offline(svc, session::USER, false);
    send(routes::app(svc), id, body, &login.headers()).await
}

async fn send(app: axum::Router, id: &str, body: Value, headers: &[(&'static str, String)]) -> (StatusCode, Value) {
    let mut b = Request::builder().method("POST").uri(format!("/api/recipes/{id}/scale")).header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let resp = app.oneshot(b.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let st = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn scaled(v: &Value, name: &str) -> String {
    v["ingredients"].as_array().unwrap().iter().find(|i| i["name"] == name).map(|i| i["scaled_quantity"].as_str().unwrap_or("").to_string()).unwrap()
}

#[tokio::test]
async fn each_target_form_is_accepted_and_reported() {
    let _g = DB_LOCK.lock().await;
    let m = model(json!({})).await;
    let Some(fx) = fixture(&m).await else { return };

    let (st, v) = open(&fx.svc, "garlic-pasta", json!({"mode": "linear", "factor": 1.5})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["target"]["kind"], "factor");
    assert_eq!(v["factor"], 1.5);
    assert_eq!((v["anchor"].clone(), v["anchor_occurrence"].clone(), v["have"].clone()), (Value::Null, Value::Null, Value::Null));
    assert_eq!((v["servings"].as_f64(), v["scaled_servings"].as_f64()), (Some(2.0), Some(3.0)));
    assert_eq!(scaled(&v, "spaghetti"), "300");

    let (st, v) = open(&fx.svc, "garlic-pasta", json!({"servings": 6})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["target"]["kind"], "servings");
    assert_eq!((v["target"]["servings"].as_f64(), v["target"]["original_servings"].as_f64()), (Some(6.0), Some(2.0)));
    assert_eq!(v["factor"], 3.0);
    assert_eq!(v["scaled_servings"], 6.0);
    assert_eq!(scaled(&v, "garlic"), "12");
    assert_eq!(scaled(&v, "salt"), "=1");

    // the ingredient form is unchanged for existing clients
    let (st, v) = open(&fx.svc, "garlic-pasta", json!({"mode": "linear", "ingredient": "spaghetti", "quantity": "400", "unit": "g"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["target"]["kind"], "ingredient");
    assert_eq!((v["anchor"].as_str(), v["anchor_occurrence"].as_u64(), v["have"].as_str(), v["have_unit"].as_str()), (Some("spaghetti"), Some(0), Some("400"), Some("g")));
    assert_eq!(v["factor"], 2.0);
    for key in ["mode", "ingredients", "sections", "steps", "cook", "notes", "fallbacks", "fallback_occurrences", "disclaimer", "title", "anchor_quantity", "anchor_unit"] {
        assert!(v.get(key).is_some(), "{key} is still there: {v}");
    }
}

#[tokio::test]
async fn none_or_several_targets_and_bad_numbers_are_400() {
    let _g = DB_LOCK.lock().await;
    let m = model(json!({})).await;
    let Some(fx) = fixture(&m).await else { return };
    let cases = [
        (json!({"mode": "linear"}), "garlic-pasta", "say what to scale to"),
        (json!({"factor": 2, "servings": 4}), "garlic-pasta", "exactly one"),
        (json!({"factor": 2, "ingredient": "spaghetti", "quantity": "400"}), "garlic-pasta", "exactly one"),
        (json!({"servings": 4, "occurrence": 0}), "garlic-pasta", "exactly one"),
        (json!({"factor": 0}), "garlic-pasta", "positive"),
        (json!({"factor": 25}), "garlic-pasta", "between 0.05 and 20"),
        (json!({"factor": 0.01}), "garlic-pasta", "between 0.05 and 20"),
        (json!({"servings": 100}), "garlic-pasta", "between 0.05 and 20"),
        (json!({"servings": 4}), "bread", "no numeric servings"),
    ];
    for (body, id, want) in cases {
        let (st, v) = open(&fx.svc, id, body.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}: {v}");
        assert_eq!(v["error"]["code"], "bad_request", "{body}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(want), "{body}: {v}");
    }
}

#[tokio::test]
async fn ai_mode_takes_the_same_targets() {
    let _g = DB_LOCK.lock().await;
    // f = 3 (6 servings from 2): i0 spaghetti linear 3, i4 black pepper overridden to 2.5 (in band)
    let m = model(json!({"factors": {"i0": 3.0, "i1": 3.0, "i2": 3.0, "i4": 2.5}, "notes": {"i4": "pepper adds up"}})).await;
    let Some(fx) = fixture(&m).await else { return };
    let (st, v) = logged_in(&fx.svc, "garlic-pasta", json!({"mode": "ai", "servings": 6})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["mode"], "ai");
    assert_eq!(v["target"]["kind"], "servings");
    assert_eq!(v["factor"], 3.0);
    let pepper = v["ingredients"].as_array().unwrap().iter().find(|i| i["name"] == "black pepper").unwrap();
    assert_eq!((pepper["source"].as_str(), pepper["factor"].as_f64(), pepper["note"].as_str()), (Some("model"), Some(2.5), Some("pepper adds up")));
    let prompt = m.prompts.lock().unwrap().last().cloned().unwrap();
    assert!(prompt.contains("from 2 to 6 servings (linear factor f = 3.0000)"), "{prompt}");

    let (st, v) = logged_in(&fx.svc, "garlic-pasta", json!({"mode": "ai", "factor": 3})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["target"]["kind"], "factor");
    assert!(m.prompts.lock().unwrap().last().unwrap().contains("by a linear factor f = 3.0000"));

    let (st, v) = logged_in(&fx.svc, "garlic-pasta", json!({"mode": "ai", "factor": 3, "servings": 6})).await;
    assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request")), "{v}");
}

#[tokio::test]
async fn ai_mode_returns_validated_advice_and_applies_the_cooks_amounts() {
    let _g = DB_LOCK.lock().await;
    // i0 eggs, i1 milk, i2 flour; 2 steps. The cook has 3 eggs: f = 2 (28 servings from 14) drops to 1.5.
    let m = model(json!({
        "factors": {"i0": 1.5, "i1": 1.5, "i2": 1.5},
        "steps": {"1": "**Use** a bigger bowl.", "2": "Fry in two batches.", "7": "no such step", "x": "bad key"},
        "practical": {"i0": "3 large eggs", "i5": "no such occurrence", "i1": ["not text"]},
        "yield": "```\n21-24 4-inch pancakes\n```",
        "comment": "unknown keys are ignored"
    }))
    .await;
    let Some(fx) = fixture(&m).await else { return };
    let (st, v) = logged_in(&fx.svc, "pancakes", json!({"mode": "ai", "servings": 28, "constraints": "I have 3 eggs and one 9x13 pan"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["target"]["factor"].as_f64(), v["factor"].as_f64(), v["effective_factor"].as_f64()), (Some(2.0), Some(1.5), Some(1.5)));
    assert_eq!(v["constraints_applied"], json!([{"index": 0, "name": "eggs", "have": 3.0, "have_unit": null, "factor": 1.5, "limiting": true}]));
    assert_eq!(v["scaled_servings"], 21.0);
    assert_eq!(v["step_notes"], json!({"1": "Use a bigger bowl.", "2": "Fry in two batches."}));
    assert_eq!(v["practical"], json!({"0": "3 large eggs"}));
    assert_eq!(v["yield_text"], "21-24 4-inch pancakes");
    assert_eq!(scaled(&v, "milk"), "450");
    let prompt = m.prompts.lock().unwrap().last().cloned().unwrap();
    assert!(prompt.contains("Notes from the cook: \"I have 3 eggs and one 9x13 pan\""), "{prompt}");
    assert!(prompt.contains("reduced from 2.0000 to f = 1.5000"), "{prompt}");
    assert!(!v["cook"].as_str().unwrap().contains("bigger bowl"), "advice never goes into the recipe text");

    // linear mode has none of it, and refuses constraints
    let (st, v) = open(&fx.svc, "pancakes", json!({"servings": 28})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["step_notes"].clone(), v["practical"].clone(), v["yield_text"].clone(), v["constraints_applied"].clone()), (json!({}), json!({}), Value::Null, json!([])));
    assert_eq!(v["effective_factor"], 2.0);
    let (st, v) = open(&fx.svc, "pancakes", json!({"servings": 28, "constraints": "3 eggs"})).await;
    assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request")), "{v}");
    let (st, v) = logged_in(&fx.svc, "pancakes", json!({"mode": "ai", "factor": 2, "constraints": "x".repeat(501)})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("500 characters"), "{v}");
}
