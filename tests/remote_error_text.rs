//! What callers learn when the recipe repository's remote cannot be reached (security review
//! S8): that it is unreachable and since when, never git's own text, which names the remote's
//! host, ssh user and paths. `/ready` is open to everyone in every access preset, and
//! `/api/sync/status` to everyone who may read; git's text goes to the server log only.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

/// A request without any login.
async fn anonymous(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let resp = app.clone().oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Nothing of git's message in `v`: not its words, not the remote's address, not a path of the
/// test's directory.
fn no_git_text(fx: &Fx, what: &str, v: &Value) {
    let text = v.to_string();
    let tmp = fx.tmp.path().display().to_string();
    for leak in [tmp.as_str(), "remote.git", "file://", "fatal", "git fetch", "does not appear", "access rights"] {
        assert!(!text.contains(leak), "{what} repeats git's text ({leak:?}): {text}");
    }
}

#[tokio::test]
async fn an_unreachable_remote_is_reported_without_gits_text() {
    let (_guard, fx) = fixture!(&[("soup.cook", "---\ntitle: Soup\n---\n\nStir.\n")]);
    // the remote goes away
    let moved = fx.tmp.path().join("remote-away.git");
    std::fs::rename(&fx.bare, &moved).unwrap();
    let app = app(&fx.svc);

    // a sync surfaces the fetch error: 503 `unavailable`, a fixed text and an error id
    let (status, body) = http(&app, "POST", "/api/sync", &[], json!({})).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"]["code"], json!("unavailable"), "{body}");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(message.starts_with("cannot reach the recipe repository"), "{body}");
    assert!(body["error"]["error_id"].as_str().is_some_and(|id| !id.is_empty()), "{body}");
    no_git_text(&fx, "POST /api/sync", &body);
    // the service's own error carries the detail for the log
    let e = fx.svc.sync(Default::default()).await.unwrap_err();
    assert_eq!(e.code(), "unavailable");
    assert!(e.to_string().contains("git fetch"), "the detail stays in the error for the log: {e}");

    // `/ready`, open to everyone: unreachable, since when, and a fixed text
    let (status, ready) = anonymous(&simmer::routes::app(fx.svc.clone()), "/ready").await;
    assert_eq!(status, StatusCode::OK, "{ready}");
    assert_eq!(ready["status"], json!("degraded"), "{ready}");
    assert_eq!(ready["checks"]["remote"]["ok"], json!(false), "{ready}");
    assert_eq!(ready["checks"]["remote"]["error"], json!("cannot reach the recipe repository"), "{ready}");
    assert!(ready["checks"]["remote"]["unreachable_since"].is_string(), "{ready}");
    no_git_text(&fx, "/ready", &ready);

    // the sync status (the footer) and its MCP tool
    let (status, st) = http(&app, "GET", "/api/sync/status", &[], Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{st}");
    assert_eq!(st["remote_reachable"], json!(false), "{st}");
    assert_eq!(st["remote_error"], json!("cannot reach the recipe repository"), "{st}");
    assert!(st["remote_unreachable_since"].is_string(), "{st}");
    assert_eq!(st["last_sync_ok"], json!(false), "{st}");
    assert_eq!(st["last_sync_error"], json!("cannot reach the recipe repository"), "{st}");
    no_git_text(&fx, "/api/sync/status", &st);
    let (is_error, st) = mcp(&app, "repo_sync_status", json!({})).await;
    assert!(!is_error, "{st}");
    no_git_text(&fx, "repo_sync_status", &st);

    // an operation the cache does not know is looked up on the remote, which cannot be reached
    let (status, op) = http(&app, "GET", "/api/operations/s8-unknown-operation", &[], Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{op}");
    assert_eq!(op["status"], json!("unknown"), "{op}");
    assert!(op["message"].as_str().is_some_and(|m| m.contains("cannot be reached")), "{op}");
    no_git_text(&fx, "GET /api/operations/{id}", &op);

    // the remote comes back: reachable again, nothing left over
    std::fs::rename(&moved, &fx.bare).unwrap();
    fx.svc.sync(Default::default()).await.expect("sync once the remote is back");
    let (_, ready) = anonymous(&simmer::routes::app(fx.svc.clone()), "/ready").await;
    assert_eq!(ready["checks"]["remote"]["ok"], json!(true), "{ready}");
    assert_eq!(ready["checks"]["remote"]["error"], Value::Null, "{ready}");
}
