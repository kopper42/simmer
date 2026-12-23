//! Sign-in tokens (OIDC) on `/mcp`, through the real router: the gate (`mcp_auth` in
//! src/routes.rs), the two metadata routes, and the MCP handler running each request as the
//! token's person with the token's rights (src/mcp.rs). The provider is the mock of
//! tests/common/oidc.rs. Most tests need no database (the pool is lazy and never connects); the
//! ones that write use `TEST_DATABASE_URL` and skip without it.

use std::collections::BTreeSet;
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
use simmer::mcp::RecipeMcp;
use simmer::oidc::OidcSettings;
use simmer::routes;
use simmer::service::live::Live;
use simmer::service::AppService;
use tower::ServiceExt;

mod common;
use common::oidc::MockProvider;
use common::{Fx, DB_LOCK};

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";
const RESOURCE: &str = "https://simmer.example.org/mcp";
const HOST: &str = "simmer.example.org";
const METADATA: &str = "/.well-known/oauth-protected-resource/mcp";
const METADATA_ROOT: &str = "/.well-known/oauth-protected-resource";
const META_URL: &str = "https://simmer.example.org/.well-known/oauth-protected-resource/mcp";
const SHARED: &str = "test-token";

// ----- helpers ---------------------------------------------------------------------------------

/// A service on a database that is never reached, with these sign-in settings and mode.
fn service(oidc: OidcSettings, mode: McpMode, tweak: impl FnOnce(&mut Config)) -> AppService {
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(DEAD_DB).unwrap().into();
    let mut cfg = Config::for_tests(DEAD_DB);
    cfg.mcp.mode = mode;
    cfg.mcp_oidc = oidc;
    tweak(&mut cfg);
    AppService::from_parts(pool, cfg)
}

fn app(oidc: OidcSettings, mode: McpMode) -> Router {
    routes::app(service(oidc, mode, |_| {}))
}

/// One answer: status, headers and the JSON body (the JSON-RPC message for `/mcp`).
struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Value,
}

impl Answer {
    fn challenge(&self) -> Option<&str> {
        self.headers.get("www-authenticate").map(|v| v.to_str().unwrap())
    }
    fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
    /// The names a `tools/list` answer lists.
    fn names(&self) -> BTreeSet<String> {
        self.body["result"]["tools"].as_array().unwrap_or_else(|| panic!("no tools in {} {}", self.status, self.body)).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    }
    /// The structured content of a `tools/call` answer, and whether it is an error.
    fn tool(&self) -> (bool, &Value) {
        let r = self.body.get("result").unwrap_or_else(|| panic!("no result: {} {}", self.status, self.body));
        (r["isError"].as_bool().unwrap_or(false), &r["structuredContent"])
    }
}

async fn send(app: &Router, req: Request<Body>) -> Answer {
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

/// One JSON-RPC request to `/mcp`. `token`: the bearer value, or none. `headers` are added (a
/// `host` given there replaces [`HOST`]). `peer`: the socket peer, for the proxy rules.
async fn rpc_full(app: &Router, token: Option<&str>, headers: &[(&str, &str)], peer: Option<&str>, method: &str, params: Value) -> Answer {
    let mut b = Request::builder().method("POST").uri("/mcp").header("content-type", "application/json").header("accept", "application/json, text/event-stream");
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        b = b.header("host", HOST);
    }
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let mut req = b.body(Body::from(body.to_string())).unwrap();
    if let Some(p) = peer {
        req.extensions_mut().insert(ConnectInfo(p.parse::<SocketAddr>().unwrap()));
    }
    send(app, req).await
}

async fn rpc(app: &Router, token: Option<&str>, method: &str, params: Value) -> Answer {
    rpc_full(app, token, &[], None, method, params).await
}

async fn list(app: &Router, token: &str) -> Answer {
    rpc(app, Some(token), "tools/list", json!({})).await
}

async fn call(app: &Router, token: &str, tool: &str, args: Value) -> Answer {
    rpc(app, Some(token), "tools/call", json!({ "name": tool, "arguments": args })).await
}

