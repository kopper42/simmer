//! The MCP access token (src/mcp_token.rs): generated and replaced from the "Connect an AI
//! assistant" dialog without a restart, or fixed by the settings. No database is needed (the
//! pool is lazy and nothing here asks it).

use std::path::Path;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::{Extension, Router};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::auth::Actor;
use simmer::config::Config;
use simmer::features::McpMode;
use simmer::mcp_token::token_path;
use simmer::routes::{self, CurrentUser};
use simmer::service::AppService;
use tower::ServiceExt;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";

/// A service whose data directory is `dir`. `token`: the configured token (`mcp.token_file` /
/// `SIMMER_MCP_TOKEN`), or none.
fn service(dir: &Path, token: Option<&str>, mode: McpMode) -> AppService {
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(DEAD_DB).unwrap().into();
    let mut cfg = Config::for_tests(DEAD_DB);
    cfg.data_dir = dir.to_path_buf();
    cfg.mcp_token = token.map(str::to_string);
    cfg.mcp.mode = mode;
    AppService::from_parts(pool, cfg)
}

/// The web API as seen by a logged-in visitor (the login itself is tests/auth_transport.rs).
fn api_as(svc: &AppService, admin: bool) -> Router {
    routes::api_router(svc.clone()).layer(Extension(Actor::User("someone".into()))).layer(Extension(CurrentUser { uid: "someone".into(), admin }))
}

async fn send(app: &Router, method: &str, uri: &str) -> (StatusCode, Value) {
    let req = Request::builder().method(method).uri(uri).header("host", "localhost").header("content-type", "application/json").body(Body::from(if method == "GET" { "" } else { "{}" })).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// `tools/list` on `/mcp` with this bearer token: the HTTP status.
async fn mcp_status(app: &Router, token: &str) -> StatusCode {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    app.clone().oneshot(req).await.unwrap().status()
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

#[cfg(unix)]
fn mode_of(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn an_administrator_generates_the_token_and_it_works_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), None, McpMode::ReadWrite);
    let (app, admin) = (routes::app(svc.clone()), api_as(&svc, true));
    let file = token_path(dir.path());
    assert_eq!(file, dir.path().join("secrets").join("mcp-token"));

    // nothing yet: nobody gets in, and the dialog is told there is no token
    assert_eq!(mcp_status(&app, "anything").await, StatusCode::UNAUTHORIZED);
    let (st, v) = send(&admin, "GET", "/api/mcp/connection").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"url": "http://localhost/mcp", "token": null, "mode": "read-write", "token_fixed": false, "token_admin": true, "oidc": {"enabled": false, "issuer": null, "shared_token": true}}));
    assert!(!file.exists());

    let (st, v) = send(&admin, "POST", "/api/mcp/token").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let token = v["token"].as_str().expect("the answer carries the new token").to_string();
    assert_eq!((v["mode"].as_str(), v["token_fixed"].as_bool(), v["url"].as_str()), (Some("read-write"), Some(false), Some("http://localhost/mcp")));
    // 32 random bytes as URL-safe text
    assert_eq!(token.len(), 43, "{token}");
    assert!(token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "{token}");

    // it works with the next request, without a restart
    assert_eq!(mcp_status(&app, &token).await, StatusCode::OK);
    assert_eq!(mcp_status(&app, "anything").await, StatusCode::UNAUTHORIZED);
    assert_eq!(send(&admin, "GET", "/api/mcp/connection").await.1["token"], json!(token));

    // the file: the token and a line end, readable by the server's user only
    assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{token}\n"));
    #[cfg(unix)]
    {
        assert_eq!(mode_of(&file), 0o600);
        assert_eq!(mode_of(file.parent().unwrap()), 0o700);
    }
    assert_eq!(std::fs::read_dir(file.parent().unwrap()).unwrap().count(), 1, "no temporary file is left behind");

    // "generate" never replaces: a second press (or a second administrator) keeps the token
    let (st, v) = send(&admin, "POST", "/api/mcp/token").await;
    assert_eq!((st, code(&v)), (StatusCode::CONFLICT, "conflict"), "{v}");
    assert!(!v.to_string().contains(&token), "{v}");
    assert_eq!(mcp_status(&app, &token).await, StatusCode::OK);

    // after a restart the generated token is read from the file
    let again = routes::app(service(dir.path(), None, McpMode::ReadWrite));
    assert_eq!(mcp_status(&again, &token).await, StatusCode::OK);
}

