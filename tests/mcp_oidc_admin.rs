//! What the administrator's side of the web API says about sign-in with an OIDC provider on
//! `/mcp` (plan sections 8.1, 11 and 11.1): the "Connect an AI assistant" answer, the `mcp`
//! field of `/api/me`, the token endpoints and the two places that generate a token while
//! `mcp.oidc.shared_token` switches the shared token off, the settings page's state, and the
//! Test button `POST /api/settings/test/oidc` against the mock provider of
//! `tests/common/oidc.rs`.
//!
//! The answers of the routes come from a service without a database (nothing here asks it);
//! setup and a settings change go through the setup API on SQLite, as tests/settings_api.rs does.

mod common;

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use common::oidc::MockProvider;
use common::session;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::load::Options;
use simmer::access::{Group, Level};
use simmer::config::Config;
use simmer::features::McpMode;
use simmer::mcp_token::token_path;
use simmer::oidc::OidcSettings;
use simmer::routes;
use simmer::server::Shell;
use simmer::service::AppService;
use tower::ServiceExt;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";
const RESOURCE: &str = "https://simmer.example.org/mcp";
const ISSUER: &str = "https://idp.example.org/";
const STORED: &str = "stored-shared-token-1";

/// `[mcp.oidc]` switched on, with scopes; nothing here contacts the issuer.
fn oidc_on() -> OidcSettings {
    OidcSettings {
        enabled: true,
        issuer: ISSUER.into(),
        audience: vec![RESOURCE.into()],
        resource: Some(RESOURCE.into()),
        scope_read: Some("simmer:read".into()),
        scope_write: Some("simmer:write".into()),
        ..Default::default()
    }
}

fn shared_off() -> OidcSettings {
    OidcSettings { shared_token: false, ..oidc_on() }
}

/// A read-write service whose data directory is `dir`. `fixed`: a token from the settings.
fn service(dir: &Path, oidc: OidcSettings, fixed: Option<&str>) -> AppService {
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(DEAD_DB).unwrap().into();
    let mut cfg = Config::for_tests(DEAD_DB);
    cfg.data_dir = dir.to_path_buf();
    cfg.mcp.mode = McpMode::ReadWrite;
    cfg.mcp_token = fixed.map(str::to_string);
    cfg.mcp_oidc = oidc;
    // `access.admin = user`: an ordinary user reaches the dialog's routes, whose handlers
    // still keep the token from them
    cfg.access = cfg.access.clone().with(Group::Admin, Level::User);
    AppService::from_parts(pool, cfg)
}

/// A token generated earlier, as the dialog writes it.
fn store_token(dir: &Path) {
    let file = token_path(dir);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, format!("{STORED}\n")).unwrap();
}