/// `GET path` without any credentials.
async fn get(app: &Router, path: &str, host: &str) -> Answer {
    send(app, Request::builder().uri(path).header("host", host).body(Body::empty()).unwrap()).await
}

/// The tools of a mode, without the shopping and meal plan tools (switched off in [`service`]).
fn tools_of(mode: McpMode) -> BTreeSet<String> {
    let switched: BTreeSet<&String> = RecipeMcp::shopping_tool_names().iter().chain(RecipeMcp::meal_plan_tool_names()).collect();
    RecipeMcp::tools().into_iter().filter(|(n, ro)| !switched.contains(n) && (mode == McpMode::ReadWrite || *ro)).map(|(n, _)| n).collect()
}

/// The challenge with OIDC on and the server read-write.
fn full_challenge(error: Option<&str>) -> String {
    let e = error.map(|e| format!(", error=\"{e}\"")).unwrap_or_default();
    format!("Bearer realm=\"simmer\"{e}, resource_metadata=\"{META_URL}\", scope=\"simmer:read simmer:write\"")
}

// ----- OIDC off: nothing changes ----------------------------------------------------------------

#[tokio::test]
async fn with_sign_in_off_everything_answers_as_before() {
    let app = app(OidcSettings::default(), McpMode::ReadWrite);
    let a = rpc(&app, None, "tools/list", json!({})).await;
    assert_eq!((a.status, a.challenge()), (StatusCode::UNAUTHORIZED, Some("Bearer")), "{}", a.body);
    assert_eq!(a.code(), "unauthorized");
    let a = rpc(&app, Some("not-the-token"), "tools/list", json!({})).await;
    assert_eq!((a.status, a.challenge()), (StatusCode::UNAUTHORIZED, Some("Bearer")), "no error=, byte for byte as before");
    let a = list(&app, SHARED).await;
    assert_eq!(a.status, StatusCode::OK);
    assert_eq!(a.names(), tools_of(McpMode::ReadWrite), "the shared token: every tool, as before");
    for path in [METADATA, METADATA_ROOT] {
        let a = get(&app, path, HOST).await;
        assert_eq!((a.status, a.code()), (StatusCode::NOT_FOUND, "not_found"), "{path}: a 404 with a body: {}", a.body);
    }
}

// ----- OIDC on: the challenge and the metadata --------------------------------------------------

#[tokio::test]
async fn with_sign_in_on_the_challenge_and_the_metadata_point_to_the_provider() {
    let p = MockProvider::start().await;
    let app = app(p.settings(RESOURCE), McpMode::ReadWrite);
    let a = rpc(&app, None, "tools/list", json!({})).await;
    assert_eq!(a.status, StatusCode::UNAUTHORIZED);
    assert_eq!(a.challenge(), Some(full_challenge(None).as_str()), "resource_metadata and scope, both in double quotes");
    let a = rpc(&app, Some("nonsense"), "tools/list", json!({})).await;
    assert_eq!((a.status, a.challenge()), (StatusCode::UNAUTHORIZED, Some(full_challenge(Some("invalid_token")).as_str())));
    assert_eq!(a.code(), "unauthorized", "the body does not say which check failed: {}", a.body);
    // a token of another audience
    let a = list(&app, &p.token(json!({"aud": "https://other.example.org/mcp"}))).await;
    assert_eq!((a.status, a.challenge()), (StatusCode::UNAUTHORIZED, Some(full_challenge(Some("invalid_token")).as_str())));

    // the shared token still works next to sign-in, and so does a sign-in token
    assert_eq!(list(&app, SHARED).await.names(), tools_of(McpMode::ReadWrite));
    let a = list(&app, &p.token(json!({}))).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(a.names(), tools_of(McpMode::ReadWrite));

    // the metadata: no Authorization header, no cookies
    for path in [METADATA, METADATA_ROOT] {
        let a = get(&app, path, HOST).await;
        assert_eq!(a.status, StatusCode::OK, "{path}: {}", a.body);
        assert_eq!(a.headers.get("cache-control").unwrap(), "no-store");
        assert_eq!(a.body["resource"], RESOURCE);
        assert_eq!(a.body["authorization_servers"], json!([p.issuer()]));
        assert_eq!(a.body["scopes_supported"], json!(["simmer:read", "simmer:write"]));
        assert_eq!(a.body["bearer_methods_supported"], json!(["header"]));
    }

    // a read-only server asks for the read scope only, in the challenge and the document
    let ro = app_ro(&p);
    let a = rpc(&ro, None, "tools/list", json!({})).await;
    assert_eq!(a.challenge(), Some(format!("Bearer realm=\"simmer\", resource_metadata=\"{META_URL}\", scope=\"simmer:read\"").as_str()));
    assert_eq!(get(&ro, METADATA, HOST).await.body["scopes_supported"], json!(["simmer:read"]));
}

