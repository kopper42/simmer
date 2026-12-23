//! Wrong tokens at `/mcp` (security review S21): counted per client address, 429 with
//! `Retry-After` past the limit, and the right token always gets in. Through the real router
//! (`mcp_auth` in src/routes.rs); the clock is moved with `WrongTokens::pass_time`. No database
//! is needed (the pool is lazy and never connects).

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::features::McpMode;
use simmer::mcp_token::{WRONG_TOKEN_WINDOW_SECS, WRONG_TOKENS_PER_ADDRESS};
use simmer::oidc::OidcSettings;
use simmer::routes;
use simmer::service::AppService;
use tower::ServiceExt;

mod common;
use common::oidc::MockProvider;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";
const TOKEN: &str = "the-right-token-for-the-throttle-tests-0123";
const RESOURCE: &str = "https://simmer.example.org/mcp";

fn service(oidc: Option<OidcSettings>) -> AppService {
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(DEAD_DB).unwrap().into();
    let mut cfg = Config::for_tests(DEAD_DB);
    cfg.mcp_token = Some(TOKEN.into());
    cfg.mcp.mode = McpMode::ReadOnly;
    if let Some(o) = oidc {
        cfg.mcp_oidc = o;
    }
    AppService::from_parts(pool, cfg)
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Answer {
    fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
    fn retry_after(&self) -> Option<u64> {
        self.headers.get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok())
    }
}

/// `tools/list` on `/mcp` from `peer` (an IP address) with this `Authorization` header, or none.
async fn mcp(app: &Router, peer: &str, authorization: Option<&str>) -> Answer {
    let mut b = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("host", "simmer.example.org")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    if let Some(a) = authorization {
        b = b.header("authorization", a);
    }
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    let mut req = b.body(Body::from(body.to_string())).unwrap();
    let ip: std::net::IpAddr = peer.parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(SocketAddr::new(ip, 40000)));
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let text = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).to_string();
    let json_text = if text.trim_start().starts_with('{') {
        text.clone()
    } else {
        text.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim).find(|l| l.starts_with('{')).unwrap_or_default().to_string()
    };
    Answer { status, headers, body: serde_json::from_str(&json_text).unwrap_or(Value::Null) }
}

async fn bearer(app: &Router, peer: &str, token: &str) -> Answer {
    mcp(app, peer, Some(&format!("Bearer {token}"))).await
}

/// Send the limit's worth of wrong tokens from `peer`: each is a plain 401.
async fn use_up(app: &Router, peer: &str) {
    for i in 0..WRONG_TOKENS_PER_ADDRESS {
        let a = bearer(app, peer, &format!("wrong-{i}")).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED, "wrong token {} from {peer}: {}", i + 1, a.body);
    }
}

#[test]
fn the_numbers() {
    assert_eq!((WRONG_TOKENS_PER_ADDRESS, WRONG_TOKEN_WINDOW_SECS), (10, 60));
}