/// The complete app with a session of `uid`; `admin`: an administrator. `None`: nobody logged in.
fn as_who(svc: &AppService, who: Option<bool>) -> (Router, Vec<(&'static str, String)>) {
    match who {
        None => (routes::app(svc.clone()), vec![]),
        Some(admin) => {
            let (svc, login) = session::offline(svc, if admin { "anna" } else { "ulla" }, admin);
            (routes::app(svc), login.headers())
        }
    }
}

async fn send(app: &Router, headers: &[(&'static str, String)], method: &str, uri: &str, host: &str) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("host", host).header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let resp = app.clone().oneshot(b.body(Body::from(if method == "GET" { "" } else { "{}" })).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// The connection answer and the `mcp` field of `/api/me` for an administrator and for a user.
async fn answers(svc: &AppService, host: &str) -> [(Value, Value); 2] {
    let mut out = Vec::new();
    for admin in [true, false] {
        let (app, h) = as_who(svc, Some(admin));
        let (st, c) = send(&app, &h, "GET", "/api/mcp/connection", host).await;
        assert_eq!(st, StatusCode::OK, "{c}");
        let (st, me) = send(&app, &h, "GET", "/api/me", host).await;
        assert_eq!(st, StatusCode::OK, "{me}");
        out.push((c, me["mcp"].clone()));
    }
    out.try_into().unwrap()
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

// ----- GET /api/mcp/connection and /api/me ------------------------------------------------------

#[tokio::test]
async fn oidc_off_the_answers_are_as_before_with_the_oidc_field() {
    let dir = tempfile::tempdir().unwrap();
    store_token(dir.path());
    let svc = service(dir.path(), OidcSettings::default(), None);
    let off = json!({"enabled": false, "issuer": null, "shared_token": true});
    let [(admin, admin_me), (user, user_me)] = answers(&svc, "localhost").await;
    assert_eq!(admin, json!({"url": "http://localhost/mcp", "token": STORED, "mode": "read-write", "token_fixed": false, "token_admin": true, "oidc": off}));
    assert_eq!(user, json!({"url": "http://localhost/mcp", "token": null, "mode": "read-write", "token_fixed": false, "token_admin": false, "oidc": off}));
    // the address still follows the request while OIDC is off
    assert_eq!(answers(&svc, "recipes.example.org:8080").await[0].0["url"], "http://recipes.example.org:8080/mcp");
    let me = json!({"mode": "read-write", "token": true, "connect": true, "oidc": false});
    assert_eq!((admin_me, user_me), (me.clone(), me));

    // the switch counts only together with `enabled`: off, the shared token is as before
    let svc = service(dir.path(), OidcSettings { shared_token: false, ..Default::default() }, None);
    let [(admin, admin_me), _] = answers(&svc, "localhost").await;
    assert_eq!((&admin["token"], &admin["oidc"], &admin_me["token"]), (&json!(STORED), &off, &json!(true)), "{admin}");
}

#[tokio::test]
async fn oidc_on_the_address_is_the_resource_and_the_provider_is_named() {
    let dir = tempfile::tempdir().unwrap();
    store_token(dir.path());
    let svc = service(dir.path(), oidc_on(), None);
    let on = json!({"enabled": true, "issuer": ISSUER, "shared_token": true});
    for host in ["localhost", "elsewhere.example.org"] {
        let [(admin, admin_me), (user, user_me)] = answers(&svc, host).await;
        assert_eq!(admin, json!({"url": RESOURCE, "token": STORED, "mode": "read-write", "token_fixed": false, "token_admin": true, "oidc": on}), "Host {host}");
        assert_eq!(user, json!({"url": RESOURCE, "token": null, "mode": "read-write", "token_fixed": false, "token_admin": false, "oidc": on}), "Host {host}");
        let me = json!({"mode": "read-write", "token": true, "connect": true, "oidc": true});
        assert_eq!((admin_me, user_me), (me.clone(), me));
    }
    // a PUBLIC_ORIGIN does not change it either: the provider's tokens name the resource
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy(DEAD_DB).unwrap().into();
    let mut cfg = svc.cfg.as_ref().clone();
    cfg.security.public_origin = Some("https://recipes.example.org".into());
    let other = AppService::from_parts(pool, cfg);
    assert_eq!(answers(&other, "recipes.example.org").await[0].0["url"], RESOURCE);
}

#[tokio::test]
async fn the_shared_token_switched_off_is_never_offered_whatever_is_stored() {
    // a generated token from before the switch
    let dir = tempfile::tempdir().unwrap();
    store_token(dir.path());
    let svc = service(dir.path(), shared_off(), None);
    let off = json!({"enabled": true, "issuer": ISSUER, "shared_token": false});
    let [(admin, admin_me), (user, user_me)] = answers(&svc, "localhost").await;
    assert_eq!(admin, json!({"url": RESOURCE, "token": null, "mode": "read-write", "token_fixed": false, "token_admin": true, "oidc": off}));
    assert_eq!(user, json!({"url": RESOURCE, "token": null, "mode": "read-write", "token_fixed": false, "token_admin": false, "oidc": off}));
    let me = json!({"mode": "read-write", "token": false, "connect": true, "oidc": true});
    assert_eq!((admin_me, user_me), (me.clone(), me));
    assert!(svc.mcp_tokens.is_set(), "the stored token is kept");

    // a token from the settings: not fixed and not shown either
    let svc = service(dir.path(), shared_off(), Some("fixed-token-from-settings"));
    let [(admin, admin_me), _] = answers(&svc, "localhost").await;
    assert_eq!((&admin["token"], &admin["token_fixed"], &admin_me["token"]), (&Value::Null, &json!(false), &json!(false)), "{admin}");
    assert!(!admin.to_string().contains("fixed-token-from-settings"));
}

// ----- POST /api/mcp/token and /api/mcp/token/replace -------------------------------------------

#[tokio::test]
async fn the_token_endpoints_refuse_while_the_shared_token_is_off_and_keep_the_stored_one() {
    let dir = tempfile::tempdir().unwrap();
    store_token(dir.path());
    let file = token_path(dir.path());
    for fixed in [None, Some("fixed-token-from-settings")] {
        let svc = service(dir.path(), shared_off(), fixed);
        let (admin, ah) = as_who(&svc, Some(true));
        let (user, uh) = as_who(&svc, Some(false));
        for uri in ["/api/mcp/token", "/api/mcp/token/replace"] {
            let (st, v) = send(&admin, &ah, "POST", uri, "localhost").await;
            assert_eq!((st, code(&v)), (StatusCode::CONFLICT, "conflict"), "{uri}: {v}");
            assert_eq!(
                v["error"]["message"],
                "the shared MCP token is switched off on this server (mcp.oidc.shared_token = false), so none is created or replaced here; assistants connect by signing in",
                "{uri}"
            );
            // the administrator check comes first
            let (st, v) = send(&user, &uh, "POST", uri, "localhost").await;
            assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "forbidden"), "{uri}: {v}");
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), format!("{STORED}\n"), "the stored token is neither replaced nor deleted");
        assert_eq!(svc.mcp_tokens.current().as_deref(), Some(fixed.unwrap_or(STORED)));
    }
}

#[tokio::test]
async fn with_the_shared_token_on_the_token_endpoints_work_as_before() {
    for oidc in [OidcSettings::default(), oidc_on()] {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path(), oidc.clone(), None);
        let (admin, ah) = as_who(&svc, Some(true));
        let (st, v) = send(&admin, &ah, "POST", "/api/mcp/token", "localhost").await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let first = v["token"].as_str().unwrap().to_string();
        assert_eq!(v["oidc"]["enabled"], oidc.enabled, "{v}");
        let (st, v) = send(&admin, &ah, "POST", "/api/mcp/token/replace", "localhost").await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let second = v["token"].as_str().unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read_to_string(token_path(dir.path())).unwrap(), format!("{second}\n"));
        // a token from the settings is still fixed
        let svc = service(dir.path(), oidc, Some("fixed-token-from-settings"));
        let (admin, ah) = as_who(&svc, Some(true));
        let (st, v) = send(&admin, &ah, "POST", "/api/mcp/token/replace", "localhost").await;
        assert_eq!(st, StatusCode::CONFLICT, "{v}");
        assert!(v["error"]["message"].as_str().unwrap().contains("mcp.token_file"), "{v}");
    }
}

