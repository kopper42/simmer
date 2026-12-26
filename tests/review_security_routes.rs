//! Security tests of the routes: authorization of every route, CORS, session
//! revocation under an outage, and the anonymous operation lookup.
//!
//! Tests marked `// VULN:` assert the CURRENT (vulnerable) behaviour so the suite stays green
//! (`// FIXED:` marks a problem that was fixed, asserting the corrected behaviour).
//! The other tests pin behaviour a security review checked and found sound.
//!
//! No Postgres is needed: the pool is lazy and points at a closed port, and LDAP and the
//! session epochs are in-memory fakes. Git fixtures are throwaway repositories in a temp dir.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use simmer::auth::{self, AuthState, MemEpochStore};
use simmer::config::{Config, SecurityConfig};
use simmer::ldap::AuthzPolicy;
use simmer::ldap::fake::FakeDirectory;
use simmer::routes;
use simmer::service::AppService;
use serde_json::{Value, json};
use tower::ServiceExt;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";

struct Env {
    app: Router,
    _tmp: Option<tempfile::TempDir>,
}

fn dead_pool() -> simmer::db::Pool {
    sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(DEAD_DB).unwrap().into()
}

fn env_cfg(cfg: Config) -> Env {
    let mut svc = AppService::from_parts(dead_pool(), cfg);
    let dir = Arc::new(FakeDirectory::new());
    for u in ["alice", "bob"] {
        dir.add_user(u, "pw");
    }
    let store = Arc::new(MemEpochStore::new(9001));
    // alice is an admin, bob an ordinary user
    let policy = AuthzPolicy { admin_users: vec!["alice".into()], ..Default::default() };
    svc.auth = Arc::new(AuthState::with_parts(policy, 900, dir, store.clone()));
    Env { app: routes::app(svc), _tmp: None }
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = Config::for_tests(DEAD_DB);
    // a clone that does not exist, so handlers that reach Git fail fast (the lock file lands in tmp)
    cfg.repo_dir = tmp.path().join("repo");
    cfg.security = SecurityConfig::default();
    let mut e = env_cfg(cfg);
    e._tmp = Some(tmp);
    e
}

struct Resp {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Value,
}