#[tokio::test]
async fn the_eleventh_wrong_token_gets_429_and_the_right_one_still_works() {
    let svc = service(None);
    let app = routes::app(svc.clone());
    assert_eq!(bearer(&app, "192.0.2.7", TOKEN).await.status, StatusCode::OK);
    use_up(&app, "192.0.2.7").await;

    let a = bearer(&app, "192.0.2.7", "wrong-again").await;
    assert_eq!(a.status, StatusCode::TOO_MANY_REQUESTS, "{}", a.body);
    assert_eq!(a.code(), "too_many_attempts");
    assert!(a.body["error"]["message"].as_str().unwrap().contains("too many wrong tokens"), "{}", a.body);
    let wait = a.retry_after().expect("Retry-After");
    assert!((1..=WRONG_TOKEN_WINDOW_SECS).contains(&wait), "{wait}");
    assert!(a.headers.get("www-authenticate").is_none(), "a 429 asks for no new credentials");

    // the right token from the same address is let in, and is not counted
    for _ in 0..3 {
        assert_eq!(bearer(&app, "192.0.2.7", TOKEN).await.status, StatusCode::OK);
    }
    // a malformed bearer value counts as a wrong token
    assert_eq!(bearer(&app, "192.0.2.7", "not a token at all").await.status, StatusCode::TOO_MANY_REQUESTS);
    // another address is not affected
    assert_eq!(bearer(&app, "198.51.100.9", "wrong").await.status, StatusCode::UNAUTHORIZED);

    // the window ends: wrong tokens are plain 401 again
    svc.mcp_tokens.wrong.pass_time(WRONG_TOKEN_WINDOW_SECS);
    assert_eq!(bearer(&app, "192.0.2.7", "wrong").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(bearer(&app, "192.0.2.7", TOKEN).await.status, StatusCode::OK);
}

#[tokio::test]
async fn no_authorization_header_is_a_plain_401_and_is_not_counted() {
    let app = routes::app(service(None));
    for _ in 0..(WRONG_TOKENS_PER_ADDRESS * 2) {
        let a = mcp(&app, "192.0.2.8", None).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED);
        assert!(a.headers.get("www-authenticate").is_some());
        // another scheme carries no bearer token either
        assert_eq!(mcp(&app, "192.0.2.8", Some("Basic dXNlcjpwYXNz")).await.status, StatusCode::UNAUTHORIZED);
    }
    // nothing was counted: the first wrong token is a plain 401
    use_up(&app, "192.0.2.8").await;
    // once over the limit, a request without a token is still the 401 with the challenge
    assert_eq!(bearer(&app, "192.0.2.8", "wrong").await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(mcp(&app, "192.0.2.8", None).await.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_ipv6_address_counts_as_its_64() {
    let app = routes::app(service(None));
    for i in 0..WRONG_TOKENS_PER_ADDRESS {
        let a = bearer(&app, &format!("2001:db8:1:2::{:x}", i + 1), "wrong").await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(bearer(&app, "2001:db8:1:2:ffff::1", "wrong").await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(bearer(&app, "2001:db8:1:3::1", "wrong").await.status, StatusCode::UNAUTHORIZED, "another /64");
    assert_eq!(bearer(&app, "2001:db8:1:2::99", TOKEN).await.status, StatusCode::OK);
}

#[tokio::test]
async fn the_count_survives_a_settings_change() {
    let svc = service(None);
    let live = simmer::service::live::Live::new(svc.clone());
    use_up(&routes::app(svc.clone()), "192.0.2.10").await;
    let mut cfg = (*svc.cfg).clone();
    cfg.mcp.mode = McpMode::ReadWrite;
    let after = live.apply(cfg);
    assert_eq!(bearer(&routes::app(after), "192.0.2.10", "wrong").await.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn an_invalid_sign_in_token_is_counted_and_a_valid_one_always_gets_in() {
    let p = MockProvider::start().await;
    let app = routes::app(service(Some(p.settings(RESOURCE))));
    let good = p.token(json!({ "scope": "simmer:read" }));
    assert_eq!(bearer(&app, "192.0.2.11", &good).await.status, StatusCode::OK);
    // a token signed with a key the provider does not publish is invalid
    let forged = p.token_with(common::oidc::TestKey::RsaB, json!({}), json!({ "scope": "simmer:read" }));
    for _ in 0..WRONG_TOKENS_PER_ADDRESS {
        let a = bearer(&app, "192.0.2.11", &forged).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{}", a.body);
        assert!(a.headers.get("www-authenticate").unwrap().to_str().unwrap().contains("invalid_token"));
    }
    assert_eq!(bearer(&app, "192.0.2.11", &forged).await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(bearer(&app, "192.0.2.11", "wrong-shared").await.status, StatusCode::TOO_MANY_REQUESTS);
    // the right ones still get in: the sign-in token and the shared token
    assert_eq!(bearer(&app, "192.0.2.11", &good).await.status, StatusCode::OK);
    assert_eq!(bearer(&app, "192.0.2.11", TOKEN).await.status, StatusCode::OK);
}