// ----- POST /api/settings/test/oidc -------------------------------------------------------------

async fn press(svc: &AppService) -> Value {
    let (app, h) = as_who(svc, Some(true));
    let (st, v) = send(&app, &h, "POST", "/api/settings/test/oidc", "localhost").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    v
}

fn ids(v: &Value) -> Vec<&str> {
    v["checks"].as_array().unwrap_or_else(|| panic!("no checks: {v}")).iter().map(|c| c["id"].as_str().unwrap()).collect()
}

fn check<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["checks"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap_or_else(|| panic!("no check {id}: {v}"))
}

#[tokio::test]
async fn only_an_administrator_may_press_the_test_button() {
    let p = MockProvider::start().await;
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), p.settings(RESOURCE), None);
    let (app, _) = as_who(&svc, None);
    let (st, v) = send(&app, &[], "POST", "/api/settings/test/oidc", "localhost").await;
    assert_eq!((st, code(&v)), (StatusCode::UNAUTHORIZED, "unauthorized"), "{v}");
    let (app, h) = as_who(&svc, Some(false));
    let (st, v) = send(&app, &h, "POST", "/api/settings/test/oidc", "localhost").await;
    assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "forbidden"), "{v}");
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (0, 0), "a refused press contacts nobody");
}

#[tokio::test]
async fn a_good_provider_passes_and_a_second_press_waits_without_a_fetch() {
    let p = MockProvider::start().await;
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), p.settings(RESOURCE), Some("fixed-token-from-settings"));
    let v = press(&svc).await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(ids(&v), ["settings", "discovery", "issuer", "keys", "resource"]);
    assert!(v["summary"].is_string() && v["notes"].is_array(), "{v}");
    assert_eq!(v["rules"], "scopes: read simmer:read, write simmer:write; groups: off");
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (1, 1));
    let text = v.to_string();
    assert!(!text.contains("fixed-token-from-settings") && !text.contains("eyJ"), "no token in the answer: {v}");

    let again = press(&svc).await;
    assert_eq!((&again["ok"], ids(&again)), (&json!(false), vec!["wait"]), "{again}");
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (1, 1), "the second press fetched nothing");
}

#[tokio::test]
async fn an_unreachable_provider_fails_the_test() {
    let p = MockProvider::start().await;
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), p.settings(RESOURCE), None);
    p.stop();
    let v = press(&svc).await;
    assert_eq!(v["ok"], false, "{v}");
    assert_eq!(check(&v, "discovery")["ok"], false, "{v}");
    assert_eq!(v["summary"], check(&v, "discovery")["message"]);
}

#[tokio::test]
async fn a_discovery_document_with_another_issuer_fails_the_test() {
    let p = MockProvider::start().await;
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), p.settings(RESOURCE), None);
    p.set_document_issuer(Some("https://other.example.org"));
    let v = press(&svc).await;
    assert_eq!((&v["ok"], &check(&v, "discovery")["ok"], &check(&v, "issuer")["ok"]), (&json!(false), &json!(true), &json!(false)), "{v}");
}

#[tokio::test]
async fn no_usable_key_fails_the_test() {
    let p = MockProvider::start().await;
    let dir = tempfile::tempdir().unwrap();
    // the mock publishes an RSA key; only ES256 is allowed
    let svc = service(dir.path(), OidcSettings { allowed_algs: vec!["ES256".into()], ..p.settings(RESOURCE) }, None);
    let v = press(&svc).await;
    assert_eq!((&v["ok"], &check(&v, "keys")["ok"]), (&json!(false), &json!(false)), "{v}");
    assert_eq!(v["keys"][0]["usable"], false, "{v}");
}

fn notes(v: &Value) -> Vec<&str> {
    v["notes"].as_array().unwrap_or_else(|| panic!("no notes: {v}")).iter().map(|n| n.as_str().unwrap()).collect()
}

#[tokio::test]
async fn without_a_provider_the_test_names_none_and_says_what_it_cannot_see() {
    let p = MockProvider::start().await;
    let dir = tempfile::tempdir().unwrap();
    // the mock offers the scope groups; the advertised scopes lack it
    let svc = service(dir.path(), OidcSettings { groups_claim: Some("groups".into()), ..p.settings(RESOURCE) }, None);
    let v = press(&svc).await;
    assert_eq!((&v["ok"], &v["provider"]), (&json!(true), &Value::Null), "{v}");
    let n = notes(&v);
    assert!(n.iter().any(|x| x.starts_with("The group rule is on, but the advertised scopes hold none of the group scopes the provider offers (groups)")), "{v}");
    assert!(n.last().unwrap().starts_with("This test reads the provider's documents and sees no token"), "{v}");
}

