//! `GET /api/mcp/oidc/recent`: the last sign-in tokens `/mcp` checked, for the settings page.
//! Tokens go through the real router to `/mcp`; the provider is the mock of
//! tests/common/oidc.rs. No database is needed (the pool is lazy and never connects).

mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use common::oidc::{MockProvider, ABSENT};
use common::session;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::features::McpMode;
use simmer::oidc::OidcSettings;
use simmer::routes;
use simmer::service::AppService;
use tower::ServiceExt;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";
const RESOURCE: &str = "https://simmer.example.org/mcp";
const HOST: &str = "simmer.example.org";
const RECENT: &str = "/api/mcp/oidc/recent";

fn service(oidc: OidcSettings) -> AppService {
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(DEAD_DB).unwrap().into();
    let mut cfg = Config::for_tests(DEAD_DB);
    cfg.mcp.mode = McpMode::ReadWrite;
    cfg.mcp_oidc = oidc;
    AppService::from_parts(pool, cfg)
}

/// The app with a session: `Some(true)` an administrator, `Some(false)` an ordinary user,
/// `None` nobody.
fn as_who(svc: &AppService, who: Option<bool>) -> (Router, Vec<(&'static str, String)>) {
    match who {
        None => (routes::app(svc.clone()), vec![]),
        Some(admin) => {
            let (svc, login) = session::offline(svc, if admin { "anna" } else { "ulla" }, admin);
            (routes::app(svc), login.headers())
        }
    }
}

async fn get(app: &Router, headers: &[(&'static str, String)]) -> (StatusCode, Value) {
    let mut b = Request::builder().method("GET").uri(RECENT).header("host", "localhost");
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// `tools/list` on `/mcp` with this bearer token; the status.
async fn mcp(app: &Router, token: &str) -> StatusCode {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("host", HOST)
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

#[tokio::test]
async fn only_an_administrator_sees_the_last_sign_ins() {
    let p = MockProvider::start().await;
    let svc = service(p.settings(RESOURCE));
    let (app, _) = as_who(&svc, None);
    let (st, v) = get(&app, &[]).await;
    assert_eq!((st, code(&v)), (StatusCode::UNAUTHORIZED, "unauthorized"), "{v}");
    let (app, h) = as_who(&svc, Some(false));
    let (st, v) = get(&app, &h).await;
    assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "forbidden"), "{v}");
    let (app, h) = as_who(&svc, Some(true));
    let (st, v) = get(&app, &h).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"enabled": true, "events": []}));
}

#[tokio::test]
async fn the_tokens_sent_to_mcp_show_up_newest_first() {
    let p = MockProvider::start().await;
    let settings = OidcSettings { groups_claim: Some("groups".into()), ..p.settings(RESOURCE) };
    let svc = service(settings);
    let (app, h) = as_who(&svc, Some(true));

    let writer = p.token(json!({"sub": "wanda", "azp": "test-client", "groups": ["simmer-writer"]}));
    // an Authentik ID token: header typ JWT, no scope claim
    let id_token = p.token_with(p.signing_key(), json!({"typ": "JWT"}), json!({"sub": "wanda", "scope": ABSENT, "groups": ["simmer-writer"]}));
    let no_grant = p.token(json!({"sub": "nina", "scope": "openid", "groups": ["simmer-writer"]}));
    let elsewhere = p.token(json!({"aud": "ha"}));
    assert_eq!(mcp(&app, &writer).await, StatusCode::OK);
    assert_eq!(mcp(&app, &id_token).await, StatusCode::UNAUTHORIZED);
    assert_eq!(mcp(&app, &no_grant).await, StatusCode::FORBIDDEN);
    assert_eq!(mcp(&app, &elsewhere).await, StatusCode::UNAUTHORIZED);
    assert_eq!(mcp(&app, &writer).await, StatusCode::OK, "again: not a second event");

    let (st, v) = get(&app, &h).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["enabled"], true);
    let events = v["events"].as_array().unwrap();
    assert_eq!(events.len(), 4, "{v}");
    for e in events {
        let keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys.len(), 9, "{e}");
        for k in ["at", "outcome", "reason", "principal", "name", "client", "scopes", "groups", "grant"] {
            assert!(keys.contains(&k), "{k} in {e}");
        }
        let at = e["at"].as_str().unwrap();
        assert!(at.ends_with('Z') && at.len() == 20 && chrono::DateTime::parse_from_rfc3339(at).is_ok(), "{at}");
    }
    let outcomes: Vec<&str> = events.iter().map(|e| e["outcome"].as_str().unwrap()).collect();
    assert_eq!(outcomes, ["refused", "no_grant", "refused", "accepted"]);

    let wrong = &events[0];
    assert_eq!(wrong["reason"], "wrong audience (the token is for: ha)");
    assert_eq!((&wrong["principal"], &wrong["scopes"], &wrong["groups"], &wrong["grant"]), (&Value::Null, &json!([]), &Value::Null, &Value::Null));

    assert_eq!(events[1]["reason"], "no grant: no matching scope");
    assert_eq!(events[1]["principal"], "oidc:nina");

    assert_eq!(events[2]["reason"], "not marked as an access token (no at+jwt type and no scope claim): an ID token?");
    assert_eq!(events[2]["groups"], json!(["simmer-writer"]));
    assert_eq!(events[2]["grant"], Value::Null);

    let ok = &events[3];
    assert_eq!(ok["reason"], Value::Null);
    assert_eq!((&ok["principal"], &ok["client"], &ok["grant"]), (&json!("oidc:wanda"), &json!("test-client"), &json!("read-write")));
    assert_eq!(ok["scopes"], json!(["simmer:read", "simmer:write"]));
    assert_eq!(ok["groups"], json!(["simmer-writer"]));

    let text = v.to_string();
    assert!(!text.contains(&writer) && !text.contains(&id_token), "never the token");
}

#[tokio::test]
async fn while_sign_in_is_off_enabled_is_false_and_nothing_is_recorded() {
    let p = MockProvider::start().await;
    let svc = service(OidcSettings { enabled: false, ..p.settings(RESOURCE) });
    let (app, h) = as_who(&svc, Some(true));
    assert_eq!(mcp(&app, &p.token(json!({}))).await, StatusCode::UNAUTHORIZED);
    let (st, v) = get(&app, &h).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"enabled": false, "events": []}));
}