fn app_ro(p: &MockProvider) -> Router {
    app(p.settings(RESOURCE), McpMode::ReadOnly)
}

/// The web UI reads the document for people who are not administrators: a logged-in browser
/// gets it too.
#[tokio::test]
async fn a_logged_in_browser_reads_the_metadata() {
    let p = MockProvider::start().await;
    let app = common::app(&service(p.settings(RESOURCE), McpMode::ReadWrite, |_| {}));
    let (st, v) = common::http(&app, "GET", METADATA, &[], Value::Null).await;
    assert_eq!((st, v["resource"].as_str()), (StatusCode::OK, Some(RESOURCE)), "{v}");
}

// ----- mcp.mode = off -------------------------------------------------------------------------

#[tokio::test]
async fn with_mcp_off_the_challenge_is_bare_and_every_token_gets_mcp_off() {
    let p = MockProvider::start().await;
    let app = app(p.settings(RESOURCE), McpMode::Off);
    let a = rpc(&app, None, "tools/list", json!({})).await;
    assert_eq!((a.status, a.challenge()), (StatusCode::UNAUTHORIZED, Some("Bearer")), "no sign-in that would only end at mcp_off");
    let a = rpc(&app, Some("nonsense"), "tools/list", json!({})).await;
    assert_eq!((a.status, a.challenge()), (StatusCode::UNAUTHORIZED, Some("Bearer")));
    let a = list(&app, &p.token(json!({}))).await;
    assert_eq!((a.status, a.code(), a.challenge()), (StatusCode::FORBIDDEN, "mcp_off", None), "{}", a.body);
    // a valid token without a grant: mcp_off too, not insufficient_scope
    let a = list(&app, &p.token(json!({"scope": "openid"}))).await;
    assert_eq!((a.status, a.code(), a.challenge()), (StatusCode::FORBIDDEN, "mcp_off", None), "{}", a.body);
    let a = list(&app, SHARED).await;
    assert_eq!((a.status, a.code()), (StatusCode::FORBIDDEN, "mcp_off"));
    // the documents keep answering; they only repeat settings
    for path in [METADATA, METADATA_ROOT] {
        let a = get(&app, path, HOST).await;
        assert_eq!((a.status, a.body["resource"].as_str()), (StatusCode::OK, Some(RESOURCE)), "{path}");
    }
}

// ----- grant and mode ---------------------------------------------------------------------------