#[tokio::test]
async fn without_a_provider_and_without_a_group_scope_offered_there_is_no_group_note() {
    let p = MockProvider::start().await;
    p.set_discovery_fields(json!({ "scopes_supported": ["openid", "profile", "offline_access"] }));
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), OidcSettings { groups_claim: Some("groups".into()), ..p.settings(RESOURCE) }, None);
    let v = press(&svc).await;
    assert!(!v["notes"].to_string().contains("group rule"), "{v}");
}

#[tokio::test]
async fn with_keycloak_the_test_notes_come_from_the_table() {
    let p = MockProvider::start().await;
    p.set_discovery_fields(json!({ "scopes_supported": ["openid", "profile", "email", "simmer:read"] }));
    let dir = tempfile::tempdir().unwrap();
    let settings = OidcSettings { provider: Some(simmer::oidc::providers::Provider::Keycloak), groups_claim: Some("groups".into()), require_at_jwt: true, ..p.settings(RESOURCE) };
    let svc = service(dir.path(), settings, None);
    let v = press(&svc).await;
    assert_eq!((&v["ok"], &v["provider"]), (&json!(true), &json!("keycloak")), "notes never fail the test: {v}");
    let n = notes(&v);
    for part in [
        "Keycloak does not mark its access tokens as at+jwt, so with mcp.oidc.require_at_jwt on every token will be refused.",
        "it does not list these advertised scopes: simmer:write.",
        "Keycloak puts the groups into the access token only with a \"Group Membership\" mapper",
        "This test reads the provider's documents and sees no token",
    ] {
        assert!(n.iter().any(|x| x.contains(part)), "{part}: {v}");
    }
    // no guess from the document, and no offline_access note for Keycloak
    assert!(!n.iter().any(|x| x.contains("group scopes the provider offers") || x.contains("offline_access")), "{v}");
}

#[tokio::test]
async fn with_authentik_the_test_asks_for_the_client_id_and_a_signing_key() {
    let p = MockProvider::start().await;
    let dir = tempfile::tempdir().unwrap();
    // the mock publishes an RSA key; only ES256 is allowed, as with no signing key chosen
    let settings = OidcSettings { provider: Some(simmer::oidc::providers::Provider::Authentik), allowed_algs: vec!["ES256".into()], ..p.settings(RESOURCE) };
    let svc = service(dir.path(), settings, None);
    let v = press(&svc).await;
    assert_eq!((&v["ok"], &check(&v, "keys")["ok"], &v["provider"]), (&json!(false), &json!(false), &json!("authentik")), "{v}");
    let n = notes(&v);
    assert!(n.iter().any(|x| x.contains("every token will be refused as \"wrong audience\" until the Client ID is entered in mcp.oidc.audience")), "{v}");
    assert!(n.iter().any(|x| x.contains("choose a signing key on the OAuth2 provider")), "{v}");
}

