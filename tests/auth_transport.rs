//! Router-level tests of the transport rules: client address / rate limit, HTTPS-only login,
//! Origin checks, session revocation, authorization re-check, and import boundaries.
//!
//! LDAP is replaced by `ldap::fake::FakeDirectory` and the session epochs by
//! `auth::MemEpochStore`, so no directory or database is needed (the Postgres pool is lazy
//! and never connects), except `pg_epoch_store_*` which uses TEST_DATABASE_URL and skips
//! when it is unset.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use simmer::auth::{self, AuthState, MemEpochStore};
use simmer::config::{Config, IpNet, SecurityConfig};
use simmer::ldap::AuthzPolicy;
use simmer::ldap::fake::FakeDirectory;
use simmer::routes;
use simmer::service::AppService;
use serde_json::{Value, json};
use tower::ServiceExt;

const GROUP: &str = "cn=recipes,ou=groups,dc=example,dc=org";
const ORIGIN: &str = "https://recipes.example";

struct Env {
    app: Router,
    dir: Arc<FakeDirectory>,
    clock: Arc<AtomicU64>,
}

fn env_with(sec: SecurityConfig, policy: AuthzPolicy) -> Env {
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(url).unwrap().into();
    let mut cfg = Config::for_tests(url);
    cfg.security = sec;
    let mut svc = AppService::from_parts(pool, cfg);
    let dir = Arc::new(FakeDirectory::new());
    for u in ["alex", "sam", "backup"] {
        dir.add_user(u, "pw");
    }
    dir.add_member(GROUP, "alex");
    dir.add_member(GROUP, "sam");
    let clock = Arc::new(AtomicU64::new(1_000_000));
    let c = clock.clone();
    svc.auth = Arc::new(
        AuthState::with_parts(policy, 900, dir.clone(), Arc::new(MemEpochStore::new(4242))).with_clock(move || c.load(Ordering::SeqCst)),
    );
    Env { app: routes::app(svc), dir, clock }
}

fn env() -> Env {
    env_with(SecurityConfig::default(), AuthzPolicy::default())
}

fn nets(v: &[&str]) -> Vec<IpNet> {
    v.iter().map(|s| IpNet::parse(s).unwrap()).collect()
}

struct Call<'a> {
    method: &'a str,
    uri: &'a str,
    peer: Option<&'a str>,
    headers: Vec<(&'a str, String)>,
    body: Value,
}

fn call<'a>(method: &'a str, uri: &'a str) -> Call<'a> {
    Call { method, uri, peer: Some("192.168.1.20:50000"), headers: vec![], body: json!({}) }
}

impl<'a> Call<'a> {
    fn peer(mut self, p: &'a str) -> Self {
        self.peer = Some(p);
        self
    }
    fn h(mut self, k: &'a str, v: impl Into<String>) -> Self {
        self.headers.push((k, v.into()));
        self
    }
    fn body(mut self, b: Value) -> Self {
        self.body = b;
        self
    }
    fn session(self, s: &Sess) -> Self {
        self.h("cookie", s.cookie.clone()).h(auth::CSRF_HEADER, s.csrf.clone())
    }
    async fn send(self, app: &Router) -> (StatusCode, Value, Vec<String>) {
        let mut b = Request::builder().method(self.method).uri(self.uri).header("content-type", "application/json");
        for (k, v) in &self.headers {
            b = b.header(*k, v);
        }
        let mut req = b.body(Body::from(self.body.to_string())).unwrap();
        if let Some(p) = self.peer {
            req.extensions_mut().insert(ConnectInfo(p.parse::<SocketAddr>().unwrap()));
        }
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let cookies = resp.headers().get_all("set-cookie").iter().map(|v| v.to_str().unwrap().to_string()).collect();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v, cookies)
    }
}

struct Sess {
    cookie: String,
    csrf: String,
}

async fn login(app: &Router, uid: &str) -> Sess {
    let (st, v, cookies) = call("POST", "/api/login").body(json!({ "uid": uid, "password": "pw" })).send(app).await;
    assert_eq!(st, StatusCode::OK, "login {uid}: {v}");
    let cookie = cookies[0].split(';').next().unwrap().to_string();
    Sess { cookie, csrf: v["csrf"].as_str().unwrap().to_string() }
}