#[tokio::test]
async fn the_tools_follow_the_grant_and_the_mode() {
    let p = MockProvider::start().await;
    let rw = app(p.settings(RESOURCE), McpMode::ReadWrite);
    let ro = app_ro(&p);
    let writer = p.token(json!({"scope": "simmer:read simmer:write"}));
    let reader = p.token(json!({"scope": "simmer:read"}));
    let none = p.token(json!({"scope": "openid profile"}));

    assert_eq!(list(&rw, &writer).await.names(), tools_of(McpMode::ReadWrite));
    assert_eq!(list(&rw, &reader).await.names(), tools_of(McpMode::ReadOnly), "a read grant on a read-write server");
    assert_eq!(list(&ro, &writer).await.names(), tools_of(McpMode::ReadOnly), "the server's mode is the upper limit");
    assert_eq!(list(&ro, &reader).await.names(), tools_of(McpMode::ReadOnly));

    // no grant: 403 with the challenge
    let a = list(&rw, &none).await;
    assert_eq!((a.status, a.code()), (StatusCode::FORBIDDEN, "insufficient_scope"), "{}", a.body);
    assert_eq!(a.challenge(), Some(full_challenge(Some("insufficient_scope")).as_str()));

    // a read grant cannot write, and is told that the sign-in is the limit, not a setting
    let a = call(&rw, &reader, "recipes_create", json!({"cook": "---\ntitle: Toast\n---\n\nToast @bread{1}.\n"})).await;
    let (is_error, v) = a.tool();
    assert!(is_error, "{}", a.body);
    assert_eq!(v["error"]["code"], "mcp_read_only");
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(msg.contains("This sign-in may only read") && !msg.contains("mcp.mode"), "{msg}");
    // recipes_scale with lookup: refused before anything runs (the database is dead, so a
    // run would answer a database error)
    let a = call(&rw, &reader, "recipes_scale", json!({"id": "soup", "weights": "dry", "lookup": true})).await;
    let (is_error, v) = a.tool();
    assert!(is_error && v["error"]["code"] == "mcp_read_only", "{}", a.body);
    assert!(v["error"]["message"].as_str().unwrap().contains("This sign-in may only read"), "{v}");

    // the server's mode as the limit keeps its message
    let a = call(&ro, &writer, "recipes_create", json!({"cook": "x"})).await;
    let (_, v) = a.tool();
    assert_eq!(v["error"]["code"], "mcp_read_only");
    assert!(v["error"]["message"].as_str().unwrap().starts_with("MCP is read-only on this server (setting mcp.mode)"), "{v}");
}

/// Newer clients may cache `tools/list`: over `/mcp` it is marked private, since it depends
/// on the token.
#[tokio::test]
async fn the_tool_list_is_private_to_the_token() {
    let p = MockProvider::start().await;
    let app = app(p.settings(RESOURCE), McpMode::ReadWrite);
    let version = "2026-07-28";
    let params = json!({"_meta": {"io.modelcontextprotocol/protocolVersion": version, "io.modelcontextprotocol/clientCapabilities": {}}});
    let a = rpc_full(&app, Some(&p.token(json!({}))), &[("mcp-protocol-version", version), ("mcp-method", "tools/list")], None, "tools/list", params).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(a.body["result"]["cacheScope"], "private", "{}", a.body);
    assert_eq!(a.body["result"]["ttlMs"], 0, "{}", a.body);
}

#[tokio::test]
async fn groups_limit_what_a_scope_allows() {
    let p = MockProvider::start().await;
    let settings = OidcSettings { groups_claim: Some("groups".into()), ..p.settings(RESOURCE) };
    let app = app(settings, McpMode::ReadWrite);
    let both = "simmer:read simmer:write";
    let a = list(&app, &p.token(json!({"scope": both, "groups": ["simmer-reader"]}))).await;
    assert_eq!(a.names(), tools_of(McpMode::ReadOnly), "a reader with the write scope reads only");
    let a = list(&app, &p.token(json!({"scope": both, "groups": ["simmer-writer"]}))).await;
    assert_eq!(a.names(), tools_of(McpMode::ReadWrite));
    // a user in no group (Authelia sends null)
    let a = list(&app, &p.token(json!({"scope": both, "groups": null}))).await;
    assert_eq!((a.status, a.code()), (StatusCode::FORBIDDEN, "insufficient_scope"), "{}", a.body);
    assert_eq!(a.challenge(), Some(full_challenge(Some("insufficient_scope")).as_str()));
}

