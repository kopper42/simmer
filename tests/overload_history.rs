//! The history reads share a few slots (src/overload.rs `HISTORY_READS`): with every slot
//! taken a further read waits a little and is then answered 503 with `Retry-After`. In a test
//! binary of its own: the slots are process-wide.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use simmer::config::Config;
use simmer::overload::HISTORY_READS;
use simmer::routes;
use simmer::service::AppService;
use tower::ServiceExt;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, Option<String>, Value) {
    let mut req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    req.extensions_mut().insert(ConnectInfo("192.168.1.20:50000".parse::<SocketAddr>().unwrap()));
    let resp = tokio::time::timeout(Duration::from_secs(20), app.clone().oneshot(req)).await.expect("no answer").unwrap();
    let status = resp.status();
    let retry = resp.headers().get("retry-after").map(|v| v.to_str().unwrap().to_string());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, retry, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn with_both_history_slots_taken_a_third_read_waits_and_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(DEAD_DB).unwrap().into();
    let mut cfg = Config::for_tests(DEAD_DB);
    cfg.repo_dir = tmp.path().join("repo");
    let app = routes::app(AppService::from_parts(pool, cfg));
    HISTORY_READS.set_wait(Duration::from_millis(100));

    let held = HISTORY_READS.hold_all().await;
    for uri in ["/api/recipes/some-recipe/history", "/api/recipes/some-recipe/history/abcdef12", "/api/recipes/some-recipe/history/abcdef12?diff=true"] {
        let started = Instant::now();
        let (status, retry, body) = get(&app, uri).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
        assert_eq!(body["error"]["code"], "overloaded", "{uri}: {body}");
        assert_eq!(retry.as_deref(), Some("2"), "{uri}");
        assert!(started.elapsed() >= Duration::from_millis(100), "{uri}: it waited for a slot first");
    }
    drop(held);
    // with a slot free the read goes on (here to the database, which is not there)
    let (_, _, body) = get(&app, "/api/recipes/some-recipe/history").await;
    assert_ne!(body["error"]["code"], "overloaded", "{body}");
}