async fn me(app: &Router, s: &Sess) -> Value {
    call("GET", "/api/me").h("cookie", s.cookie.clone()).send(app).await.1
}

async fn bad_login(app: &Router, peer: &str, xff: Option<&str>) -> StatusCode {
    let mut c = call("POST", "/api/login").peer(peer).body(json!({ "uid": "alex", "password": "wrong" }));
    if let Some(x) = xff {
        c = c.h("x-forwarded-for", x);
    }
    c.send(app).await.0
}

// ----- rate limit keyed on the derived client address --------------------------------------

#[tokio::test]
async fn rate_limit_without_proxy_ignores_forwarded_for() {
    let e = env();
    for i in 0..8 {
        let st = bad_login(&e.app, "192.168.1.5:4000", Some(&format!("10.9.9.{i}"))).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    // rotating a forged X-Forwarded-For does not get a fresh bucket
    assert_eq!(bad_login(&e.app, "192.168.1.5:4001", Some("10.9.9.200")).await, StatusCode::TOO_MANY_REQUESTS);
    // another real client is unaffected
    assert_eq!(bad_login(&e.app, "192.168.1.6:4000", None).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn rate_limit_trusted_proxy_uses_forwarded_for() {
    let e = env_with(SecurityConfig { trusted_proxies: nets(&["127.0.0.1"]), ..Default::default() }, AuthzPolicy::default());
    for _ in 0..8 {
        assert_eq!(bad_login(&e.app, "127.0.0.1:9000", Some("192.168.1.20")).await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(bad_login(&e.app, "127.0.0.1:9000", Some("192.168.1.20")).await, StatusCode::TOO_MANY_REQUESTS);
    // a different client behind the same proxy has its own bucket (not "everyone is the proxy")
    assert_eq!(bad_login(&e.app, "127.0.0.1:9000", Some("192.168.1.21")).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn rate_limit_multiple_hops_uses_rightmost_untrusted() {
    let e = env_with(SecurityConfig { trusted_proxies: nets(&["127.0.0.1", "10.0.0.0/8"]), ..Default::default() }, AuthzPolicy::default());
    for i in 0..8 {
        // left-most entry is attacker-controlled and changes every time
        let xff = format!("6.6.6.{i}, 192.168.1.20, 10.0.0.5");
        assert_eq!(bad_login(&e.app, "127.0.0.1:1", Some(&xff)).await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(bad_login(&e.app, "127.0.0.1:1", Some("6.6.6.99, 192.168.1.20, 10.0.0.5")).await, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn rate_limit_per_address_across_usernames() {
    let e = env();
    for i in 0..30 {
        let st = call("POST", "/api/login").peer("192.168.1.7:1").body(json!({ "uid": format!("user{i}"), "password": "x" })).send(&e.app).await.0;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    let st = call("POST", "/api/login").peer("192.168.1.7:1").body(json!({ "uid": "fresh", "password": "x" })).send(&e.app).await.0;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
}

// ----- HTTPS-only login ---------------------------------------------------------------------

fn https_sec() -> SecurityConfig {
    SecurityConfig {
        public_origin: Some(ORIGIN.into()),
        cookie_secure: true,
        trusted_proxies: nets(&["127.0.0.1"]),
        require_https_login: true,
        ..Default::default()
    }
}

#[tokio::test]
async fn https_login_refused_before_the_password_reaches_ldap() {
    let e = env_with(https_sec(), AuthzPolicy::default());
    let body = json!({ "uid": "alex", "password": "pw" });
    // direct plain-HTTP request (even if it claims https)
    let (st, v, _) = call("POST", "/api/login").peer("192.168.1.20:1").h("x-forwarded-proto", "https").body(body.clone()).send(&e.app).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(v["error"]["message"].as_str().unwrap().contains("only accepted over HTTPS"), "{v}");
    // through the proxy but plain HTTP
    let st = call("POST", "/api/login").peer("127.0.0.1:1").h("x-forwarded-proto", "http").body(body.clone()).send(&e.app).await.0;
    assert_eq!(st, StatusCode::FORBIDDEN);
    // no peer information at all
    let mut c = call("POST", "/api/login").body(body.clone());
    c.peer = None;
    assert_eq!(c.send(&e.app).await.0, StatusCode::FORBIDDEN);
    assert_eq!(e.dir.calls(), 0, "the directory was never asked");

    // through the proxy over HTTPS: works, cookie is Secure
    let (st, v, cookies) = call("POST", "/api/login")
        .peer("127.0.0.1:1")
        .h("x-forwarded-proto", "https")
        .h("x-forwarded-for", "192.168.1.20")
        .h("origin", ORIGIN)
        .body(body.clone())
        .send(&e.app)
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(cookies[0].contains("; Secure") && cookies[0].contains("HttpOnly") && cookies[0].contains("SameSite=Strict"));

    // foreign Origin on login is refused
    let st = call("POST", "/api/login")
        .peer("127.0.0.1:1")
        .h("x-forwarded-proto", "https")
        .h("origin", "https://evil.example")
        .body(body)
        .send(&e.app)
        .await
        .0;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

// ----- Origin check on cookie-authenticated writes -------------------------------------------

#[tokio::test]
async fn origin_is_checked_on_cookie_writes_when_public_origin_is_set() {
    let sec = SecurityConfig { public_origin: Some(ORIGIN.into()), ..Default::default() };
    let e = env_with(sec, AuthzPolicy { admin_users: vec!["alex".into()], ..Default::default() });
    let s = login(&e.app, "alex").await;
    let (st, v, _) = call("POST", "/api/sessions/revoke").session(&s).body(json!({ "uid": "sam" })).send(&e.app).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "no Origin/Referer");
    assert!(v["error"]["message"].as_str().unwrap().contains("PUBLIC_ORIGIN"), "{v}");
    let st = call("POST", "/api/sessions/revoke").session(&s).h("origin", "https://evil.example").body(json!({ "uid": "sam" })).send(&e.app).await.0;
    assert_eq!(st, StatusCode::FORBIDDEN, "foreign Origin");
    let (st, v, _) = call("POST", "/api/sessions/revoke").session(&s).h("origin", ORIGIN).body(json!({ "uid": "sam" })).send(&e.app).await;
    assert_eq!(st, StatusCode::OK, "matching Origin: {v}");
    let st = call("POST", "/api/sessions/revoke").session(&s).h("referer", format!("{ORIGIN}/#/new")).body(json!({ "uid": "sam" })).send(&e.app).await.0;
    assert_eq!(st, StatusCode::OK, "matching Referer");
    // the access token is for /mcp only: on the web API it is not a credential
    let st = call("POST", "/api/sessions/revoke").h("authorization", "Bearer test-token").h("origin", ORIGIN).body(json!({ "uid": "sam" })).send(&e.app).await.0;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn without_public_origin_csrf_token_alone_is_enough() {
    let e = env_with(SecurityConfig::default(), AuthzPolicy { admin_users: vec!["alex".into()], ..Default::default() });
    let s = login(&e.app, "alex").await;
    let st = call("POST", "/api/sessions/revoke").session(&s).body(json!({ "uid": "sam" })).send(&e.app).await.0;
    assert_eq!(st, StatusCode::OK);
    let st = call("POST", "/api/sessions/revoke").h("cookie", s.cookie.clone()).body(json!({ "uid": "sam" })).send(&e.app).await.0;
    assert_eq!(st, StatusCode::FORBIDDEN, "cookie without CSRF");
}

// ----- revocation -------------------------------------------------------------------------------

#[tokio::test]
async fn revoke_endpoints_need_an_admin_and_the_token_is_no_credential() {
    let e = env_with(SecurityConfig::default(), AuthzPolicy { admin_users: vec!["alex".into()], ..Default::default() });
    let admin = login(&e.app, "alex").await;
    let user = login(&e.app, "sam").await;
    assert_eq!(me(&e.app, &admin).await["admin"], true);
    assert_eq!(me(&e.app, &user).await["admin"], false);

    let (st, v, _) = call("POST", "/api/sessions/revoke").session(&user).body(json!({ "uid": "alex" })).send(&e.app).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(call("POST", "/api/sessions/revoke-all").session(&user).send(&e.app).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call("POST", "/api/sessions/revoke-all").send(&e.app).await.0, StatusCode::UNAUTHORIZED, "anonymous");
    assert_eq!(me(&e.app, &admin).await["uid"], "alex", "failed attempts changed nothing");

    // admin revokes sam
    assert_eq!(call("POST", "/api/sessions/revoke").session(&admin).body(json!({ "uid": "Sam" })).send(&e.app).await.0, StatusCode::OK);
    assert_eq!(me(&e.app, &user).await["uid"], Value::Null);
    let st = call("POST", "/api/sessions/revoke-all").session(&user).send(&e.app).await.0;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "revoked cookie no longer authenticates writes");

    // the access token is for /mcp only: it revokes nothing, and the answer says why
    let (st, v, _) = call("POST", "/api/sessions/revoke-all").h("authorization", "Bearer test-token").send(&e.app).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(v["error"]["message"].as_str().unwrap().contains("The access token is for /mcp only"), "{v}");
    assert_eq!(me(&e.app, &admin).await["uid"], "alex");
    // the administrator revokes everyone
    assert_eq!(call("POST", "/api/sessions/revoke-all").session(&admin).send(&e.app).await.0, StatusCode::OK);
    assert_eq!(me(&e.app, &admin).await["uid"], Value::Null);
    // logging in again works
    let again = login(&e.app, "alex").await;
    assert_eq!(me(&e.app, &again).await["uid"], "alex");
    // wrong bearer
    assert_eq!(call("POST", "/api/sessions/revoke-all").h("authorization", "Bearer test-tokem").send(&e.app).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn mcp_connection_details_need_an_admin() {
    let e = env_with(SecurityConfig::default(), AuthzPolicy { admin_users: vec!["alex".into()], ..Default::default() });
    let admin = login(&e.app, "alex").await;
    let user = login(&e.app, "sam").await;
    // a GET, but not an open one: the answer carries the bearer token
    assert_eq!(call("GET", "/api/mcp/connection").send(&e.app).await.0, StatusCode::UNAUTHORIZED, "anonymous");
    assert_eq!(call("GET", "/api/mcp/connection").session(&user).send(&e.app).await.0, StatusCode::FORBIDDEN, "not an admin");
    let (st, v, _) = call("GET", "/api/mcp/connection").session(&admin).h("host", "simmer.local:8080").send(&e.app).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["url"], "http://simmer.local:8080/mcp", "no PUBLIC_ORIGIN: the address the request came in on");
    assert_eq!(v["token"], "test-token");
    // the token itself is not a way in (it is for /mcp only)
    let (st, v, _) = call("GET", "/api/mcp/connection").h("authorization", "Bearer test-token").h("host", "x").send(&e.app).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{v}");
    assert!(!v.to_string().contains("test-token"), "{v}");

    // with PUBLIC_ORIGIN the address is the public one
    let sec = SecurityConfig { public_origin: Some(ORIGIN.into()), ..SecurityConfig::default() };
    let e = env_with(sec, AuthzPolicy { admin_users: vec!["alex".into()], ..Default::default() });
    let admin = login(&e.app, "alex").await;
    let (st, v, _) = call("GET", "/api/mcp/connection").session(&admin).h("host", "recipes.example").send(&e.app).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["url"], format!("{ORIGIN}/mcp"));
}

#[tokio::test]
async fn logout_revokes_own_sessions_everywhere() {
    let e = env();
    let phone = login(&e.app, "alex").await;
    let laptop = login(&e.app, "alex").await;
    let other = login(&e.app, "sam").await;
    // cross-site style logout (cookie, no CSRF) is refused
    assert_eq!(call("POST", "/api/logout").h("cookie", phone.cookie.clone()).send(&e.app).await.0, StatusCode::FORBIDDEN);
    let (st, v, cookies) = call("POST", "/api/logout").session(&phone).send(&e.app).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["sessions_revoked"], true);
    assert!(cookies[0].contains("Max-Age=0"));
    assert_eq!(me(&e.app, &phone).await["uid"], Value::Null);
    assert_eq!(me(&e.app, &laptop).await["uid"], Value::Null, "per-user epoch ends every device");
    assert_eq!(me(&e.app, &other).await["uid"], "sam");
    // logging out without a session just clears the cookie
    assert_eq!(call("POST", "/api/logout").send(&e.app).await.0, StatusCode::OK);
}

#[tokio::test]
async fn forged_or_pre_epoch_cookies_are_ignored() {
    let e = env();
    // an old-format cookie (epochs 0/0) signed with the right key does not match the global epoch
    let old = auth::new_session("alex");
    let cookie = format!("{}={}", auth::SESSION_COOKIE, auth::encode("test-session-secret-do-not-use-in-prod", &old));
    let v = call("GET", "/api/me").h("cookie", cookie.clone()).send(&e.app).await.1;
    assert_eq!(v["uid"], Value::Null);
    let st = call("POST", "/api/sessions/revoke-all").h("cookie", cookie).h(auth::CSRF_HEADER, old.csrf).send(&e.app).await.0;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
}

// ----- authorization ----------------------------------------------------------------------------

#[tokio::test]
async fn group_policy_refuses_login_and_ends_sessions_after_recheck() {
    let e = env_with(SecurityConfig::default(), AuthzPolicy { allowed_group: Some(GROUP.into()), ..Default::default() });
    let (st, v, cookies) = call("POST", "/api/login").body(json!({ "uid": "backup", "password": "pw" })).send(&e.app).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "utility account outside the group: {v}");
    assert!(cookies.is_empty());
    let s = login(&e.app, "sam").await;
    let calls = e.dir.calls();
    for _ in 0..3 {
        assert_eq!(me(&e.app, &s).await["uid"], "sam");
    }
    assert_eq!(e.dir.calls(), calls, "membership is cached between re-checks");
    e.dir.remove_member(GROUP, "sam");
    assert_eq!(me(&e.app, &s).await["uid"], "sam", "still cached");
    e.clock.fetch_add(900, Ordering::SeqCst);
    assert_eq!(me(&e.app, &s).await["uid"], Value::Null, "removal from the group ends access at the next re-check");
}

// ----- import limits ----------------------------------------------------------------------------

fn small_limits() -> SecurityConfig {
    SecurityConfig { import_max_files: 3, import_max_file_bytes: 100, import_max_total_bytes: 250, ..Default::default() }
}

#[tokio::test]
async fn json_import_count_and_total_limits() {
    let e = env_with(small_limits(), AuthzPolicy::default());
    let s = login(&e.app, "alex").await;
    let f = |n: usize, len: usize| json!({ "name": format!("r{n}.cook"), "content": "x".repeat(len) });
    let (st, v, _) = call("POST", "/api/import")
        .session(&s)
        .body(json!({ "files": [f(1, 10), f(2, 10), f(3, 10), f(4, 10)] }))
        .send(&e.app)
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("IMPORT_MAX_FILES"), "{v}");
    let (st, v, _) = call("POST", "/api/import")
        .session(&s)
        .body(json!({ "files": [f(1, 100), f(2, 100), f(3, 100)] }))
        .send(&e.app)
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("IMPORT_MAX_TOTAL_BYTES"), "{v}");
}

async fn multipart(app: &Router, s: &Sess, parts: &[(&str, Vec<u8>)]) -> (StatusCode, Value) {
    let boundary = "XBOUNDARYX";
    let mut body = Vec::new();
    for (name, data) in parts {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/plain\r\n\r\n").as_bytes());
        body.extend_from_slice(data);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let mut req = Request::builder()
        .method("POST")
        .uri("/api/import/upload")
        .header("cookie", &s.cookie)
        .header(auth::CSRF_HEADER, &s.csrf)
        .header("content-type", format!("multipart/form-data; boundary={boundary}"))
        .body(Body::from(body))
        .unwrap();
    req.extensions_mut().insert(ConnectInfo("192.168.1.20:1".parse::<SocketAddr>().unwrap()));
    let resp = app.clone().oneshot(req).await.unwrap();
    let st = resp.status();
    let v = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null);
    (st, v)
}

#[tokio::test]
async fn multipart_limits_are_enforced_while_streaming() {
    let e = env_with(small_limits(), AuthzPolicy::default());
    let s = login(&e.app, "alex").await;
    let (st, v) = multipart(&e.app, &s, &[("big.cook", vec![b'x'; 101])]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("big.cook"), "{v}");
    let four: Vec<(&str, Vec<u8>)> = (0..4).map(|_| ("a.cook", b"x".to_vec())).collect();
    let (st, v) = multipart(&e.app, &s, &four).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("IMPORT_MAX_FILES"), "{v}");
    let (st, v) = multipart(&e.app, &s, &[("a.cook", vec![b'x'; 100]), ("b.cook", vec![b'x'; 100]), ("c.cook", vec![b'x'; 100])]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("IMPORT_MAX_TOTAL_BYTES"), "{v}");
    // a file that is not UTF-8 is a per-file error, not a refusal of the whole upload
    let (st, v) = multipart(&e.app, &s, &[("bin.cook", vec![0xff, 0xfe])]).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v.to_string().contains("not UTF-8 text"), "{v}");
}

// ----- import paths -----------------------------------------------------------------------------

#[test]
fn import_names_reject_traversal_and_absolute_paths() {
    use simmer::service::import_path;
    assert_eq!(import_path("garlic-pasta", "").unwrap(), "garlic-pasta.cook");
    assert_eq!(import_path("./mains/garlic.cook", "").unwrap(), "mains/garlic.cook");
    assert_eq!(import_path("garlic.cook", "recipes").unwrap(), "recipes/garlic.cook");
    for bad in [
        "/etc/passwd.cook",
        "\\\\server\\share\\x.cook",
        "\\abs.cook",
        "C:/x.cook",
        "c:x.cook",
        "../x.cook",
        "a/../../x.cook",
        "a/./b.cook",
        "a//b.cook",
        ".hidden.cook",
        "a/.git/config.cook",
        "a\0b.cook",
        "",
    ] {
        assert!(import_path(bad, "").is_err(), "{bad:?} should be rejected");
    }
}

#[cfg(unix)]
#[test]
fn repo_writes_refuse_symlinks() {
    use simmer::service::ensure_no_symlink;
    let repo = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(repo.path().join("mains")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("victim"), repo.path().join("mains/evil.cook")).unwrap();
    std::os::unix::fs::symlink(outside.path(), repo.path().join("linkdir")).unwrap();
    assert!(ensure_no_symlink(repo.path(), "mains/evil.cook").is_err(), "symlinked file");
    assert!(ensure_no_symlink(repo.path(), "linkdir/x.cook").is_err(), "symlinked directory");
    assert!(ensure_no_symlink(repo.path(), "mains/new.cook").is_ok());
    assert!(ensure_no_symlink(repo.path(), "fresh/dir/new.cook").is_ok());
}

// ----- server-directory import --------------------------------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn import_dir_is_confined_to_import_roots() {
    use simmer::service::{collect_import_dir, resolve_import_dir};
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("import");
    let outside = base.path().join("outside");
    std::fs::create_dir_all(root.join("batch/sub")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.cook"), ">> title: secret\n").unwrap();
    std::fs::write(root.join("batch/ok.cook"), ">> title: ok\nBoil @water{1%l}.\n").unwrap();
    std::fs::write(root.join("batch/sub/big.cook"), "x".repeat(150)).unwrap();
    std::fs::write(root.join("batch/notes.txt"), "ignored").unwrap();
    std::os::unix::fs::symlink(outside.join("secret.cook"), root.join("batch/leak.cook")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("batch/outdir")).unwrap();
    std::os::unix::fs::symlink(root.join("batch/ok.cook"), root.join("batch/alias.cook")).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
    // a sibling whose name starts with the root's name must not count as inside it
    std::fs::create_dir_all(base.path().join("import2")).unwrap();
    let roots = vec![root.clone()];

    let s = |p: &std::path::Path| p.to_string_lossy().to_string();
    assert!(resolve_import_dir(&s(&outside), &roots).await.is_err(), "outside the root");
    assert!(resolve_import_dir(&format!("{}/batch/../../outside", s(&root)), &roots).await.is_err(), "`..` escape");
    assert!(resolve_import_dir(&s(&root.join("escape")), &roots).await.is_err(), "symlinked directory escape");
    assert!(resolve_import_dir(&s(&base.path().join("import2")), &roots).await.is_err(), "prefix sibling");
    assert!(resolve_import_dir(&s(&root.join("batch/ok.cook")), &roots).await.is_err(), "not a directory");
    assert!(resolve_import_dir(&s(&root), &[]).await.is_err(), "no roots configured");
    let canon = resolve_import_dir(&s(&root.join("batch")), &roots).await.unwrap();

    let sec = SecurityConfig { import_max_file_bytes: 100, import_max_total_bytes: 1000, ..Default::default() };
    let (files, notes) = collect_import_dir(&canon, &sec).await.unwrap();
    let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["ok.cook"], "only the real file inside the tree is read");
    let note = |n: &str| notes.iter().find(|r| r.name == n).unwrap_or_else(|| panic!("no note for {n}: {notes:?}"));
    assert_eq!(note("leak.cook").status, "skipped");
    assert!(note("leak.cook").error.as_deref().unwrap().contains("outside"));
    assert_eq!(note("outdir").status, "skipped");
    assert_eq!(note("alias.cook").status, "skipped", "symlinks are never followed, even inside the tree");
    assert_eq!(note("sub/big.cook").status, "error");
    assert!(files.iter().all(|f| !f.content.contains("secret")));

    // the service entry point gives the same answer without touching git or the database
    // when nothing is importable
    let only_links = base.path().join("import/links");
    std::fs::create_dir_all(&only_links).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.cook"), only_links.join("x.cook")).unwrap();
    let mut cfg = Config::for_tests("postgres://nobody:nothing@127.0.0.1:1/none");
    cfg.import_roots = roots.clone();
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(&cfg.database_url).unwrap().into();
    let svc = AppService::from_parts(pool, cfg);
    let r = svc.import_dir(&s(&only_links)).await.unwrap();
    assert_eq!((r.created, r.errors), (0, 0));
    assert_eq!(r.files.len(), 1);
    assert_eq!(r.files[0].status, "skipped");
    assert!(svc.import_dir(&s(&outside)).await.is_err());

    // count limit
    let sec = SecurityConfig { import_max_files: 1, ..Default::default() };
    std::fs::write(root.join("batch/sub/two.cook"), "y").unwrap();
    assert!(collect_import_dir(&canon, &sec).await.is_err());
    // total limit
    // ok.cook (~35 bytes) + sub/big.cook (150) + sub/two.cook (1) > 160
    let sec = SecurityConfig { import_max_file_bytes: 150, import_max_total_bytes: 160, ..Default::default() };
    let err = collect_import_dir(&canon, &sec).await.unwrap_err();
    assert!(err.to_string().contains("IMPORT_MAX_TOTAL_BYTES"), "{err}");
}

// ----- Postgres epoch store -------------------------------------------------------------------------

#[tokio::test]
async fn pg_epoch_store_semantics() {
    use simmer::auth::{EpochStore, GLOBAL_EPOCH_KEY, PgEpochStore};
    let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let pool = simmer::db::connect(&url).await.unwrap();
    simmer::db::migrate(&pool).await.unwrap();
    let store = PgEpochStore::new(pool.clone());
    let uid = format!("t{}", uuid::Uuid::new_v4().simple());
    let e0 = store.current(&uid).await.unwrap();
    assert_eq!(e0.user, 0, "missing row = epoch 0");
    assert_ne!(e0.global, 0, "global epoch is seeded with a random value");
    assert_eq!(store.bump_user(&uid).await.unwrap(), 1);
    assert_eq!(store.current(&uid).await.unwrap().user, 1);
    let g = store.bump_global().await.unwrap();
    assert_eq!(g, e0.global + 1);
    // simulate a lost/rebuilt row: a fresh random global epoch, so old cookies are rejected
    simmer::db::testing::execute(&pool, "DELETE FROM session_epochs WHERE uid = $1", &[GLOBAL_EPOCH_KEY]).await;
    let e2 = store.current(&uid).await.unwrap();
    assert_ne!(e2.global, g);
    assert_ne!(e2.global, 0);
    simmer::db::testing::execute(&pool, "DELETE FROM session_epochs WHERE uid = $1", &[&uid]).await;
}