/// Authentik's ID token (header typ JWT, the client ID as audience, no scope claim) opened
/// `/mcp` under the group rule alone; its access token carries the client's nonce.
#[tokio::test]
async fn an_id_token_does_not_open_mcp_under_the_group_rule_alone() {
    use common::oidc::ABSENT;
    let p = MockProvider::start().await;
    let settings = OidcSettings { scope_read: None, scope_write: None, groups_claim: Some("groups".into()), audience: vec!["ha".into(), RESOURCE.into()], ..p.settings(RESOURCE) };
    let app = app(settings, McpMode::ReadWrite);
    let now = simmer::oidc::testing::now();
    let id_token = json!({
        "aud": "ha", "auth_time": now - 5, "acr": "goauthentik.io/providers/oauth2/default", "amr": ["pwd"], "sid": "s-1", "jti": "j-1",
        "groups": ["simmer-writer"], "preferred_username": "wanda", "scope": ABSENT, "client_id": ABSENT,
    });
    let a = list(&app, &p.token_with(p.signing_key(), json!({"typ": "JWT"}), id_token)).await;
    assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{}", a.body);
    assert!(a.challenge().is_some_and(|c| c.contains("error=\"invalid_token\"")), "{:?}", a.challenge());
    let access = json!({"aud": "ha", "azp": "ha", "client_id": ABSENT, "uid": "u-1", "nonce": "n-1", "scope": "openid profile", "groups": ["simmer-writer"]});
    let a = list(&app, &p.token_with(p.signing_key(), json!({"typ": "JWT"}), access)).await;
    assert_eq!(a.names(), tools_of(McpMode::ReadWrite), "the access token with a nonce");
}

// ----- the person behind a write ----------------------------------------------------------------

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @leeks{3} and @flour{2%tbsp}.\n";

fn recipe(title: &str) -> Value {
    json!({ "cook": format!("---\ntitle: {title}\n---\n\nMix @flour{{200%g}} and @water{{1%cup}}.\n") })
}

/// The `Recipe-Server-Caller` trailer of the remote's last commit that touched `path`.
fn caller_of(fx: &Fx, path: &str) -> String {
    common::git(&fx.bare, &["log", "-1", "--format=%(trailers:key=Recipe-Server-Caller,valueonly)", "main", "--", path]).trim().to_string()
}

async fn density_rows(fx: &Fx) -> i64 {
    let pool = &fx.svc.pool;
    simmer::db::testing::int(pool, &format!("SELECT count(*) FROM {}", pool.pick("user_state.density_cache", "user_state_density_cache")), &[]).await
}

#[tokio::test]
async fn a_write_with_a_sign_in_token_is_that_persons() {
    let p = MockProvider::start().await;
    let settings = p.settings(RESOURCE);
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::with(&[("leek-soup.cook", SOUP)], |c| {
        c.mcp_oidc = settings.clone();
        c.shopping.enabled = true;
    })
    .await
    else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let app = common::app(&fx.svc);
    let alice = p.token(json!({"sub": "alice"}));

    // a real recipes_create: the commit carries the token's principal
    let a = call(&app, &alice, "recipes_create", recipe("Alice bread")).await;
    let (is_error, v) = a.tool();
    assert!(!is_error, "{}", a.body);
    let path = v["path"].as_str().unwrap_or_else(|| panic!("no path in {v}")).to_string();
    assert!(fx.last_trailers().contains("Recipe-Server-Caller: oidc:alice"), "{}", fx.last_trailers());
    assert_eq!(caller_of(&fx, &path), "oidc:alice");

    // the shared token is still `bearer`
    let a = call(&app, SHARED, "recipes_create", recipe("Shared bread")).await;
    assert!(!a.tool().0, "{}", a.body);
    assert!(fx.last_trailers().contains("Recipe-Server-Caller: bearer"), "{}", fx.last_trailers());

    // a shopping write records the same principal
    let a = call(&app, &alice, "shopping_lists_add_items", json!({"lines": ["2 lemons"]})).await;
    let (is_error, v) = a.tool();
    assert!(!is_error, "{}", a.body);
    assert_eq!(v["added"][0]["added_by"], "oidc:alice", "{v}");

    // username_claim: the trailer carries that name
    let named = OidcSettings { username_claim: Some("preferred_username".into()), ..settings.clone() };
    let mut cfg = fx.cfg.clone();
    cfg.mcp_oidc = named;
    let app_named = common::app(&fx.service_with(cfg));
    let a = call(&app_named, &p.token(json!({"sub": "f81d4fae", "preferred_username": "chef-anna"})), "recipes_create", recipe("Anna bread")).await;
    assert!(!a.tool().0, "{}", a.body);
    assert!(fx.last_trailers().contains("Recipe-Server-Caller: oidc:chef-anna"), "{}", fx.last_trailers());

    // a read grant on a read-write server: recipes_scale with lookup is refused, nothing stored
    let (commits, rows) = (fx.commit_count(), density_rows(&fx).await);
    let reader = p.token(json!({"sub": "rita", "scope": "simmer:read"}));
    let a = call(&app, &reader, "recipes_scale", json!({"id": "leek-soup", "weights": "dry", "lookup": true})).await;
    let (is_error, v) = a.tool();
    assert!(is_error && v["error"]["code"] == "mcp_read_only", "{}", a.body);
    assert!(v["error"]["message"].as_str().unwrap().contains("This sign-in may only read"), "{v}");
    let a = call(&app, &reader, "recipes_create", recipe("Rita bread")).await;
    assert_eq!(a.tool().1["error"]["code"], "mcp_read_only", "{}", a.body);
    assert_eq!((fx.commit_count(), density_rows(&fx).await), (commits, rows), "nothing was stored");
    // without lookup the read grant scales
    let a = call(&app, &reader, "recipes_scale", json!({"id": "leek-soup", "factor": 2})).await;
    assert!(!a.tool().0, "{}", a.body);
}