#[tokio::test]
async fn the_test_works_while_oidc_is_off() {
    let p = MockProvider::start().await;
    let dir = tempfile::tempdir().unwrap();
    let svc = service(dir.path(), OidcSettings { enabled: false, ..p.settings(RESOURCE) }, None);
    let v = press(&svc).await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(ids(&v), ["settings", "discovery", "issuer", "keys", "resource"]);
    assert!(v["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("mcp.oidc.enabled = false")), "{v}");
    assert_eq!(p.discovery_fetches(), 1);
}

// ----- setup, a settings change and the settings page's state -----------------------------------

const PASSWORD: &str = "correct horse battery";

/// One server is opened at a time: the tests share process-wide caches of the service.
static OPEN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type Who = Vec<(String, String)>;

/// A server set up over the setup API with these variables, its setup answer, the
/// administrator's session and the data directory.
struct Server {
    dir: tempfile::TempDir,
    app: Router,
    admin: Who,
    finished: Value,
    _one: tokio::sync::MutexGuard<'static, ()>,
}

impl Server {
    async fn new(pairs: &[(&str, &str)], set: Value) -> Self {
        let one = OPEN.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let opts = Options { data_dir: Some(dir.path().join("data")), config: None };
        let env: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let shell = Shell::new();
        let state = shell.enter_setup(opts, env).unwrap();
        let app = shell.router();
        let code = state.code().unwrap();
        let (s, _, finished) = call(&app, "POST", "/api/setup/finish", &[("x-setup-code", &code)], json!({ "admin_password": PASSWORD, "set": set })).await;
        assert_eq!(s, 200, "setup: {finished}");
        let (s, h, v) = call(&app, "POST", "/api/login", &[], json!({ "uid": "admin", "password": PASSWORD })).await;
        assert_eq!(s, 200, "{v}");
        let cookie = h.get("set-cookie").unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
        let admin = vec![("cookie".into(), cookie), ("x-csrf-token".into(), v["csrf"].as_str().unwrap().to_string())];
        Self { dir, app, admin, finished, _one: one }
    }

    fn token_file(&self) -> std::path::PathBuf {
        token_path(&self.dir.path().join("data"))
    }

    async fn as_admin(&self, method: &str, uri: &str, body: Value) -> Value {
        let headers: Vec<(&str, &str)> = self.admin.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let (s, _, v) = call(&self.app, method, uri, &headers, body).await;
        assert_eq!(s, 200, "{method} {uri}: {v}");
        v
    }
}

async fn call(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app.clone().oneshot(b.body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) }).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// `[mcp.oidc]` on, as variables; `shared`: the value of `mcp.oidc.shared_token`.
fn oidc_vars(shared: &'static str) -> Vec<(&'static str, &'static str)> {
    vec![
        ("SIMMER_MCP_OIDC_ENABLED", "true"),
        ("SIMMER_MCP_OIDC_ISSUER", ISSUER),
        ("SIMMER_MCP_OIDC_AUDIENCE", RESOURCE),
        ("SIMMER_MCP_OIDC_RESOURCE", RESOURCE),
        ("SIMMER_MCP_OIDC_SCOPE_READ", "simmer:read"),
        ("SIMMER_MCP_OIDC_SCOPE_WRITE", "simmer:write"),
        ("SIMMER_MCP_OIDC_SHARED_TOKEN", shared),
    ]
}

/// `state.mcp.oidc` of the settings page for [`oidc_vars`]: only the advertised scopes follow the mode.
fn expected_state(shared: bool, scopes: &[&str]) -> Value {
    json!({
        "enabled": true, "issuer": ISSUER, "resource": RESOURCE, "audience": [RESOURCE],
        "scope_read": "simmer:read", "scope_write": "simmer:write", "scopes_advertised": scopes,
        "groups_claim": null, "group_read": "simmer-reader", "group_write": "simmer-writer", "username_claim": null,
        "allowed_clients": [], "require_at_jwt": false, "require_https": true, "allow_insecure_provider": false,
        "shared_token": shared,
        "provider": null, "providers": providers(),
    })
}

/// `state.mcp.oidc.providers`: the table, the same whatever is set.
fn providers() -> Value {
    OidcSettings::default().state_json(McpMode::ReadWrite)["providers"].clone()
}

#[tokio::test]
async fn no_token_is_generated_at_the_end_of_setup_while_the_shared_token_is_off() {
    let s = Server::new(&oidc_vars("false"), json!({ "mcp.mode": "read-only" })).await;
    assert_eq!(s.finished["mcp"], json!({ "mode": "read-only", "token_generated": false }));
    assert!(!s.token_file().exists());
    let me = s.as_admin("GET", "/api/me", Value::Null).await;
    assert_eq!(me["mcp"], json!({ "mode": "read-only", "token": false, "connect": true, "oidc": true }));
    let v = s.as_admin("GET", "/api/settings", Value::Null).await;
    assert_eq!(v["state"]["mcp"]["token_set"], false);
    assert_eq!(v["state"]["mcp"]["oidc"], expected_state(false, &["simmer:read"]));
}

#[tokio::test]
async fn setup_generates_a_token_as_before_while_the_shared_token_is_on() {
    let s = Server::new(&oidc_vars("true"), json!({ "mcp.mode": "read-only" })).await;
    assert_eq!(s.finished["mcp"], json!({ "mode": "read-only", "token_generated": true }));
    assert!(s.token_file().exists());
    let me = s.as_admin("GET", "/api/me", Value::Null).await;
    assert_eq!(me["mcp"], json!({ "mode": "read-only", "token": true, "connect": true, "oidc": true }));
}

#[tokio::test]
async fn a_settings_change_generates_no_token_while_the_shared_token_is_off_and_keeps_the_oidc_state() {
    let s = Server::new(&oidc_vars("false"), json!({})).await;
    assert_eq!(s.as_admin("GET", "/api/settings", Value::Null).await["state"]["mcp"]["oidc"], expected_state(false, &["simmer:read"]), "mcp.mode is off");
    let v = s.as_admin("PUT", "/api/settings", json!({ "set": { "mcp.mode": "read-only" } })).await;
    assert_eq!(v["mcp_token_generated"], false, "{v}");
    assert!(!s.token_file().exists());
    assert_eq!(v["state"]["mcp"]["token_set"], false);
    assert_eq!(v["state"]["mcp"]["oidc"], expected_state(false, &["simmer:read"]));
    // another mode: the sign-in settings (given by variables here) stay; the advertised scopes follow
    let v = s.as_admin("PUT", "/api/settings", json!({ "set": { "mcp.mode": "read-write" } })).await;
    assert_eq!(v["mcp_token_generated"], false, "{v}");
    assert_eq!(v["state"]["mcp"]["oidc"], expected_state(false, &["simmer:read", "simmer:write"]));
    assert_eq!(s.as_admin("GET", "/api/settings", Value::Null).await["state"]["mcp"]["oidc"], expected_state(false, &["simmer:read", "simmer:write"]));
}

#[tokio::test]
async fn a_settings_change_generates_a_token_as_before_while_the_shared_token_is_on() {
    let s = Server::new(&oidc_vars("true"), json!({})).await;
    let v = s.as_admin("PUT", "/api/settings", json!({ "set": { "mcp.mode": "read-write" } })).await;
    assert_eq!(v["mcp_token_generated"], true, "{v}");
    assert!(s.token_file().exists());
    assert_eq!(v["state"]["mcp"]["token_set"], true);
    assert_eq!(v["state"]["mcp"]["oidc"], expected_state(true, &["simmer:read", "simmer:write"]));
}

// ----- the sign-in settings changed on the settings page ------------------------------------------

impl Server {
    /// A request as the administrator, whatever its status.
    async fn admin_call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let headers: Vec<(&str, &str)> = self.admin.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let (s, _, v) = call(&self.app, method, uri, &headers, body).await;
        (s, v)
    }

    fn config_text(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("data/config.toml")).unwrap()
    }

    /// `tools/list` on `/mcp` with this bearer value: the status.
    async fn mcp_status(&self, token: &str) -> StatusCode {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
        let req = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("host", "localhost")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))
            .unwrap();
        self.app.clone().oneshot(req).await.unwrap().status()
    }

    async fn metadata_status(&self) -> StatusCode {
        let req = Request::builder().uri("/.well-known/oauth-protected-resource/mcp").header("host", "localhost").body(Body::empty()).unwrap();
        self.app.clone().oneshot(req).await.unwrap().status()
    }
}

