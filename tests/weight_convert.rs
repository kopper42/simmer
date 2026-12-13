//! Weight conversion through the real routes (`weights` and `lookup` of
//! `POST /api/recipes/{id}/scale`, src/density.rs): the table, the cache, the model lookup
//! against a mock model on 127.0.0.1, and the administrators' cache endpoints.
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

const CAKE: &str = "---\ntitle: Cake\nservings: 8\n---\n\nMix @flour{2%cups}(sifted), @sugar{1%cup}, @butter{4%oz}, @milk{1%cup} and @salt{1%tsp}.\nFold in @spelt flakes{1/2%cup}, @tiger nuts{1%cup}, @sprinkles{2%tbsp} and @eggs{2}.\n";

/// A model that answers every request with `content` and keeps the prompts it got.
struct Model {
    url: String,
    prompts: Arc<Mutex<Vec<String>>>,
}

async fn model(content: Value) -> Model {
    model_text(content.to_string()).await
}

async fn model_text(content: String) -> Model {
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let p = prompts.clone();
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let (p, content) = (p.clone(), content.clone());
            async move {
                let user = body["messages"].as_array().and_then(|m| m.last()).and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
                p.lock().unwrap().push(user);
                let reply = json!({"choices": [{"message": {"role": "assistant", "content": content}}]});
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
    let fx = Fx::with(&[("cake.cook", CAKE)], move |c| {
        c.llm_base_url = url;
        c.llm_base_url_fallback = String::new();
        c.llm_model = "text-test".into();
    })
    .await?;
    // the cache is user state: not emptied by the fixture
    let pool = &fx.svc.pool;
    simmer::db::testing::execute(pool, pool.pick("DELETE FROM user_state.density_cache", "DELETE FROM user_state_density_cache"), &[]).await;
    Some(fx)
}

async fn send(app: axum::Router, method: &str, uri: &str, body: Option<Value>, headers: &[(&'static str, String)]) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let resp = app.oneshot(b.body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty)).unwrap()).await.unwrap();
    let st = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Scale without the login gate: nobody is known, so the AI is refused.
async fn open(svc: &AppService, body: Value) -> (StatusCode, Value) {
    send(routes::api_router(svc.clone()), "POST", "/api/recipes/cake/scale", Some(body), &[]).await
}

/// Scale through the gate as a logged-in user (may use the AI).
async fn logged_in(svc: &AppService, body: Value) -> (StatusCode, Value) {
    let (svc, login) = session::offline(svc, session::USER, false);
    send(routes::app(svc), "POST", "/api/recipes/cake/scale", Some(body), &login.headers()).await
}

/// An administrator's request through the gate.
async fn admin(svc: &AppService, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (svc, login) = session::offline(svc, "boss", true);
    send(routes::app(svc), method, uri, body, &login.headers()).await
}

fn row<'a>(v: &'a Value, name: &str) -> &'a Value {
    v["ingredients"].as_array().unwrap().iter().find(|i| i["name"] == name).unwrap_or_else(|| panic!("no row {name}: {v}"))
}

fn shown(v: &Value, name: &str) -> String {
    let r = row(v, name);
    format!("{} {}", r["scaled_quantity"].as_str().unwrap_or("-"), r["scaled_unit"].as_str().unwrap_or("-"))
}

#[tokio::test]
async fn weights_from_the_table_need_no_login_and_combine_with_any_target() {
    let _g = DB_LOCK.lock().await;
    let m = model(json!({})).await;
    let Some(fx) = fixture(&m).await else { return };

    // no target: the recipe as it is (factor 1)
    let (st, v) = open(&fx.svc, json!({"weights": "dry"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["factor"], 1.0);
    assert_eq!(shown(&v, "flour"), "250 g");
    assert_eq!(row(&v, "flour")["weight"]["source"], "table");
    assert_eq!(row(&v, "flour")["weight"]["estimate"], true);
    assert_eq!(row(&v, "flour")["weight"]["from_quantity"], "2");
    assert_eq!(shown(&v, "butter"), "113 g");
    assert_eq!(row(&v, "butter")["weight"]["source"], "exact");
    assert_eq!(shown(&v, "milk"), "235 ml");
    assert_eq!(row(&v, "milk")["weight"]["reason"], "liquid_kept");
    assert_eq!(row(&v, "salt")["weight"]["reason"], "small_amount");
    assert_eq!(row(&v, "eggs")["weight"]["reason"], "count");
    assert_eq!(row(&v, "spelt flakes")["weight"]["reason"], "unknown_ingredient");
    assert!(v["cook"].as_str().unwrap().contains("@flour{250%g}(2 cups, sifted)"), "{}", v["cook"]);
    let w = &v["weights"];
    assert_eq!(w["mode"], "dry");
    assert_eq!(w["unknown"], json!(["spelt flakes", "tiger nuts", "sprinkles"]));
    assert_eq!(w["lookup_count"], 3);
    assert_eq!(w["looked_up"], 0);
    assert!(w["disclaimer"].as_str().unwrap().contains("estimates"));

    // after scaling, in both modes of a target
    let (st, v) = open(&fx.svc, json!({"servings": 16, "weights": "all"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(shown(&v, "flour"), "500 g");
    assert_eq!(shown(&v, "milk"), "490 g");
    assert_eq!(shown(&v, "salt"), "2 tsp");

    // off is the default and adds nothing
    let (_, v) = open(&fx.svc, json!({"factor": 2})).await;
    assert_eq!(v["weights"], Value::Null);
    assert_eq!(row(&v, "flour")["weight"], Value::Null);
    assert_eq!(shown(&v, "flour"), "4 cups");
    assert!(m.prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn lookup_needs_the_ai_and_weights() {
    let _g = DB_LOCK.lock().await;
    let m = model(json!({})).await;
    let Some(fx) = fixture(&m).await else { return };
    let (st, v) = logged_in(&fx.svc, json!({"lookup": true})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    // without the gate nobody is known: refused, and nothing reaches the model
    let (st, v) = open(&fx.svc, json!({"weights": "dry", "lookup": true})).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{v}");
    assert!(m.prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_lookup_asks_once_validates_and_fills_the_cache_for_everyone() {
    let _g = DB_LOCK.lock().await;
    let m = model(json!({"answers": {
        "n1": {"same_as": "rolled oats"},
        "n2": {"density": 0.55, "liquid": false},
        "n3": {"density": 5, "liquid": false},
        "n9": {"same_as": "butter"}
    }}))
    .await;
    let Some(fx) = fixture(&m).await else { return };

    let (st, v) = logged_in(&fx.svc, json!({"factor": 2, "weights": "dry", "lookup": true})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    {
        let prompts = m.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1, "one call for the recipe");
        assert!(prompts[0].contains(r#"{"n1":"spelt flakes","n2":"tiger nuts","n3":"sprinkles"}"#), "{}", prompts[0]);
        assert!(!prompts[0].contains("\"flour\""), "table names are not asked about");
    }
    // 1 cup of spelt flakes (x2) as rolled oats (90 g/cup)
    assert_eq!(shown(&v, "spelt flakes"), "90 g");
    assert_eq!(row(&v, "spelt flakes")["weight"]["source"], "cache");
    assert_eq!(row(&v, "spelt flakes")["weight"]["entry"], "rolled oats");
    // 2 cups x 0.55 g/ml = 260.2 -> 260
    assert_eq!(shown(&v, "tiger nuts"), "260 g");
    assert_eq!(row(&v, "tiger nuts")["weight"]["density"], 0.55);
    // out of band: dropped, left as written
    assert_eq!(shown(&v, "sprinkles"), "4 tbsp");
    assert_eq!(row(&v, "sprinkles")["weight"]["reason"], "unknown_ingredient");
    assert_eq!((v["weights"]["looked_up"].clone(), v["weights"]["model"].clone()), (json!(3), json!("text-test")));
    assert_eq!(v["weights"]["unknown"], json!(["sprinkles"]));

    // every reader gets the cache, without the AI
    let (st, v) = open(&fx.svc, json!({"weights": "dry"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(shown(&v, "spelt flakes"), "45 g");
    assert_eq!(row(&v, "spelt flakes")["weight"]["source"], "cache");
    assert_eq!(v["weights"]["lookup_count"], 1);

    // a second lookup asks only about what is still unknown
    let (st, _) = logged_in(&fx.svc, json!({"weights": "dry", "lookup": true})).await;
    assert_eq!(st, StatusCode::OK);
    let prompts = m.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].contains(r#"{"n1":"sprinkles"}"#), "{}", prompts[1]);
}

#[tokio::test]
async fn a_model_answer_that_is_not_json_converts_nothing_and_is_not_an_error() {
    let _g = DB_LOCK.lock().await;
    let m = model_text("I think spelt flakes weigh about 50 g".into()).await;
    let Some(fx) = fixture(&m).await else { return };
    let (st, v) = logged_in(&fx.svc, json!({"weights": "dry", "lookup": true})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(shown(&v, "spelt flakes"), "1/2 cup");
    assert_eq!(shown(&v, "flour"), "250 g");
    assert_eq!(v["weights"]["looked_up"], 3);
    let (_, list) = admin(&fx.svc, "GET", "/api/admin/densities", None).await;
    assert_eq!(list["entries"], json!([]));
}

#[tokio::test]
async fn administrators_list_set_and_delete_cache_entries() {
    let _g = DB_LOCK.lock().await;
    let m = model(json!({})).await;
    let Some(fx) = fixture(&m).await else { return };

    let (st, v) = admin(&fx.svc, "PUT", "/api/admin/densities/Spelt%20Flakes", Some(json!({"density": 0.4, "liquid": false}))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["created"], true);
    assert_eq!(v["entry"]["name"], "spelt flake");
    assert_eq!(v["entry"]["source"], "admin");
    let (st, v) = admin(&fx.svc, "PUT", "/api/admin/densities/tiger%20nuts", Some(json!({"same_as": "hazelnuts"}))).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, _) = admin(&fx.svc, "PUT", "/api/admin/densities/sprinkles", Some(json!({"not_weighed": true}))).await;
    assert_eq!(st, StatusCode::OK);

    // the same band and the same keys as the model's answers; the table always wins
    for (uri, body) in [
        ("/api/admin/densities/sprinkles", json!({"density": 2.0, "liquid": false})),
        ("/api/admin/densities/sprinkles", json!({"density": 0.5})),
        ("/api/admin/densities/sprinkles", json!({"same_as": "unicorn dust"})),
        ("/api/admin/densities/sprinkles", json!({"grams": 10})),
        ("/api/admin/densities/flour", json!({"density": 0.5, "liquid": false})),
    ] {
        let (st, v) = admin(&fx.svc, "PUT", uri, Some(body.clone())).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body} -> {v}");
    }

    let (st, list) = admin(&fx.svc, "GET", "/api/admin/densities", None).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    let names: Vec<&str> = list["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["spelt flake", "sprinkle", "tiger nut"]);
    assert!(list["table"].as_array().unwrap().iter().any(|e| e["key"] == "all-purpose flour" && e["g_per_cup"] == 125.0));

    let (_, v) = open(&fx.svc, json!({"weights": "dry"})).await;
    assert_eq!(shown(&v, "spelt flakes"), "47 g");
    assert_eq!(shown(&v, "tiger nuts"), "140 g"); // 142 g/cup -> 140
    assert_eq!(row(&v, "sprinkles")["weight"]["reason"], "not_weighed");
    assert_eq!(v["weights"]["lookup_count"], 0);

    let (st, _) = admin(&fx.svc, "DELETE", "/api/admin/densities/spelt%20flakes", None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = admin(&fx.svc, "DELETE", "/api/admin/densities/spelt%20flakes", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, v) = open(&fx.svc, json!({"weights": "dry"})).await;
    assert_eq!(row(&v, "spelt flakes")["weight"]["reason"], "unknown_ingredient");

    // not for ordinary users
    let (svc, login) = session::offline(&fx.svc, session::USER, false);
    let (st, _) = send(routes::app(svc), "GET", "/api/admin/densities", None, &login.headers()).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}