/// Concurrent requests with different tokens each run as their own person in their own mode:
/// one handler per request, never one shared between identities.
#[tokio::test]
async fn interleaved_callers_keep_their_own_person_and_mode() {
    let p = MockProvider::start().await;
    let settings = p.settings(RESOURCE);
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::with(&[("leek-soup.cook", SOUP)], |c| c.mcp_oidc = settings.clone()).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let app = common::app(&fx.svc);
    let alice = p.token(json!({"sub": "alice"}));
    let carol = p.token(json!({"sub": "carol"}));
    let rita = p.token(json!({"sub": "rita", "scope": "simmer:read"}));
    let (a, c, r, la, lr) = tokio::join!(
        call(&app, &alice, "recipes_create", recipe("Alice loaf")),
        call(&app, &carol, "recipes_create", recipe("Carol loaf")),
        call(&app, &rita, "recipes_create", recipe("Rita loaf")),
        list(&app, &alice),
        list(&app, &rita),
    );
    assert!(!a.tool().0, "{}", a.body);
    assert!(!c.tool().0, "{}", c.body);
    assert_eq!(r.tool().1["error"]["code"], "mcp_read_only", "{}", r.body);
    assert_eq!(la.names(), tools_of(McpMode::ReadWrite));
    assert_eq!(lr.names(), tools_of(McpMode::ReadOnly));
    assert_eq!(caller_of(&fx, a.tool().1["path"].as_str().unwrap()), "oidc:alice");
    assert_eq!(caller_of(&fx, c.tool().1["path"].as_str().unwrap()), "oidc:carol");
}

// ----- the handler needs the gate ---------------------------------------------------------------

/// The MCP router served without the gate: the handler finds no identity in the request (rmcp
/// hands it the HTTP request's parts, where the gate puts it) and refuses, instead of running
/// as `bearer` in the server's mode. One handler per request (no sessions) is what makes the
/// identity of one request the one a call runs as.
#[tokio::test]
async fn a_request_that_did_not_pass_the_gate_is_refused() {
    let p = MockProvider::start().await;
    let svc = service(p.settings(RESOURCE), McpMode::ReadWrite, |_| {});
    let bare = simmer::mcp::http_router(Live::new(svc.clone()));
    for (method, params) in [("tools/list", json!({})), ("tools/call", json!({"name": "server_version", "arguments": {}}))] {
        let a = rpc(&bare, Some(SHARED), method, params).await;
        assert!(a.body.get("result").is_none(), "{method}: {}", a.body);
        assert!(a.body["error"]["message"].as_str().unwrap_or("").contains("no checked token"), "{method}: {}", a.body);
    }
    // initialize needs no identity
    let init = json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}});
    let a = rpc(&bare, None, "initialize", init).await;
    assert!(a.body["result"]["serverInfo"].is_object(), "{}", a.body);
    // the same router behind the gate works
    let full = routes::app(svc);
    let a = call(&full, SHARED, "server_version", json!({})).await;
    assert!(!a.tool().0, "{}", a.body);
    // and a session id is never handed out: every request stands alone
    assert!(a.headers.get("mcp-session-id").is_none());
}