/// The live sign-in settings for the mock provider `p`; `mcp.oidc.audience` is left to its default.
fn sign_in(p: &MockProvider) -> Value {
    json!({
        "mcp.oidc.enabled": true,
        "mcp.oidc.issuer": p.issuer(),
        "mcp.oidc.resource": RESOURCE,
        "mcp.oidc.scope_read": "simmer:read",
        "mcp.oidc.scope_write": "simmer:write",
    })
}

#[tokio::test]
async fn the_settings_page_shows_the_live_sign_in_settings() {
    let s = Server::new(&[("SIMMER_MCP_OIDC_GROUPS_CLAIM", "roles")], json!({})).await;
    let v = s.as_admin("GET", "/api/settings", Value::Null).await;
    let g = &v["groups"]["mcp_oidc"];
    assert_eq!((&g["title"], &g["applies"]), (&json!("Sign in with an OIDC provider"), &json!("live")), "{g}");
    let keys: Vec<&str> = g["fields"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys.len(), 15, "{keys:?}");
    for k in ["mcp.oidc.enabled", "mcp.oidc.provider", "mcp.oidc.issuer", "mcp.oidc.audience", "mcp.oidc.tls_ca", "mcp.oidc.shared_token"] {
        assert_eq!((&g["fields"][k]["editable"], &g["fields"][k]["applies"]), (&json!(true), &json!("live")), "{k}");
    }
    let f = &g["fields"]["mcp.oidc.groups_claim"];
    assert_eq!((&f["fixed"], &f["editable"], &f["value"]), (&json!(true), &json!(false), &json!("roles")), "{f}");
    // the restart-only ones are among the other settings
    let f = &v["other"]["mcp.oidc.allowed_algs"];
    assert_eq!((&f["editable"], &f["applies"]), (&json!(false), &json!("restart")), "{f}");
}

#[tokio::test]
async fn switching_sign_in_on_and_off_applies_with_the_next_request() {
    let p = MockProvider::start().await;
    let s = Server::new(&[], json!({ "mcp.mode": "read-write" })).await;
    let token = p.token(json!({}));
    assert_eq!(s.mcp_status(&token).await, StatusCode::UNAUTHORIZED);
    assert_eq!(s.metadata_status().await, StatusCode::NOT_FOUND);

    let v = s.as_admin("PUT", "/api/settings", json!({ "set": sign_in(&p) })).await;
    let o = &v["state"]["mcp"]["oidc"];
    assert_eq!((&o["enabled"], &o["issuer"], &o["resource"]), (&json!(true), &json!(p.issuer()), &json!(RESOURCE)), "{o}");
    assert_eq!(o["audience"], json!([RESOURCE]), "the audience defaults to the address of /mcp: {o}");
    assert_eq!(s.mcp_status(&token).await, StatusCode::OK);
    assert_eq!(s.metadata_status().await, StatusCode::OK);
    let me = s.as_admin("GET", "/api/me", Value::Null).await;
    assert_eq!(me["mcp"]["oidc"], true, "{me}");
    let c = s.as_admin("GET", "/api/mcp/connection", Value::Null).await;
    assert_eq!((&c["url"], &c["oidc"]["enabled"]), (&json!(RESOURCE), &json!(true)), "{c}");

    let v = s.as_admin("PUT", "/api/settings", json!({ "set": { "mcp.oidc.enabled": false } })).await;
    assert_eq!(v["state"]["mcp"]["oidc"]["enabled"], false);
    assert_eq!(s.mcp_status(&token).await, StatusCode::UNAUTHORIZED);
    assert_eq!(s.metadata_status().await, StatusCode::NOT_FOUND);
    assert_eq!(s.as_admin("GET", "/api/me", Value::Null).await["mcp"]["oidc"], false);
}