#[tokio::test]
async fn a_replaced_token_stops_working_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), None, McpMode::ReadWrite);
    let (app, admin) = (routes::app(svc.clone()), api_as(&svc, true));
    let old = send(&admin, "POST", "/api/mcp/token").await.1["token"].as_str().unwrap().to_string();
    assert_eq!(mcp_status(&app, &old).await, StatusCode::OK);

    let (st, v) = send(&admin, "POST", "/api/mcp/token/replace").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let new = v["token"].as_str().unwrap().to_string();
    assert_ne!(old, new);
    assert_eq!(mcp_status(&app, &old).await, StatusCode::UNAUTHORIZED, "the old token is refused by the same running server");
    assert_eq!(mcp_status(&app, &new).await, StatusCode::OK);
    let file = token_path(dir.path());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{new}\n"));
    #[cfg(unix)]
    assert_eq!(mode_of(&file), 0o600, "the replacement is written with the same mode");

    // replacing also works when no token exists yet
    let empty = tempfile::tempdir().unwrap();
    let svc = service(empty.path(), None, McpMode::ReadOnly);
    let (st, v) = send(&api_as(&svc, true), "POST", "/api/mcp/token/replace").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(mcp_status(&routes::app(svc), v["token"].as_str().unwrap()).await, StatusCode::OK);
}

#[tokio::test]
async fn a_configured_token_is_fixed() {
    let dir = tempfile::tempdir().unwrap();
    // a generated token from earlier does not count once the settings name one
    std::fs::create_dir_all(dir.path().join("secrets")).unwrap();
    std::fs::write(token_path(dir.path()), "left-over-token\n").unwrap();
    let svc = service(dir.path(), Some("configured-token"), McpMode::ReadWrite);
    let (app, admin) = (routes::app(svc.clone()), api_as(&svc, true));

    let (st, v) = send(&admin, "GET", "/api/mcp/connection").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!((v["token"].as_str(), v["token_fixed"].as_bool()), (Some("configured-token"), Some(true)), "{v}");
    for uri in ["/api/mcp/token", "/api/mcp/token/replace"] {
        let (st, v) = send(&admin, "POST", uri).await;
        assert_eq!((st, code(&v)), (StatusCode::CONFLICT, "conflict"), "{uri}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains("mcp.token_file"), "{v}");
    }
    assert_eq!(mcp_status(&app, "configured-token").await, StatusCode::OK);
    assert_eq!(mcp_status(&app, "left-over-token").await, StatusCode::UNAUTHORIZED);
    assert_eq!(std::fs::read_to_string(token_path(dir.path())).unwrap(), "left-over-token\n", "the server does not write the file when the token is configured");
}

#[tokio::test]
async fn only_an_administrator_may_generate_or_see_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), None, McpMode::ReadWrite);
    // with `access.admin = user` an ordinary user reaches the routes; the handlers still refuse
    let user = api_as(&svc, false);
    for uri in ["/api/mcp/token", "/api/mcp/token/replace"] {
        let (st, v) = send(&user, "POST", uri).await;
        assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "forbidden"), "{uri}: {v}");
        // nobody at all (no session): the handler, and then the gate of the complete app
        let (st, _) = send(&routes::api_router(svc.clone()), "POST", uri).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{uri}");
        let (st, v) = send(&routes::app(svc.clone()), "POST", uri).await;
        assert_eq!((st, code(&v)), (StatusCode::UNAUTHORIZED, "unauthorized"), "{uri}: {v}");
    }
    assert!(!token_path(dir.path()).exists(), "a refused request writes nothing");

    let token = send(&api_as(&svc, true), "POST", "/api/mcp/token").await.1["token"].as_str().unwrap().to_string();
    let (st, v) = send(&user, "GET", "/api/mcp/connection").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v, json!({"url": "http://localhost/mcp", "token": null, "mode": "read-write", "token_fixed": false, "token_admin": false, "oidc": {"enabled": false, "issuer": null, "shared_token": true}}));
    assert!(!v.to_string().contains(&token));
}

#[tokio::test]
async fn generating_a_token_does_not_switch_mcp_on() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), None, McpMode::Off);
    let (st, v) = send(&api_as(&svc, true), "POST", "/api/mcp/token").await;
    assert_eq!((st, v["mode"].as_str()), (StatusCode::OK, Some("off")), "{v}");
    // the token is accepted by the gate, and the mode still answers "switched off"
    let app = routes::app(svc);
    assert_eq!(mcp_status(&app, v["token"].as_str().unwrap()).await, StatusCode::FORBIDDEN);
    assert_eq!(mcp_status(&app, "wrong").await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_page_is_told_the_mode_and_whether_a_token_exists() {
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), None, McpMode::ReadOnly);
    let app = routes::app(svc.clone());
    let (st, v) = send(&app, "GET", "/api/me").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["mcp"], json!({"mode": "read-only", "token": false, "connect": false, "oidc": false}), "{v}");
    let token = send(&api_as(&svc, true), "POST", "/api/mcp/token").await.1["token"].as_str().unwrap().to_string();
    let (_, v) = send(&app, "GET", "/api/me").await;
    assert_eq!(v["mcp"], json!({"mode": "read-only", "token": true, "connect": false, "oidc": false}));
    assert!(!v.to_string().contains(&token), "the token itself is never in /api/me");
}