// ----- the provider -----------------------------------------------------------------------------

#[tokio::test]
async fn a_provider_that_is_down_at_start_needs_no_restart() {
    let p = MockProvider::start().await;
    p.stop();
    let settings = OidcSettings { jwks_min_refresh_secs: 1, ..p.settings(RESOURCE) };
    let app = app(settings, McpMode::ReadWrite);
    let token = p.token(json!({}));
    let a = list(&app, &token).await;
    assert_eq!((a.status, a.code(), a.challenge()), (StatusCode::SERVICE_UNAVAILABLE, "oidc_unavailable", None), "{}", a.body);
    let retry: u64 = a.headers.get("retry-after").expect("Retry-After").to_str().unwrap().parse().unwrap();
    assert!(retry >= 1, "{retry}");
    // the shared token works meanwhile
    assert_eq!(list(&app, SHARED).await.status, StatusCode::OK);
    p.restart().await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let a = list(&app, &token).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
    assert_eq!(a.names(), tools_of(McpMode::ReadWrite));
}

#[tokio::test]
async fn shared_token_off_leaves_only_sign_in() {
    let p = MockProvider::start().await;
    let app = app(OidcSettings { shared_token: false, ..p.settings(RESOURCE) }, McpMode::ReadWrite);
    let a = list(&app, SHARED).await;
    assert_eq!((a.status, a.challenge()), (StatusCode::UNAUTHORIZED, Some(full_challenge(Some("invalid_token")).as_str())), "{}", a.body);
    assert_eq!(list(&app, &p.token(json!({}))).await.status, StatusCode::OK);
}

// ----- HTTPS behind a proxy ---------------------------------------------------------------------

#[tokio::test]
async fn behind_a_proxy_sign_in_needs_https() {
    let p = MockProvider::start().await;
    let proxy = "192.0.2.10:44321";
    let behind = |require_https: bool| {
        routes::app(service(OidcSettings { require_https, ..p.settings(RESOURCE) }, McpMode::ReadWrite, |c| {
            c.security.trusted_proxies = vec![simmer::config::IpNet::parse("192.0.2.0/24").unwrap()];
        }))
    };
    let app = behind(true);
    let token = p.token(json!({}));
    let plain = [("x-forwarded-proto", "http"), ("x-forwarded-for", "198.51.100.7")];
    let tls = [("x-forwarded-proto", "https"), ("x-forwarded-for", "198.51.100.7")];
    let a = rpc_full(&app, Some(&token), &plain, Some(proxy), "tools/list", json!({})).await;
    assert_eq!((a.status, a.challenge()), (StatusCode::FORBIDDEN, None), "not 401, which would ask for a new sign-in: {}", a.body);
    let msg = a.body["error"]["message"].as_str().unwrap();
    assert!(msg.contains("HTTPS") && msg.contains("mcp.oidc.require_https"), "{msg}");
    // the shared token is not affected
    assert_eq!(rpc_full(&app, Some(SHARED), &plain, Some(proxy), "tools/list", json!({})).await.status, StatusCode::OK);
    // marked HTTPS by the proxy
    assert_eq!(rpc_full(&app, Some(&token), &tls, Some(proxy), "tools/list", json!({})).await.status, StatusCode::OK);
    // a peer that is not the proxy cannot claim HTTPS
    let a = rpc_full(&app, Some(&token), &tls, Some("198.51.100.7:5000"), "tools/list", json!({})).await;
    assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.body);
    // waived
    let a = rpc_full(&behind(false), Some(&token), &plain, Some(proxy), "tools/list", json!({})).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.body);
}

// ----- a settings change --------------------------------------------------------------------------