#[tokio::test]
async fn another_issuer_takes_over_without_the_old_keys() {
    let (a, b) = (MockProvider::start().await, MockProvider::start().await);
    // the second provider signs with another key
    b.set_keys(&[common::oidc::TestKey::RsaB], common::oidc::TestKey::RsaB);
    let s = Server::new(&[], json!({ "mcp.mode": "read-only" })).await;
    s.as_admin("PUT", "/api/settings", json!({ "set": sign_in(&a) })).await;
    let (ta, tb) = (a.token(json!({})), b.token(json!({})));
    assert_eq!(s.mcp_status(&ta).await, StatusCode::OK);
    assert_eq!(s.mcp_status(&tb).await, StatusCode::UNAUTHORIZED);

    s.as_admin("PUT", "/api/settings", json!({ "set": { "mcp.oidc.issuer": b.issuer() } })).await;
    assert_eq!(s.mcp_status(&ta).await, StatusCode::UNAUTHORIZED, "the old provider's tokens fail");
    assert_eq!(s.mcp_status(&tb).await, StatusCode::OK, "the new provider's pass");
    assert_eq!(b.key_fetches(), 1, "the new validator fetched the new provider's keys at once");
}

#[tokio::test]
async fn an_incomplete_sign_in_is_refused_and_nothing_is_written() {
    let s = Server::new(&[], json!({})).await;
    let before = s.config_text();
    let (st, v) = s.admin_call("PUT", "/api/settings", json!({ "set": { "mcp.oidc.enabled": true, "mcp.oidc.scope_read": "simmer:read" } })).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "invalid_settings"), "{v}");
    let named: Vec<&str> = v["error"]["settings"].as_array().unwrap_or_else(|| panic!("{v}")).iter().map(|k| k.as_str().unwrap()).collect();
    assert!(named.contains(&"mcp.oidc.enabled") && named.contains(&"mcp.oidc.issuer"), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("mcp.oidc.issuer is not set"), "{v}");
    assert_eq!(s.config_text(), before);
    assert_eq!(s.as_admin("GET", "/api/settings", Value::Null).await["state"]["mcp"]["oidc"]["enabled"], false);

    // the Test call answers such a change as the PUT does
    let (st2, v2) = s.admin_call("POST", "/api/settings/test/oidc", json!({ "set": { "mcp.oidc.enabled": true, "mcp.oidc.scope_read": "simmer:read" } })).await;
    assert_eq!((st2, &v2), (st, &v));
}

#[tokio::test]
async fn the_restart_only_sign_in_settings_are_not_changed_here() {
    let s = Server::new(&[], json!({})).await;
    for (key, value) in [("mcp.oidc.allowed_algs", json!(["RS256"])), ("mcp.oidc.require_https", json!(false)), ("mcp.oidc.jwks_url", json!("https://idp.example.org/k"))] {
        let (st, v) = s.admin_call("PUT", "/api/settings", json!({ "set": { key: value } })).await;
        assert_eq!((st, code(&v), &v["error"]["setting"]), (StatusCode::CONFLICT, "setting_not_editable", &json!(key)), "{v}");
        let (st, v) = s.admin_call("POST", "/api/settings/test/oidc", json!({ "set": { key: value } })).await;
        assert_eq!((st, code(&v)), (StatusCode::CONFLICT, "setting_not_editable"), "{v}");
    }
}

#[tokio::test]
async fn switching_the_shared_token_off_warns_and_shows_at_once() {
    let p = MockProvider::start().await;
    let s = Server::new(&[], json!({ "mcp.mode": "read-write" })).await;
    let shared = std::fs::read_to_string(s.token_file()).unwrap().trim().to_string();
    assert_eq!(s.mcp_status(&shared).await, StatusCode::OK);
    // sign-in on, the shared token kept: no warning about it
    let v = s.as_admin("PUT", "/api/settings", json!({ "set": sign_in(&p) })).await;
    assert!(!v["warnings"].to_string().contains("must sign in"), "{v}");
    assert_eq!(s.as_admin("GET", "/api/mcp/connection", Value::Null).await["token"], json!(shared));

    let v = s.as_admin("PUT", "/api/settings", json!({ "set": { "mcp.oidc.shared_token": false } })).await;
    let warnings: Vec<&str> = v["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    assert!(
        warnings.contains(&"The shared access token no longer opens /mcp (mcp.oidc.enabled is on and mcp.oidc.shared_token is off): assistants that connect with it stop working now and must sign in with the OIDC provider"),
        "{warnings:?}"
    );
    assert_eq!(s.mcp_status(&shared).await, StatusCode::UNAUTHORIZED);
    let c = s.as_admin("GET", "/api/mcp/connection", Value::Null).await;
    assert_eq!((&c["token"], &c["oidc"]["shared_token"]), (&Value::Null, &json!(false)), "{c}");
    assert_eq!(s.as_admin("GET", "/api/me", Value::Null).await["mcp"]["token"], false);
    let (st, v) = s.admin_call("POST", "/api/mcp/token/replace", Value::Null).await;
    assert_eq!((st, code(&v)), (StatusCode::CONFLICT, "conflict"), "{v}");
    // a change that leaves it off says nothing more
    let v = s.as_admin("PUT", "/api/settings", json!({ "set": { "mcp.oidc.scope_read": "simmer:read" } })).await;
    assert!(!v["warnings"].to_string().contains("must sign in"), "{v}");
    // back on: the stored token works again
    s.as_admin("PUT", "/api/settings", json!({ "set": { "mcp.oidc.shared_token": true } })).await;
    assert_eq!(s.mcp_status(&shared).await, StatusCode::OK);
}