async fn send(app: &Router, method: &str, uri: &str, headers: &[(&str, String)], body: Option<Value>) -> Resp {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let mut req = b.body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty)).unwrap();
    req.extensions_mut().insert(ConnectInfo("192.168.1.20:50000".parse::<SocketAddr>().unwrap()));
    let resp = tokio::time::timeout(Duration::from_secs(60), app.clone().oneshot(req)).await.expect("request timed out").unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    Resp { status, headers, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

struct Sess {
    cookie: String,
    csrf: String,
}

impl Sess {
    fn headers(&self) -> Vec<(&'static str, String)> {
        vec![("cookie", self.cookie.clone()), (auth::CSRF_HEADER, self.csrf.clone())]
    }
}

async fn login(app: &Router, uid: &str) -> Sess {
    let r = send(app, "POST", "/api/login", &[], Some(json!({ "uid": uid, "password": "pw" }))).await;
    assert_eq!(r.status, StatusCode::OK, "login {uid}: {}", r.body);
    let set = r.headers.get("set-cookie").unwrap().to_str().unwrap();
    Sess { cookie: set.split(';').next().unwrap().to_string(), csrf: r.body["csrf"].as_str().unwrap().to_string() }
}

/// Every concrete URI of the route table, with placeholders filled in.
fn table_uris() -> Vec<(routes::Endpoint, String)> {
    routes::table()
        .into_iter()
        .map(|(e, _)| {
            let uri = e.path.replace("{list}", "default").replace("{item}", "00000000-0000-4000-8000-000000000000").replace("{list_recipe}", "00000000-0000-4000-8000-000000000001").replace("{id}", "some-recipe").replace("{name}", "some-name");
            (e, uri)
        })
        .collect()
}

/// With the default access settings (which must equal the behaviour before the levels
/// existed): does the route refuse someone who is not logged in?
fn needs_login(ep: &routes::Endpoint) -> bool {
    use simmer::access::{AccessConfig, Visitor};
    !ep.rule.decide(&AccessConfig::default(), Visitor::Anonymous).allowed()
}

const ADMIN_ONLY: [&str; 34] = [
    "/api/sessions/revoke",
    "/api/sessions/revoke-all",
    "/api/admin/assign-ids",
    "/api/admin/deleted",
    "/api/admin/deleted/preview",
    "/api/admin/deleted/restore",
    "/api/admin/densities",
    "/api/admin/densities/{name}",
    "/api/mcp/connection",
    "/api/mcp/token",
    "/api/mcp/token/replace",
    // local accounts
    "/api/accounts",
    "/api/accounts/{name}/role",
    "/api/accounts/{name}/password",
    "/api/accounts/{name}",
    "/api/backup/export/full",
    // a folder on the server's disk
    "/api/import/dir",
    "/api/settings",
    "/api/settings/test/database",
    "/api/settings/test/store",
    "/api/settings/test/ai",
    "/api/settings/test/ldap",
    "/api/settings/test/oidc",
    "/api/mcp/oidc/recent",
    "/api/settings/yt-dlp",
    "/api/settings/yt-dlp/check",
    "/api/settings/yt-dlp/update",
    "/api/settings/yt-dlp/restore",
    "/api/settings/logs",
    // the destination of shopping lists
    "/api/shopping/destination",
    "/api/shopping/destination/test",
    "/api/shopping/destination/lists",
    "/api/shopping/lists/{list}/destination",
    // a new address of the meal plan's calendar feed
    "/api/meal-plan/feed/replace",
];

// ----- 1. authorization matrix over the whole route table ----------------------------------

#[tokio::test]
async fn every_route_marked_auth_refuses_anonymous_callers_and_open_ones_admit_them() {
    let e = env();
    for (ep, uri) in table_uris() {
        if ep.path == "/api/webhooks/forgejo" || ep.path == "/api/login" {
            continue; // own credential (HMAC) / the login itself
        }
        let r = send(&e.app, ep.method, &uri, &[], Some(json!({}))).await;
        if needs_login(&ep) {
            assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{} {uri} must need credentials: {}", ep.method, r.body);
        } else {
            assert_ne!(r.status, StatusCode::UNAUTHORIZED, "{} {uri} is documented open: {}", ep.method, r.body);
            assert_ne!(r.status, StatusCode::FORBIDDEN, "{} {uri} is documented open: {}", ep.method, r.body);
        }
    }
    // the transport for every MCP tool: bearer only, never anonymous, never a cookie session
    let r = send(&e.app, "POST", "/mcp", &[], Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let s = login(&e.app, "alice").await;
    let r = send(&e.app, "POST", "/mcp", &s.headers(), Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "an admin cookie session is not an MCP credential");
}

#[tokio::test]
async fn ordinary_users_pass_the_gate_everywhere_except_the_admin_routes() {
    let e = env();
    let bob = login(&e.app, "bob").await;
    for (ep, uri) in table_uris() {
        if !needs_login(&ep) || ep.path == "/api/import/upload" {
            continue; // upload needs a multipart body to reach its handler
        }
        let r = send(&e.app, ep.method, &uri, &bob.headers(), Some(json!({ "uid": "alice" }))).await;
        if ADMIN_ONLY.contains(&ep.path) {
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{} {uri} is admin-only: {}", ep.method, r.body);
        } else {
            // 403 feature_off comes from the handler (shopping lists are off here), after the gate
            let switched_off = r.status == StatusCode::FORBIDDEN && r.body["error"]["code"] == "feature_off";
            assert!(
                r.status != StatusCode::UNAUTHORIZED && (r.status != StatusCode::FORBIDDEN || switched_off),
                "{} {uri} should admit an ordinary logged-in user: {} {}",
                ep.method,
                r.status,
                r.body
            );
        }
    }
}

// ----- CORS --------------------------------------------------------------------------------

#[tokio::test]
async fn cors_lets_any_web_origin_read_the_api_through_a_visitors_browser() {
    let e = env();
    // FIXED: no CORS headers by default, so a foreign page cannot read any answer
    // through a visitor's browser (the request itself still works for non-browser clients).
    let r = send(&e.app, "GET", "/api/version", &[("origin", "https://evil.example".into())], None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.headers.get("access-control-allow-origin").is_none(), "{:?}", r.headers);
    // and preflights are not answered with permission
    let pre = send(
        &e.app,
        "OPTIONS",
        "/api/recipes/preview",
        &[
            ("origin", "https://evil.example".into()),
            ("access-control-request-method", "POST".into()),
            ("access-control-request-headers", "content-type,x-csrf-token,authorization".into()),
        ],
        None,
    )
    .await;
    assert!(pre.headers.get("access-control-allow-origin").is_none());
    assert!(pre.headers.get("access-control-allow-headers").is_none());
    // sound part: credentials are never allowed cross-origin, so cookies stay unusable
    assert!(pre.headers.get("access-control-allow-credentials").is_none());
    assert!(r.headers.get("access-control-allow-credentials").is_none());
}

#[tokio::test]
async fn cors_allow_list_and_host_check() {
    let tmp = tempfile::tempdir().unwrap();
    let mut cfg = Config::for_tests(DEAD_DB);
    cfg.repo_dir = tmp.path().join("repo");
    cfg.security = SecurityConfig {
        public_origin: Some("https://recipes.example".into()),
        cors_allowed_origins: vec!["https://tools.example".into()],
        allowed_hosts: vec!["recipes".into()],
        ..SecurityConfig::default()
    };
    let e = env_cfg(cfg);
    // a configured origin may read, without credentials; others get nothing
    let r = send(&e.app, "GET", "/api/version", &[("origin", "https://tools.example".into()), ("host", "recipes.example".into())], None).await;
    assert_eq!(r.headers.get("access-control-allow-origin").unwrap(), "https://tools.example");
    assert!(r.headers.get("access-control-allow-credentials").is_none());
    let r = send(&e.app, "GET", "/api/version", &[("origin", "https://evil.example".into()), ("host", "recipes.example".into())], None).await;
    assert!(r.headers.get("access-control-allow-origin").is_none());
    // DNS rebinding: a foreign Host is refused; the public host and an alias are served
    for (host, want) in [
        ("evil.example", StatusCode::FORBIDDEN),
        ("evil.example:8080", StatusCode::FORBIDDEN),
        ("recipes.example", StatusCode::OK),
        ("recipes.example:443", StatusCode::OK),
        ("recipes:8080", StatusCode::OK),
    ] {
        assert_eq!(send(&e.app, "GET", "/api/version", &[("host", host.into())], None).await.status, want, "{host}");
    }
    // ... also for the bearer API and MCP (not browsers, but a rebinding page could try them)
    let r = send(&e.app, "POST", "/mcp", &[("host", "evil.example".into()), ("authorization", "Bearer test-token".into())], Some(json!({}))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    // a client that sends no Host (no browser does) and the right one with the token are fine
    assert_eq!(send(&e.app, "GET", "/api/version", &[], None).await.status, StatusCode::OK);
    let r = send(&e.app, "POST", "/mcp", &[("host", "recipes.example".into()), ("authorization", "Bearer test-token".into())], Some(json!({}))).await;
    assert_ne!(r.status, StatusCode::FORBIDDEN, "{}", r.body);
    // health and readiness from loopback pass whatever the Host (proxy and script checks)
    let probe = |uri: &'static str, peer: &'static str| {
        let app = e.app.clone();
        async move {
            let mut req = Request::builder().method("GET").uri(uri).header("host", "127.0.0.1:8080").body(Body::empty()).unwrap();
            req.extensions_mut().insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
            app.oneshot(req).await.unwrap().status()
        }
    };
    assert_eq!(probe("/health", "127.0.0.1:5000").await, StatusCode::OK);
    assert_ne!(probe("/ready", "127.0.0.1:5000").await, StatusCode::FORBIDDEN);
    assert_eq!(probe("/health", "192.168.1.20:5000").await, StatusCode::FORBIDDEN, "not from another address");
    assert_eq!(probe("/api/version", "127.0.0.1:5000").await, StatusCode::FORBIDDEN, "only the probes");
}

// ----- logout during an epoch-store outage -------------------------------------------------