/// `mcp.mode` and `[mcp.oidc]` are both live. A change of the mode alone keeps the validator and
/// its key cache; a change of the sign-in settings gives the next request a new validator, and
/// the challenge and the document follow it.
#[tokio::test]
async fn a_settings_change_moves_the_mode_and_the_sign_in_settings() {
    let p = MockProvider::start().await;
    let live = Live::new(service(p.settings(RESOURCE), McpMode::ReadWrite, |_| {}));
    let app = routes::app_live(live.clone());
    let token = p.token(json!({}));
    assert_eq!(list(&app, &token).await.names(), tools_of(McpMode::ReadWrite));
    assert_eq!(p.key_fetches(), 1);

    // the mode alone: the same validator, no new fetch of the keys
    let mut cfg = (*live.cfg()).clone();
    cfg.mcp.mode = McpMode::ReadOnly;
    live.apply(cfg);
    assert_eq!(list(&app, &token).await.names(), tools_of(McpMode::ReadOnly), "the mode follows");
    assert_eq!(p.key_fetches(), 1, "the key cache is kept");
    let a = rpc(&app, None, "tools/list", json!({})).await;
    assert_eq!(a.challenge(), Some(format!("Bearer realm=\"simmer\", resource_metadata=\"{META_URL}\", scope=\"simmer:read\"").as_str()));
    assert_eq!(get(&app, METADATA, HOST).await.body["scopes_supported"], json!(["simmer:read"]), "the scopes follow the mode");

    // the sign-in settings: another address of /mcp
    let mut cfg = (*live.cfg()).clone();
    cfg.mcp_oidc.resource = Some("https://elsewhere.example.org/mcp".into());
    live.apply(cfg);
    let a = rpc(&app, None, "tools/list", json!({})).await;
    let meta = "https://elsewhere.example.org/.well-known/oauth-protected-resource/mcp";
    assert_eq!(a.challenge(), Some(format!("Bearer realm=\"simmer\", resource_metadata=\"{meta}\", scope=\"simmer:read\"").as_str()));
    let a = get(&app, METADATA, HOST).await;
    assert_eq!(a.body["resource"], "https://elsewhere.example.org/mcp");
    assert_eq!(a.body["authorization_servers"], json!([p.issuer()]));
    // a new validator: its keys are fetched again, and the token still passes (its audience is the settings')
    assert_eq!(list(&app, &token).await.status, StatusCode::OK);
    assert_eq!(p.key_fetches(), 2, "the new validator fetched the keys");

    // another issuer (one that cannot be reached): the old keys are not used, so the token
    // cannot be checked at all
    let mut cfg = (*live.cfg()).clone();
    cfg.mcp_oidc.issuer = "https://idp.example.org".into();
    live.apply(cfg);
    assert_eq!(list(&app, &token).await.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(get(&app, METADATA, HOST).await.body["authorization_servers"], json!(["https://idp.example.org"]));
}

// ----- Host and Origin ----------------------------------------------------------------------------

#[tokio::test]
async fn host_and_origin_checks_still_apply() {
    let p = MockProvider::start().await;
    let app = routes::app(service(p.settings(RESOURCE), McpMode::ReadWrite, |c| c.security.public_origin = Some(format!("https://{HOST}"))));
    let token = p.token(json!({}));
    assert_eq!(list(&app, &token).await.status, StatusCode::OK);
    // another host name: refused before the gate, for /mcp and the documents
    let a = rpc_full(&app, Some(&token), &[("host", "rebound.example.net")], None, "tools/list", json!({})).await;
    assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.body);
    for path in [METADATA, METADATA_ROOT] {
        assert_eq!(get(&app, path, "rebound.example.net").await.status, StatusCode::FORBIDDEN, "{path}");
        assert_eq!(get(&app, path, HOST).await.status, StatusCode::OK, "{path}");
    }
    // a web page of another site, with a valid token
    let a = rpc_full(&app, Some(&token), &[("origin", "https://evil.example.net")], None, "tools/list", json!({})).await;
    assert_eq!((a.status, a.code()), (StatusCode::FORBIDDEN, "origin_not_allowed"), "{}", a.body);
}