#[tokio::test]
async fn the_test_tries_unsaved_values_and_writes_nothing() {
    let p = MockProvider::start().await;
    let s = Server::new(&[], json!({})).await;
    let before = s.config_text();
    // the saved settings name no provider; the form's values do, sign-in still off
    let mut set = sign_in(&p);
    set["mcp.oidc.enabled"] = json!(false);
    let v = s.as_admin("POST", "/api/settings/test/oidc", json!({ "set": set })).await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(ids(&v), ["settings", "discovery", "issuer", "keys", "resource"]);
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (1, 1));
    assert_eq!(s.config_text(), before, "nothing is written");
    let o = &s.as_admin("GET", "/api/settings", Value::Null).await["state"]["mcp"]["oidc"];
    assert_eq!((&o["issuer"], &o["enabled"]), (&Value::Null, &json!(false)), "nothing is applied: {o}");

    // a second press within 10 seconds waits, with the settings in use or other values
    for body in [json!({}), json!({ "set": set })] {
        let again = s.as_admin("POST", "/api/settings/test/oidc", body).await;
        assert_eq!((&again["ok"], ids(&again)), (&json!(false), vec!["wait"]), "{again}");
    }
    // also after a change of the sign-in settings, which builds a new validator
    s.as_admin("PUT", "/api/settings", json!({ "set": { "mcp.oidc.issuer": p.issuer() } })).await;
    let again = s.as_admin("POST", "/api/settings/test/oidc", json!({})).await;
    assert_eq!(ids(&again), ["wait"], "{again}");
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (1, 1));
}

#[tokio::test]
async fn the_test_of_unsaved_values_fails_on_an_unreachable_provider() {
    let p = MockProvider::start().await;
    let s = Server::new(&[], json!({})).await;
    let set = sign_in(&p);
    p.stop();
    let v = s.as_admin("POST", "/api/settings/test/oidc", json!({ "set": set })).await;
    assert_eq!((&v["ok"], &check(&v, "discovery")["ok"]), (&json!(false), &json!(false)), "{v}");
    assert_eq!(check(&v, "settings")["ok"], true, "{v}");
}

#[tokio::test]
async fn the_provider_is_saved_shown_and_sets_the_default_scopes() {
    let p = MockProvider::start().await;
    let s = Server::new(&[], json!({ "mcp.mode": "read-write" })).await;
    let mut set = sign_in(&p);
    set["mcp.oidc.provider"] = json!("Pocket-ID");
    let v = s.as_admin("PUT", "/api/settings", json!({ "set": set })).await;
    let o = &v["state"]["mcp"]["oidc"];
    assert_eq!(o["provider"], "pocket-id", "{o}");
    assert_eq!(o["scopes_advertised"], json!(["simmer:read", "simmer:write", "offline_access", "groups", "profile"]), "{o}");
    assert_eq!(o["providers"], providers());
    assert!(s.config_text().contains("provider = \"Pocket-ID\""), "{}", s.config_text());
    // the metadata document tells clients the same scopes
    let (_, _, doc) = call(&s.app, "GET", "/.well-known/oauth-protected-resource/mcp", &[], Value::Null).await;
    assert_eq!(doc["scopes_supported"], o["scopes_advertised"], "{doc}");

    // another value is refused, with the four named
    let before = s.config_text();
    let (st, v) = s.admin_call("PUT", "/api/settings", json!({ "set": { "mcp.oidc.provider": "zitadel" } })).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "invalid_settings"), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("is not one of authelia, authentik, keycloak, pocket-id"), "{v}");
    assert_eq!(v["error"]["setting"], "mcp.oidc.provider", "{v}");
    assert_eq!(s.config_text(), before);
}

#[tokio::test]
async fn the_test_of_unsaved_values_uses_their_provider() {
    let p = MockProvider::start().await;
    let s = Server::new(&[], json!({})).await;
    let mut set = sign_in(&p);
    set["mcp.oidc.provider"] = json!("authentik");
    let v = s.as_admin("POST", "/api/settings/test/oidc", json!({ "set": set })).await;
    assert_eq!(v["provider"], "authentik", "{v}");
    assert!(notes(&v).iter().any(|x| x.contains("until the Client ID is entered")), "{v}");
}

#[tokio::test]
async fn an_empty_test_tries_the_settings_in_use() {
    let s = Server::new(&[], json!({})).await;
    let v = s.as_admin("POST", "/api/settings/test/oidc", json!({})).await;
    assert_eq!((&v["ok"], &check(&v, "settings")["ok"]), (&json!(false), &json!(false)), "{v}");
    assert!(check(&v, "settings")["message"].as_str().unwrap().contains("mcp.oidc.issuer is not set"), "{v}");
}
