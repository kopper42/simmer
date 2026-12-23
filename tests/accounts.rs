//! Accounts and login (docs/LOGIN.md): local accounts, the reserved `admin`, local names win
//! over directory names, the last-administrator rules, sessions ended by a change, the account
//! endpoints under the access rules, `simmer set-admin-password`, the automatic session
//! secret, LDAP by direct bind and by search, and the accounts in the user-state export.
//!
//! Needs TEST_DATABASE_URL (skips without it) and runs on both backends. Every test has a
//! database of its own next to it, because the rules count the administrators. LDAP is
//! `ldap::fake::FakeDirectory`; the accounts and the session epochs are in the real database.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::access::{Group, Level};
use simmer::accounts;
use simmer::auth::{self, AuthState};
use simmer::config::Config;
use simmer::db::testing::TempDatabase;
use simmer::db::Pool;
use simmer::ldap::fake::FakeDirectory;
use simmer::routes;
use simmer::service::AppService;
use tower::ServiceExt;

const BIN: &str = env!("CARGO_BIN_EXE_simmer");
const DN: &str = "uid={name},ou=users,dc=example,dc=org";

struct Env {
    app: Router,
    dir: Arc<FakeDirectory>,
    pool: Pool,
    db: TempDatabase,
}

/// A server on a database of its own, with the fake directory. `tweak` adjusts the settings
/// (by default: local accounts on, LDAP with the advanced method).
async fn env_with(tag: &str, tweak: impl FnOnce(&mut Config)) -> Option<Env> {
    let Some(base) = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty()) else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return None;
    };
    let db = TempDatabase::create(&base, tag).await?;
    let pool = simmer::db::connect_and_migrate(&db.url).await.unwrap();
    let mut cfg = Config::for_tests(&db.url);
    tweak(&mut cfg);
    let mut svc = AppService::from_parts(pool.clone(), cfg.clone());
    let dir = Arc::new(FakeDirectory::new());
    let mut state = AuthState::new(&cfg, pool.clone());
    state.directory = dir.clone();
    svc.auth = Arc::new(state);
    Some(Env { app: routes::app(svc), dir, pool, db })
}

async fn env(tag: &str) -> Option<Env> {
    env_with(tag, |_| {}).await
}

impl Env {
    async fn done(self) {
        self.pool.close().await;
        self.db.remove().await;
    }
}

struct Reply {
    status: StatusCode,
    body: Value,
    cookie: Option<String>,
}

impl Reply {
    fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
}

async fn send(app: &Router, method: &str, uri: &str, headers: &[(&str, String)], body: Option<Value>) -> Reply {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let resp = app.clone().oneshot(b.body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty)).unwrap()).await.unwrap();
    let status = resp.status();
    let cookie = resp.headers().get("set-cookie").and_then(|v| v.to_str().ok()).map(|v| v.split(';').next().unwrap_or_default().to_string());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    Reply { status, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null), cookie }
}

#[derive(Clone)]
struct Sess {
    cookie: String,
    csrf: String,
}

impl Sess {
    fn h(&self) -> Vec<(&'static str, String)> {
        vec![("cookie", self.cookie.clone()), (auth::CSRF_HEADER, self.csrf.clone())]
    }
}

async fn try_login(e: &Env, uid: &str, password: &str) -> Reply {
    send(&e.app, "POST", "/api/login", &[], Some(json!({ "uid": uid, "password": password }))).await
}

async fn login(e: &Env, uid: &str, password: &str) -> (Sess, Value) {
    let r = try_login(e, uid, password).await;
    assert_eq!(r.status, StatusCode::OK, "login {uid}: {}", r.body);
    (Sess { cookie: r.cookie.expect("a session cookie"), csrf: r.body["csrf"].as_str().unwrap().to_string() }, r.body)
}

async fn me(e: &Env, s: &Sess) -> Value {
    let r = send(&e.app, "GET", "/api/me", &[("cookie", s.cookie.clone())], None).await;
    assert_eq!(r.status, StatusCode::OK);
    r.body
}

/// Is this session still a login?
async fn alive(e: &Env, s: &Sess) -> bool {
    me(e, s).await["uid"].is_string()
}

fn accounts_table(pool: &Pool) -> &'static str {
    pool.pick("user_state.accounts", "user_state_accounts")
}

// ----- the reserved administrator ---------------------------------------------------------------

#[tokio::test]
async fn a_directory_user_named_admin_can_never_log_in() {
    let Some(e) = env("acct_admin").await else { return };
    e.dir.add_user("admin", "directory-pw");
    // no local account named admin yet: the name is still not the directory's
    assert_eq!(try_login(&e, "admin", "directory-pw").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(try_login(&e, "ADMIN", "directory-pw").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(e.dir.calls(), 0, "the name is never sent to the directory");

    assert!(accounts::set_admin_password(&e.pool, "local-admin-pw").await.unwrap(), "created");
    let (s, body) = login(&e, "admin", "local-admin-pw").await;
    assert_eq!((&body["uid"], &body["admin"], &body["local"]), (&json!("admin"), &json!(true), &json!(true)));
    let m = me(&e, &s).await;
    assert_eq!((&m["uid"], &m["admin"], &m["local"]), (&json!("admin"), &json!(true), &json!(true)));
    assert_eq!(m["can"]["admin"], true);
    assert_eq!(try_login(&e, "admin", "directory-pw").await.status, StatusCode::UNAUTHORIZED, "the directory's password is not the account's");
    assert_eq!(e.dir.calls(), 0);

    // with local accounts switched off the name stays reserved
    e.done().await;
    let Some(e) = env_with("acct_admin_off", |c| c.auth_local_enabled = false).await else { return };
    e.dir.add_user("admin", "directory-pw");
    e.dir.add_user("alex", "pw");
    assert_eq!(try_login(&e, "admin", "directory-pw").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(e.dir.calls(), 0);
    assert_eq!(try_login(&e, "alex", "pw").await.status, StatusCode::OK, "other directory users log in");
    e.done().await;
}

// ----- a local name wins over a directory name ----------------------------------------------------

#[tokio::test]
async fn a_local_account_wins_over_a_directory_user_of_the_same_name() {
    let Some(e) = env("acct_wins").await else { return };
    e.dir.add_user("bob", "directory-pw");
    let (dir_session, body) = login(&e, "bob", "directory-pw").await;
    assert_eq!(body["local"], false);
    assert!(alive(&e, &dir_session).await);

    // the name gets a local account: the directory user's session ends at once
    accounts::create(&e.pool, "Bob", "local-password", "user").await.unwrap();
    assert!(!alive(&e, &dir_session).await, "the name now belongs to the local account");

    // only the local account is asked, in any spelling; the directory never sees the name
    let calls = e.dir.calls();
    assert_eq!(try_login(&e, "bob", "directory-pw").await.status, StatusCode::UNAUTHORIZED, "no falling through to LDAP");
    assert_eq!(try_login(&e, "BOB", "directory-pw").await.status, StatusCode::UNAUTHORIZED);
    let (local_session, body) = login(&e, "bOb", "local-password").await;
    assert_eq!((&body["uid"], &body["local"], &body["admin"]), (&json!("Bob"), &json!(true), &json!(false)), "the name as the account spells it");
    assert_eq!(e.dir.calls(), calls, "not one directory call for a name with a local account");
    assert_eq!(e.dir.binds(), ["uid=bob,ou=users,dc=example,dc=org"], "only the bind from before the account existed");

    // a second account that differs only by case is the same name
    let dup = accounts::create(&e.pool, "BOB", "another-password", "user").await.unwrap_err();
    assert_eq!(dup.code(), "conflict");

    // the account goes: its session ends, and the name is the directory's again
    accounts::remove(&e.pool, "bob").await.unwrap();
    assert!(!alive(&e, &local_session).await);
    assert_eq!(try_login(&e, "bob", "local-password").await.status, StatusCode::UNAUTHORIZED);
    let (_, body) = login(&e, "bob", "directory-pw").await;
    assert_eq!(body["local"], false);
    e.done().await;
}

// ----- the last administrator, and the account named admin ----------------------------------------

#[tokio::test]
async fn the_last_administrator_cannot_be_removed_or_demoted() {
    let Some(e) = env("acct_last").await else { return };
    accounts::create(&e.pool, "alice", "password-a", "admin").await.unwrap();
    accounts::create(&e.pool, "uma", "password-u", "user").await.unwrap();
    assert_eq!(accounts::remove(&e.pool, "alice").await.unwrap_err().code(), "conflict");
    assert_eq!(accounts::set_role(&e.pool, "alice", "user").await.unwrap_err().code(), "conflict");
    assert_eq!(accounts::set_role(&e.pool, "alice", "admin").await.unwrap().role, accounts::Role::Admin, "no change is not a demotion");
    // an ordinary user can go at any time
    accounts::remove(&e.pool, "uma").await.unwrap();

    // with a second administrator either may go, but not both
    accounts::create(&e.pool, "carol", "password-c", "admin").await.unwrap();
    assert_eq!(accounts::set_role(&e.pool, "alice", "user").await.unwrap().role, accounts::Role::User);
    assert_eq!(accounts::remove(&e.pool, "carol").await.unwrap_err().code(), "conflict");
    assert_eq!(accounts::set_role(&e.pool, "Carol", "user").await.unwrap_err().code(), "conflict", "names compare without case");

    // the account named admin: always an administrator, never removed
    assert_eq!(accounts::create(&e.pool, "admin", "password-x", "user").await.unwrap_err().code(), "bad_request");
    assert!(accounts::set_admin_password(&e.pool, "password-admin").await.unwrap());
    assert_eq!(accounts::remove(&e.pool, "admin").await.unwrap_err().code(), "conflict");
    assert_eq!(accounts::remove(&e.pool, "ADMIN").await.unwrap_err().code(), "conflict");
    assert_eq!(accounts::set_role(&e.pool, "admin", "user").await.unwrap_err().code(), "conflict");
    assert!(!accounts::set_admin_password(&e.pool, "password-admin-2").await.unwrap(), "a reset, not a second account");
    // now carol is no longer the last one
    accounts::remove(&e.pool, "carol").await.unwrap();

    let names: Vec<(String, &str)> = accounts::list(&e.pool).await.unwrap().into_iter().map(|a| (a.name, a.role.name())).collect();
    assert_eq!(names, [("admin".to_string(), "admin"), ("alice".to_string(), "user")]);

    // what is refused: bad names, bad roles, short passwords, unknown accounts
    assert_eq!(accounts::create(&e.pool, "a b", "password-1", "user").await.unwrap_err().code(), "bad_request");
    assert_eq!(accounts::create(&e.pool, "uid=x,dc=y", "password-1", "user").await.unwrap_err().code(), "bad_request");
    assert_eq!(accounts::create(&e.pool, "dave", "password-1", "owner").await.unwrap_err().code(), "bad_request");
    assert_eq!(accounts::create(&e.pool, "dave", "short", "user").await.unwrap_err().code(), "bad_request");
    assert_eq!(accounts::set_password(&e.pool, "alice", "short").await.unwrap_err().code(), "bad_request");
    assert_eq!(accounts::set_password(&e.pool, "nobody", "password-1").await.unwrap_err().code(), "not_found");
    assert_eq!(accounts::set_role(&e.pool, "nobody", "user").await.unwrap_err().code(), "not_found");
    assert_eq!(accounts::remove(&e.pool, "nobody").await.unwrap_err().code(), "not_found");
    e.done().await;
}

// ----- a change ends the account's sessions -------------------------------------------------------

#[tokio::test]
async fn a_password_or_role_change_ends_the_accounts_sessions() {
    let Some(e) = env("acct_sessions").await else { return };
    accounts::set_admin_password(&e.pool, "password-admin").await.unwrap();
    accounts::create(&e.pool, "dave", "password-1", "user").await.unwrap();
    let (admin, _) = login(&e, "admin", "password-admin").await;

    // the administrator sets a new password
    let (phone, _) = login(&e, "dave", "password-1").await;
    let (laptop, _) = login(&e, "dave", "password-1").await;
    let r = send(&e.app, "PUT", "/api/accounts/dave/password", &admin.h(), Some(json!({ "password": "password-2" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(!alive(&e, &phone).await && !alive(&e, &laptop).await, "every session of the account ended");
    assert!(alive(&e, &admin).await, "nobody else's did");
    assert_eq!(try_login(&e, "dave", "password-1").await.status, StatusCode::UNAUTHORIZED, "the old password is gone");

    // a role change
    let (s, body) = login(&e, "dave", "password-2").await;
    assert_eq!(body["admin"], false);
    let r = send(&e.app, "PUT", "/api/accounts/dave/role", &admin.h(), Some(json!({ "role": "admin" }))).await;
    assert_eq!((r.status, &r.body["role"]), (StatusCode::OK, &json!("admin")), "{}", r.body);
    assert!(!alive(&e, &s).await);
    let (s, body) = login(&e, "dave", "password-2").await;
    assert_eq!(body["admin"], true);
    assert_eq!(me(&e, &s).await["admin"], true);

    // a removal
    let r = send(&e.app, "DELETE", "/api/accounts/dave", &admin.h(), None).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(!alive(&e, &s).await);
    assert_eq!(try_login(&e, "dave", "password-2").await.status, StatusCode::UNAUTHORIZED);

    // the reset command's function: the administrator's own sessions end
    accounts::set_admin_password(&e.pool, "password-admin-2").await.unwrap();
    assert!(!alive(&e, &admin).await);
    e.done().await;
}

#[tokio::test]
async fn a_local_user_changes_their_own_password() {
    let Some(e) = env("acct_own").await else { return };
    accounts::create(&e.pool, "erin", "password-1", "user").await.unwrap();
    let (here, _) = login(&e, "erin", "password-1").await;
    let (elsewhere, _) = login(&e, "erin", "password-1").await;
    assert_eq!(me(&e, &here).await["local"], true);

    let put = |s: &Sess, old: &str, new: &str| {
        let (h, body) = (s.h(), json!({ "old_password": old, "new_password": new }));
        let app = e.app.clone();
        async move { send(&app, "PUT", "/api/me/password", &h, Some(body)).await }
    };
    // the old password is required, and the new one has a minimum length
    let r = put(&here, "wrong-password", "password-2").await;
    assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "forbidden"), "{}", r.body);
    let r = put(&here, "password-1", "short").await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(alive(&e, &here).await && alive(&e, &elsewhere).await, "a refused change ends nothing");
    // without the CSRF token it is not this user's request
    let r = send(&e.app, "PUT", "/api/me/password", &here.h()[..1], Some(json!({ "old_password": "password-1", "new_password": "password-2" }))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN, "{}", r.body);

    let r = put(&here, "password-1", "password-2").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let renewed = Sess { cookie: r.cookie.expect("a new session for this browser"), csrf: r.body["csrf"].as_str().unwrap().to_string() };
    assert!(alive(&e, &renewed).await, "this browser stays logged in");
    assert!(!alive(&e, &here).await && !alive(&e, &elsewhere).await, "every older session ended");
    assert_eq!(try_login(&e, "erin", "password-2").await.status, StatusCode::OK);
    // the new session's CSRF token works
    let r = put(&renewed, "password-2", "password-3").await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);

    // wrong guesses are counted by the login rate limit
    accounts::create(&e.pool, "finn", "password-1", "user").await.unwrap();
    let (finn, _) = login(&e, "finn", "password-1").await;
    let mut last = StatusCode::OK;
    for _ in 0..auth::LOGIN_RATE_MAX_PER_USER {
        last = put(&finn, "a-wrong-guess", "password-2").await.status;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS, "the attempts of the login and of the password change share one limit");
    assert_eq!(put(&finn, "password-1", "password-2").await.status, StatusCode::TOO_MANY_REQUESTS, "also for the right password, until the window ends");

    // a directory user's password is not kept here
    e.dir.add_user("gus", "directory-pw");
    let (gus, body) = login(&e, "gus", "directory-pw").await;
    assert_eq!(body["local"], false);
    let r = put(&gus, "directory-pw", "password-2").await;
    assert_eq!((r.status, r.code()), (StatusCode::CONFLICT, "conflict"), "{}", r.body);
    e.done().await;
}

// ----- the endpoints under the access rules -------------------------------------------------------

/// (method, path, body) of the five administration endpoints, in an order that works when
/// they are called one after the other.
fn admin_calls() -> Vec<(&'static str, &'static str, Option<Value>)> {
    vec![
        ("GET", "/api/accounts", None),
        ("POST", "/api/accounts", Some(json!({ "name": "newcomer", "password": "password-1", "role": "user" }))),
        ("PUT", "/api/accounts/newcomer/role", Some(json!({ "role": "admin" }))),
        ("PUT", "/api/accounts/newcomer/password", Some(json!({ "password": "password-2" }))),
        ("DELETE", "/api/accounts/newcomer", None),
    ]
}

#[tokio::test]
async fn every_account_endpoint_follows_the_access_rules() {
    let Some(e) = env("acct_rules").await else { return };
    accounts::set_admin_password(&e.pool, "password-admin").await.unwrap();
    accounts::create(&e.pool, "uma", "password-u", "user").await.unwrap();
    let (admin, _) = login(&e, "admin", "password-admin").await;
    let (user, _) = login(&e, "uma", "password-u").await;

    for (method, path, body) in admin_calls() {
        // anonymous: log in first
        let r = send(&e.app, method, path, &[], body.clone()).await;
        assert_eq!((r.status, r.code()), (StatusCode::UNAUTHORIZED, "unauthorized"), "{method} {path} anonymous: {}", r.body);
        // a user: not allowed
        let r = send(&e.app, method, path, &user.h(), body.clone()).await;
        assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "forbidden"), "{method} {path} as a user: {}", r.body);
        assert_eq!(r.body["error"]["group"], "admin", "refused by the gate: {}", r.body);
        // an administrator without the CSRF token: not their request
        if method != "GET" {
            let r = send(&e.app, method, path, &admin.h()[..1], body.clone()).await;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "{method} {path} without the CSRF token: {}", r.body);
        }
    }
    assert_eq!(accounts::list(&e.pool).await.unwrap().len(), 2, "nothing was changed by the refused requests");

    // an administrator: each one works
    for (method, path, body) in admin_calls() {
        let r = send(&e.app, method, path, &admin.h(), body).await;
        let want = if method == "POST" { StatusCode::CREATED } else { StatusCode::OK };
        assert_eq!(r.status, want, "{method} {path} as an administrator: {}", r.body);
        // never a password or a hash, in any answer
        let text = r.body.to_string();
        assert!(!text.contains("argon2") && !text.contains("hash") && !text.contains("password-"), "{method} {path}: {text}");
    }
    let r = send(&e.app, "GET", "/api/accounts", &admin.h(), None).await;
    let list = r.body["accounts"].as_array().unwrap();
    assert_eq!(list.iter().map(|a| a["name"].as_str().unwrap()).collect::<Vec<_>>(), ["admin", "uma"]);
    assert_eq!(list[0]["role"], "admin");
    let mut keys: Vec<&str> = list[0].as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["created_at", "name", "role", "updated_at"]);

    // the rules of the accounts, through the endpoints
    let r = send(&e.app, "DELETE", "/api/accounts/admin", &admin.h(), None).await;
    assert_eq!((r.status, r.code()), (StatusCode::CONFLICT, "conflict"), "{}", r.body);
    let r = send(&e.app, "PUT", "/api/accounts/admin/role", &admin.h(), Some(json!({ "role": "user" }))).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    let r = send(&e.app, "POST", "/api/accounts", &admin.h(), Some(json!({ "name": "UMA", "password": "password-9", "role": "user" }))).await;
    assert_eq!(r.status, StatusCode::CONFLICT, "{}", r.body);
    let r = send(&e.app, "POST", "/api/accounts", &admin.h(), Some(json!({ "name": "x y", "password": "password-9", "role": "user" }))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    let r = send(&e.app, "POST", "/api/accounts", &admin.h(), Some(json!({ "name": "vera", "password": "short", "role": "user" }))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST, "{}", r.body);
    assert!(!r.body.to_string().contains("short\""), "the refusal does not repeat the password: {}", r.body);
    let r = send(&e.app, "DELETE", "/api/accounts/nobody", &admin.h(), None).await;
    assert_eq!(r.status, StatusCode::NOT_FOUND, "{}", r.body);

    // "change my password": anonymous 401, a user and an administrator may
    let body = |old: &str| Some(json!({ "old_password": old, "new_password": "password-new" }));
    let r = send(&e.app, "PUT", "/api/me/password", &[], body("x")).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    assert_eq!(send(&e.app, "PUT", "/api/me/password", &user.h(), body("password-u")).await.status, StatusCode::OK);
    assert_eq!(send(&e.app, "PUT", "/api/me/password", &admin.h(), body("password-admin")).await.status, StatusCode::OK);

    // an administrator from the directory manages the accounts too
    e.done().await;
    let Some(e) = env_with("acct_rules_ldap", |c| c.security.admin_users = vec!["dora".into()]).await else { return };
    e.dir.add_user("dora", "directory-pw");
    let (dora, body) = login(&e, "dora", "directory-pw").await;
    assert_eq!((&body["admin"], &body["local"]), (&json!(true), &json!(false)));
    let r = send(&e.app, "POST", "/api/accounts", &dora.h(), Some(json!({ "name": "first", "password": "password-1", "role": "admin" }))).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    e.done().await;
}

#[tokio::test]
async fn with_admin_features_open_to_users_a_user_still_cannot_manage_accounts() {
    let Some(e) = env_with("acct_rules_user", |c| c.access = c.access.clone().with(Group::Admin, Level::User)).await else { return };
    accounts::set_admin_password(&e.pool, "password-admin").await.unwrap();
    accounts::create(&e.pool, "uma", "password-u", "user").await.unwrap();
    let (user, _) = login(&e, "uma", "password-u").await;
    assert_eq!(me(&e, &user).await["can"]["admin"], true, "the gate lets a user into the admin group here");
    for (method, path, body) in admin_calls() {
        let r = send(&e.app, method, path, &user.h(), body).await;
        assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "forbidden"), "{method} {path}: {}", r.body);
        assert!(r.body["error"]["group"].is_null(), "refused by the handler, not the gate: {}", r.body);
    }
    // a user who could give out roles could make themselves an administrator
    let r = send(&e.app, "PUT", "/api/accounts/uma/role", &user.h(), Some(json!({ "role": "admin" }))).await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(accounts::list(&e.pool).await.unwrap().iter().filter(|a| a.role == accounts::Role::Admin).count(), 1);
    let (admin, _) = login(&e, "admin", "password-admin").await;
    assert_eq!(send(&e.app, "GET", "/api/accounts", &admin.h(), None).await.status, StatusCode::OK);
    e.done().await;
}

#[tokio::test]
async fn local_accounts_switched_off() {
    let Some(e) = env_with("acct_off", |c| {
        c.auth_local_enabled = false;
        c.security.admin_users = vec!["dora".into()];
    })
    .await
    else {
        return;
    };
    // an account left in the table from before cannot log in
    accounts::create(&e.pool, "uma", "password-u", "user").await.unwrap();
    assert_eq!(try_login(&e, "uma", "password-u").await.status, StatusCode::UNAUTHORIZED);
    e.dir.add_user("dora", "directory-pw");
    let (dora, _) = login(&e, "dora", "directory-pw").await;
    let m = me(&e, &dora).await;
    assert_eq!(m["login"], json!({ "local": false, "ldap": true }));
    assert_eq!((&m["admin"], &m["local"]), (&json!(true), &json!(false)));
    for (method, path, body) in admin_calls() {
        let r = send(&e.app, method, path, &dora.h(), body).await;
        assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "local_accounts_off"), "{method} {path}: {}", r.body);
    }
    e.done().await;
}

// ----- what /api/me tells the UI -----------------------------------------------------------------

#[tokio::test]
async fn me_names_the_login_methods_and_whether_the_account_is_local() {
    let Some(e) = env("acct_me").await else { return };
    let anon = send(&e.app, "GET", "/api/me", &[], None).await.body;
    assert_eq!(anon["login"], json!({ "local": true, "ldap": true }));
    assert_eq!((&anon["uid"], &anon["local"], &anon["access"]["login"]), (&Value::Null, &json!(false), &json!(true)));
    // every field from before is still there
    for key in ["uid", "csrf", "admin", "drafts", "images", "ai", "can", "access"] {
        assert!(anon.get(key).is_some(), "{key} is missing: {anon}");
    }
    accounts::create(&e.pool, "uma", "password-u", "user").await.unwrap();
    e.dir.add_user("alex", "pw");
    let (uma, _) = login(&e, "uma", "password-u").await;
    let (alex, _) = login(&e, "alex", "pw").await;
    assert_eq!(me(&e, &uma).await["local"], true);
    assert_eq!(me(&e, &alex).await["local"], false);
    e.done().await;

    // no LDAP at all: local accounts only
    let Some(e) = env_with("acct_me_local", |c| c.ldap_url = String::new()).await else { return };
    let anon = send(&e.app, "GET", "/api/me", &[], None).await.body;
    assert_eq!(anon["login"], json!({ "local": true, "ldap": false }));
    e.dir.add_user("alex", "pw");
    assert_eq!(try_login(&e, "alex", "pw").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(e.dir.calls(), 0);
    e.done().await;

    // no method at all, or no session secret: nobody can log in
    let Some(e) = env_with("acct_me_none", |c| {
        c.ldap_url = String::new();
        c.auth_local_enabled = false;
    })
    .await
    else {
        return;
    };
    let anon = send(&e.app, "GET", "/api/me", &[], None).await.body;
    assert_eq!((&anon["login"], &anon["access"]["login"]), (&json!({ "local": false, "ldap": false }), &json!(false)));
    e.done().await;
    let Some(e) = env_with("acct_me_nosecret", |c| c.session_secret = None).await else { return };
    let anon = send(&e.app, "GET", "/api/me", &[], None).await.body;
    assert_eq!((&anon["login"], &anon["access"]["login"]), (&json!({ "local": false, "ldap": false }), &json!(false)));
    e.done().await;
}

// ----- LDAP: the simple method (direct bind) and the advanced one (search, then bind) ---------------

#[tokio::test]
async fn ldap_simple_method_binds_directly_as_the_user() {
    let Some(e) = env_with("acct_direct", |c| {
        c.ldap_bind_password = None;
        c.ldap_name_pattern = DN.into();
        // settings of the advanced method: ignored here
        c.security.admin_users = vec!["alex".into()];
        c.security.ldap_allowed_users = vec!["alex".into()];
    })
    .await
    else {
        return;
    };
    // the directory compares names without case; the fake one is told the spelling to expect
    e.dir.add_user_at("alex", "uid=Alex,ou=users,dc=example,dc=org", "pw");
    e.dir.add_user("sam", "pw");
    let (alex, body) = login(&e, "Alex", "pw").await;
    assert_eq!((&body["uid"], &body["admin"], &body["local"]), (&json!("alex"), &json!(false), &json!(false)), "a user, never an administrator");
    assert_eq!(e.dir.binds(), ["uid=Alex,ou=users,dc=example,dc=org"], "the name is put into the pattern and bound as");
    assert_eq!(e.dir.searches(), 0, "no service account, no search");
    assert_eq!(try_login(&e, "sam", "pw").await.status, StatusCode::OK, "everyone the directory accepts is a user");
    assert_eq!(try_login(&e, "Alex", "wrong").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(try_login(&e, "ghost", "pw").await.status, StatusCode::UNAUTHORIZED);
    // a name that is not a valid uid never reaches the directory, so nothing can be added to the DN
    let binds = e.dir.binds().len();
    for name in ["x,ou=admins", "x)(uid=*", "a b", "x+cn=y", "x\\,y"] {
        assert_eq!(try_login(&e, name, "pw").await.status, StatusCode::UNAUTHORIZED, "{name}");
    }
    assert_eq!(e.dir.binds().len(), binds);
    // the session is a user's, and it is not checked against the directory again
    let calls = e.dir.calls();
    let m = me(&e, &alex).await;
    assert_eq!((&m["uid"], &m["admin"], &m["can"]["admin"]), (&json!("alex"), &json!(false), &json!(false)));
    assert_eq!(m["login"], json!({ "local": true, "ldap": true }));
    assert_eq!(e.dir.calls(), calls);
    // a local account still wins, and admin stays reserved
    accounts::create(&e.pool, "sam", "local-password", "admin").await.unwrap();
    assert_eq!(try_login(&e, "sam", "pw").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(login(&e, "sam", "local-password").await.1["admin"], true);
    e.done().await;
}

#[tokio::test]
async fn ldap_advanced_method_is_unchanged() {
    const G: &str = "cn=recipes,ou=groups,dc=example,dc=org";
    const A: &str = "cn=recipe-admins,ou=groups,dc=example,dc=org";
    let Some(e) = env_with("acct_search", |c| {
        c.security.ldap_allowed_group = Some(G.into());
        c.security.ldap_admin_group = Some(A.into());
        // both set: the service account wins and the pattern is ignored
        c.ldap_name_pattern = "cn={name},ou=elsewhere,dc=example,dc=org".into();
    })
    .await
    else {
        return;
    };
    for u in ["alex", "sam", "backup"] {
        e.dir.add_user(u, "pw");
    }
    e.dir.add_member(G, "sam");
    e.dir.add_member(A, "alex");
    let (alex, body) = login(&e, "alex", "pw").await;
    assert_eq!((&body["admin"], &body["local"]), (&json!(true), &json!(false)), "the admin group makes an administrator");
    assert!(e.dir.searches() >= 1, "the service account searched for the user");
    assert_eq!(e.dir.binds(), ["uid=alex,ou=users,dc=example,dc=org"], "bound as the DN the search found, not as the pattern");
    assert_eq!(login(&e, "sam", "pw").await.1["admin"], false);
    let r = try_login(&e, "backup", "pw").await;
    assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "forbidden"), "not in the allowed group: {}", r.body);
    assert_eq!(try_login(&e, "alex", "wrong").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(me(&e, &alex).await["admin"], true);
    // revoking the directory user's sessions still works by name
    let r = send(&e.app, "POST", "/api/sessions/revoke", &alex.h(), Some(json!({ "uid": "sam" }))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    e.done().await;
}

// ----- the settings and check-config --------------------------------------------------------------

fn check_config(home: &std::path::Path, vars: &[(&str, &str)]) -> (bool, String) {
    let out = std::process::Command::new(BIN)
        .arg("check-config")
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .envs(vars.iter().copied())
        .output()
        .unwrap();
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// The line of the "Login:" section that starts with `label`, with runs of blanks squeezed.
fn login_line(out: &str, label: &str) -> String {
    let section = out.split("\nLogin:\n").nth(1).unwrap_or_else(|| panic!("no Login section:\n{out}"));
    let line = section.lines().take_while(|l| !l.is_empty()).find(|l| l.trim_start().starts_with(label)).unwrap_or_else(|| panic!("no {label} line:\n{out}"));
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn check_config_reports_the_login_methods_and_the_ldap_method() {
    let home = tempfile::tempdir().unwrap();
    let pw = home.path().join("bind-password");
    std::fs::write(&pw, "s3rvice-account\n").unwrap();
    let pw = pw.to_str().unwrap();

    // nothing set: local accounts, no LDAP, an automatic session secret
    let (ok, out) = check_config(home.path(), &[]);
    assert!(ok, "{out}");
    assert!(login_line(&out, "local accounts").starts_with("local accounts on"), "{out}");
    assert_eq!(login_line(&out, "LDAP method"), "LDAP method off");
    assert!(login_line(&out, "session secret").starts_with("session secret automatic") && login_line(&out, "session secret").contains("secrets/session-secret"), "{out}");
    assert_eq!(login_line(&out, "login possible"), "login possible yes");
    assert!(!home.path().join(".local").exists(), "check-config creates nothing");

    // simple: the address and a name pattern
    let simple = [("SIMMER_LDAP_URL", "ldap://ldap.example.org"), ("SIMMER_LDAP_NAME_PATTERN", DN)];
    let (ok, out) = check_config(home.path(), &simple);
    assert!(ok, "{out}");
    assert!(login_line(&out, "LDAP method").starts_with("LDAP method simple"), "{out}");
    // settings that need the service account are named as ignored
    let (ok, out) = check_config(home.path(), &[simple[0], simple[1], ("SIMMER_ADMIN_USERS", "alex"), ("SIMMER_LDAP_ALLOWED_GROUP", "cn=recipes,dc=example,dc=org")]);
    assert!(ok, "{out}");
    assert!(out.contains("the simple method") && out.contains("LDAP_ALLOWED_GROUP, ADMIN_USERS is ignored"), "{out}");

    // advanced: the service account, as before
    let advanced = [("SIMMER_LDAP_URL", "ldap://ldap.example.org"), ("SIMMER_LDAP_BIND_DN", "uid=bind,dc=example,dc=org"), ("SIMMER_LDAP_BIND_PASSWORD_FILE", pw)];
    let (ok, out) = check_config(home.path(), &advanced);
    assert!(ok, "{out}");
    assert!(login_line(&out, "LDAP method").starts_with("LDAP method advanced") && !login_line(&out, "LDAP method").contains("ignored"), "{out}");
    assert!(!out.contains("s3rvice-account"), "{out}");
    // the old variable names (before the SIMMER_ prefix) select it too
    let (ok, out) = check_config(
        home.path(),
        &[("LDAP_URL", "ldap://ldap.example.org"), ("LDAP_BIND_DN", "uid=bind,dc=example,dc=org"), ("LDAP_BIND_PASSWORD", "s3rvice-account-2"), ("SESSION_SECRET", "0123456789abcdef0123456789abcdef")],
    );
    assert!(ok && !out.contains("s3rvice-account-2"), "{out}");
    assert!(login_line(&out, "LDAP method").starts_with("LDAP method advanced"), "{out}");
    assert!(login_line(&out, "session secret").starts_with("session secret configured"), "{out}");

    // both: the service account is used, and check-config says so
    let (ok, out) = check_config(home.path(), &[advanced[0], advanced[1], advanced[2], simple[1]]);
    assert!(ok, "{out}");
    let line = login_line(&out, "LDAP method");
    assert!(line.starts_with("LDAP method advanced") && line.contains("name_pattern is set too and is ignored"), "{out}");
    assert!(out.contains("The advanced method (search, then bind) is used and the name pattern is ignored"), "a warning as well: {out}");

    // an address alone is no method
    let (ok, out) = check_config(home.path(), &[simple[0]]);
    assert!(ok, "{out}");
    assert_eq!(login_line(&out, "LDAP method"), "LDAP method off");
    assert!(out.contains("LDAP login is off"), "{out}");

    // local accounts off and no LDAP: nobody can log in, and it is said
    let (ok, out) = check_config(home.path(), &[("SIMMER_AUTH_LOCAL_ENABLED", "false")]);
    assert!(ok, "{out}");
    assert_eq!(login_line(&out, "local accounts"), "local accounts off");
    assert!(login_line(&out, "login possible").starts_with("login possible no"), "{out}");
    assert!(out.contains("no login method is on"), "{out}");

    // a pattern without the placeholder is refused
    let (ok, out) = check_config(home.path(), &[simple[0], ("SIMMER_LDAP_NAME_PATTERN", "uid=alex,dc=example,dc=org")]);
    assert!(!ok && out.contains("LDAP_NAME_PATTERN is not usable") && out.contains("{name}"), "{out}");

    // the config file form
    let data = home.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("config.toml"), format!("version = 1\n[auth.local]\nenabled = false\n[auth.ldap]\nurl = \"ldap://ldap.example.org\"\nname_pattern = \"{DN}\"\n")).unwrap();
    let (ok, out) = check_config(home.path(), &[("SIMMER_DATA_DIR", data.to_str().unwrap())]);
    assert!(ok, "{out}");
    assert_eq!(login_line(&out, "local accounts"), "local accounts off");
    assert!(login_line(&out, "LDAP method").starts_with("LDAP method simple"), "{out}");
    assert_eq!(login_line(&out, "login possible"), "login possible yes");
}

// ----- the command, the session secret and a real server -------------------------------------------

struct Cli {
    home: tempfile::TempDir,
    /// `None` on a SQLite run: the database is the file in the data directory.
    database_url: Option<String>,
}

impl Cli {
    fn command(&self) -> std::process::Command {
        let mut c = std::process::Command::new(BIN);
        c.env_clear().env("PATH", std::env::var("PATH").unwrap_or_default()).env("HOME", self.home.path()).env("SIMMER_BIND", "127.0.0.1:0").env("NO_COLOR", "1");
        // an installation without the setup screen (tests/setup.rs covers the screen's API)
        c.env("SIMMER_SETUP", "skip");
        if let Some(url) = &self.database_url {
            c.env("DATABASE_URL", url);
        }
        c
    }

    fn data(&self) -> std::path::PathBuf {
        self.home.path().join(".local/share/simmer")
    }

    /// Run a one-off command with `stdin` piped in (not a terminal).
    fn run(&self, args: &[&str], stdin: &str) -> (bool, String, String) {
        use std::io::Write;
        let mut child =
            self.command().args(args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    /// Start `simmer serve` and wait until it listens; the process and its address.
    async fn serve(&self) -> (tokio::process::Child, String) {
        use tokio::io::AsyncBufReadExt;
        let mut child = tokio::process::Command::from(self.command())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut lines = tokio::io::BufReader::new(child.stderr.take().unwrap()).lines();
        let mut log = String::new();
        let addr = tokio::time::timeout(Duration::from_secs(300), async {
            while let Some(line) = lines.next_line().await.unwrap() {
                log.push_str(&line);
                log.push('\n');
                if line.contains("listening") {
                    let at = line.find("127.0.0.1:").expect("the bound address is in the line");
                    return Some(line[at..].split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ':')).next().unwrap().to_string());
                }
            }
            None
        })
        .await
        .unwrap_or(None)
        .unwrap_or_else(|| panic!("the server did not start:\n{log}"));
        // keep reading, so the server never blocks on a full pipe
        tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
        (child, addr)
    }
}

async fn stop(mut child: tokio::process::Child) {
    let pid = child.id().unwrap() as i32;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let _ = tokio::time::timeout(Duration::from_secs(20), child.wait()).await;
}

/// A fresh installation with nothing configured: the server makes its session secret, the
/// reset command (password on standard input) creates the administrator, and the administrator
/// logs in. The secret is made once: a session survives a restart.
#[tokio::test]
async fn a_fresh_server_makes_its_session_secret_and_set_admin_password_creates_the_administrator() {
    use std::os::unix::fs::PermissionsExt;
    let Some(url) = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty()) else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let Some(db) = TempDatabase::create(&url, "acct_fresh").await else { return };
    let sqlite = simmer::db::testing::sqlite_run();
    let cli = Cli { home: tempfile::tempdir().unwrap(), database_url: (!sqlite).then(|| db.url.clone()) };
    let secret_file = cli.data().join("secrets/session-secret");

    let (server, addr) = cli.serve().await;
    let http = reqwest::Client::new();
    let post = |path: &str, body: Value| http.post(format!("http://{addr}{path}")).json(&body).send();

    // the secret: made by the first start, private, and login is possible because of it
    let secret = std::fs::read_to_string(&secret_file).expect("the server made its session secret");
    assert_eq!(secret.trim().len(), 64);
    assert_eq!(std::fs::metadata(&secret_file).unwrap().permissions().mode() & 0o777, 0o600);
    let anon: Value = http.get(format!("http://{addr}/api/me")).send().await.unwrap().json().await.unwrap();
    assert_eq!((&anon["access"]["login"], &anon["login"]), (&json!(true), &json!({ "local": true, "ldap": false })));

    // nobody has an account yet
    assert_eq!(post("/api/login", json!({ "uid": "admin", "password": "first-password" })).await.unwrap().status(), 401);

    // too short: refused, nothing created
    let (ok, out, err) = cli.run(&["set-admin-password"], "short\n");
    assert!(!ok && err.contains("at least 8 characters"), "{out}{err}");
    assert!(!err.contains("short\n") && !err.contains("\"short\""), "the password is not repeated: {err}");
    assert_eq!(post("/api/login", json!({ "uid": "admin", "password": "short" })).await.unwrap().status(), 401);

    // the password on standard input (one line; the line end is not part of it)
    let (ok, out, err) = cli.run(&["set-admin-password"], "first-password\nnot part of it\n");
    assert!(ok, "{out}{err}");
    assert!(out.contains("was created"), "{out}");
    assert!(!out.contains("first-password") && !err.contains("first-password"), "the password is never printed: {out}{err}");

    let login = post("/api/login", json!({ "uid": "admin", "password": "first-password" })).await.unwrap();
    assert_eq!(login.status(), 200);
    let cookie = login.headers().get("set-cookie").unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let body: Value = login.json().await.unwrap();
    assert_eq!((&body["uid"], &body["admin"], &body["local"]), (&json!("admin"), &json!(true), &json!(true)));
    let who = |addr: String, cookie: String| {
        let http = http.clone();
        async move { http.get(format!("http://{addr}/api/me")).header("cookie", cookie).send().await.unwrap().json::<Value>().await.unwrap() }
    };
    assert_eq!(who(addr.clone(), cookie.clone()).await["uid"], "admin");
    assert_eq!(post("/api/login", json!({ "uid": "admin", "password": "not part of it" })).await.unwrap().status(), 401);

    // a restart: the same secret, so the session is still good
    stop(server).await;
    let (server, addr) = cli.serve().await;
    assert_eq!(std::fs::read_to_string(&secret_file).unwrap(), secret, "created once, reused after");
    let m = who(addr.clone(), cookie.clone()).await;
    assert_eq!((&m["uid"], &m["admin"], &m["local"]), (&json!("admin"), &json!(true), &json!(true)), "{m}");

    // a reset while the server runs: the new password works, the old one and the old session do not
    let (ok, out, err) = cli.run(&["set-admin-password"], "second-password");
    assert!(ok, "{out}{err}");
    assert!(out.contains("was changed") && !out.contains("second-password") && !err.contains("second-password"), "{out}{err}");
    assert_eq!(who(addr.clone(), cookie).await["uid"], Value::Null, "the account's sessions ended");
    let post = |path: &str, body: Value| http.post(format!("http://{addr}{path}")).json(&body).send();
    assert_eq!(post("/api/login", json!({ "uid": "admin", "password": "first-password" })).await.unwrap().status(), 401);
    assert_eq!(post("/api/login", json!({ "uid": "admin", "password": "second-password" })).await.unwrap().status(), 200);

    stop(server).await;
    db.remove().await;
}

#[test]
fn a_configured_session_secret_wins_and_no_file_is_made() {
    // `check-config` shows which one is in use without creating anything
    let home = tempfile::tempdir().unwrap();
    let (ok, out) = check_config(home.path(), &[("SIMMER_SESSION_SECRET", "0123456789abcdef0123456789abcdef")]);
    assert!(ok, "{out}");
    assert!(login_line(&out, "session secret").starts_with("session secret configured"), "{out}");
    assert!(!home.path().join(".local/share/simmer/secrets").exists());
    // with a file from an earlier start and no setting, the file is the one in use
    let data = home.path().join(".local/share/simmer");
    let made = auth::ensure_session_secret(&data).unwrap();
    let (ok, out) = check_config(home.path(), &[]);
    assert!(ok, "{out}");
    let line = login_line(&out, "session secret");
    assert!(line.starts_with("session secret automatic, kept in") && !out.contains(&made), "{out}");
}

// ----- export and import of the accounts -----------------------------------------------------------

#[tokio::test]
async fn accounts_are_exported_and_imported_as_hashes() {
    let Some(a) = env("acct_export").await else { return };
    accounts::set_admin_password(&a.pool, "password-admin").await.unwrap();
    accounts::create(&a.pool, "Uma", "password-u", "user").await.unwrap();

    let doc = simmer::user_state::export(&a.pool).await.unwrap();
    assert_eq!((&doc["format"], &doc["version"]), (&json!("recipe-server-user-state"), &json!(simmer::user_state::EXPORT_VERSION_WITHOUT_PLAN)));
    assert!(doc.get("user_preferences").is_none(), "no colour themes: they are kept by each browser");
    let rows = doc["accounts"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| (r["name"].as_str().unwrap(), r["role"].as_str().unwrap())).collect::<Vec<_>>(), [("admin", "admin"), ("Uma", "user")]);
    for r in rows {
        assert!(r["password_hash"].as_str().unwrap().starts_with("$argon2id$v=19$m="), "{r}");
        assert!(chrono::DateTime::parse_from_rfc3339(r["created_at"].as_str().unwrap()).is_ok() && chrono::DateTime::parse_from_rfc3339(r["updated_at"].as_str().unwrap()).is_ok());
    }
    let text = doc.to_string();
    assert!(!text.contains("password-admin") && !text.contains("password-u"), "hashes only, never a password");

    // into an empty database: the same people log in with the same passwords
    let Some(b) = env("acct_import").await else { return };
    let report = simmer::user_state::import(&b.pool, &doc).await.unwrap();
    assert_eq!((report.accounts, report.accounts_inserted, report.accounts_updated, report.preferences_ignored), (2, 2, 0, 0));
    assert_eq!(login(&b, "admin", "password-admin").await.1["admin"], true);
    let (uma, body) = login(&b, "uma", "password-u").await;
    assert_eq!((&body["uid"], &body["admin"]), (&json!("Uma"), &json!(false)));
    assert_eq!(simmer::user_state::export(&b.pool).await.unwrap()["accounts"], doc["accounts"], "the hashes and the times are carried over as they are");

    // importing again replaces: the file's password is back, and the account's sessions end
    accounts::set_password(&b.pool, "uma", "password-changed").await.unwrap();
    accounts::create(&b.pool, "kept", "password-k", "user").await.unwrap();
    assert!(!alive(&b, &uma).await);
    let (uma, _) = login(&b, "uma", "password-changed").await;
    let report = simmer::user_state::import(&b.pool, &doc).await.unwrap();
    assert_eq!((report.accounts, report.accounts_inserted, report.accounts_updated), (2, 0, 2));
    assert!(!alive(&b, &uma).await, "an imported account's sessions end");
    assert_eq!(try_login(&b, "uma", "password-changed").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(try_login(&b, "uma", "password-u").await.status, StatusCode::OK);
    assert_eq!(try_login(&b, "kept", "password-k").await.status, StatusCode::OK, "an account the file does not name is kept");

    // an older export (version 1: saved colour themes, no accounts) still imports; the themes
    // are ignored and no account is touched
    let old = json!({ "format": "recipe-server-user-state", "version": 1, "exported_at": "2026-01-01T00:00:00+00:00",
        "user_preferences": [{ "uid": "olduser", "prefs": { "palette": "plum", "mode": "dark" }, "updated_at": "2026-01-01T00:00:00+00:00" }] });
    let report = simmer::user_state::import(&b.pool, &old).await.unwrap();
    assert_eq!((report.preferences_ignored, report.accounts), (1, 0));
    assert_eq!(accounts::list(&b.pool).await.unwrap().len(), 3);
    // a version this build does not know, and unusable accounts: refused, nothing written
    let mut newer = doc.clone();
    newer["version"] = json!(simmer::user_state::EXPORT_VERSION + 1);
    assert_eq!(simmer::user_state::import(&b.pool, &newer).await.unwrap_err().code(), "bad_request");
    for bad in [
        json!([{ "name": "eve", "password_hash": "password-in-the-clear", "role": "user" }]),
        json!([{ "name": "eve", "password_hash": doc["accounts"][0]["password_hash"], "role": "root" }]),
        json!([{ "name": "admin", "password_hash": doc["accounts"][0]["password_hash"], "role": "user" }]),
        json!("accounts"),
    ] {
        let mut d = doc.clone();
        d["accounts"] = bad;
        let e = simmer::user_state::import(&b.pool, &d).await.unwrap_err();
        assert_eq!(e.code(), "bad_request");
        assert!(!e.to_string().contains("password-in-the-clear"), "{e}");
    }
    assert_eq!(accounts::list(&b.pool).await.unwrap().len(), 3, "a refused file writes nothing");

    // the CLI: export-user-state prints the accounts, import-user-state reads them
    let home = tempfile::tempdir().unwrap();
    let run = |url: &str, args: &[&str], stdin: &str| {
        use std::io::Write;
        let mut child = std::process::Command::new(BIN)
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", home.path())
            .env("DATABASE_URL", url)
            .env("REPO_DIR", home.path().join("no-clone"))
            .env("RUST_LOG", "warn")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let exported: Value = serde_json::from_str(&run(&a.db.url, &["export-user-state"], "")).unwrap();
    assert_eq!(exported["accounts"], doc["accounts"]);
    let Some(c) = env("acct_import_cli").await else { return };
    let report: Value = serde_json::from_str(&run(&c.db.url, &["import-user-state", "-"], &exported.to_string())).unwrap();
    assert_eq!((&report["accounts"], &report["accounts_inserted"]), (&json!(2), &json!(2)));
    assert_eq!(try_login(&c, "admin", "password-admin").await.status, StatusCode::OK);

    a.done().await;
    b.done().await;
    c.done().await;
}

/// The accounts are user state: dropping and rebuilding `public` (how a Postgres index is
/// rebuilt) leaves them alone, and everybody is logged out by it, as before.
#[tokio::test]
async fn accounts_survive_dropping_and_rebuilding_public() {
    if std::env::var("TEST_DATABASE_URL").is_err() {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    }
    if simmer::db::testing::skip_on_sqlite("DROP SCHEMA public (how a Postgres index is rebuilt); a SQLite file has no schemas, and nothing drops its tables") {
        return;
    }
    let Some(e) = env("acct_rebuild").await else { return };
    accounts::set_admin_password(&e.pool, "password-admin").await.unwrap();
    accounts::create(&e.pool, "uma", "password-u", "user").await.unwrap();
    let (before, _) = login(&e, "admin", "password-admin").await;
    let stored = simmer::db::testing::strings(&e.pool, "SELECT password_hash FROM user_state.accounts ORDER BY name_key", &[]).await;

    simmer::db::testing::execute(&e.pool, "DROP SCHEMA public CASCADE", &[]).await;
    simmer::db::testing::execute(&e.pool, "CREATE SCHEMA public", &[]).await;
    simmer::db::migrate(&e.pool).await.expect("the accounts migration reruns against the table that is still there");
    assert_eq!(simmer::db::testing::strings(&e.pool, "SELECT password_hash FROM user_state.accounts ORDER BY name_key", &[]).await, stored);
    assert_eq!(accounts::list(&e.pool).await.unwrap().len(), 2);
    assert!(!alive(&e, &before).await, "a rebuilt database logs everyone out (a new global epoch)");
    assert_eq!(login(&e, "admin", "password-admin").await.1["admin"], true);
    assert_eq!(try_login(&e, "uma", "password-u").await.status, StatusCode::OK);
    simmer::db::migrate(&e.pool).await.unwrap();
    e.done().await;
}

/// On SQLite the accounts are in a table of their own that an index rebuild (emptying the
/// index tables) never touches; on both backends the table holds a hash, never the password.
#[tokio::test]
async fn the_table_holds_a_hash_and_never_the_password() {
    let Some(e) = env("acct_table").await else { return };
    accounts::create(&e.pool, "Uma", "password-u", "user").await.unwrap();
    let table = accounts_table(&e.pool);
    let rows = simmer::db::testing::strings(&e.pool, &format!("SELECT name_key || '|' || name || '|' || role || '|' || password_hash FROM {table}"), &[]).await;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].starts_with("uma|Uma|user|$argon2id$v=19$m=19456,t=2,p=1$"), "{}", rows[0]);
    assert!(!rows[0].contains("password-u"));
    // the index tables are emptied by a rebuild; this one is not among them
    simmer::db::testing::truncate(&e.pool, &["recipes", "repo_state", "operations"], "RESTART IDENTITY CASCADE").await;
    assert_eq!(accounts::list(&e.pool).await.unwrap().len(), 1);
    e.done().await;
}

/// Started without a server's settings (a plain shell on a host where Simmer runs as a service)
/// the command says where the server is, before it asks for a password.
#[test]
fn the_command_without_an_installation_says_how_to_reach_the_server() {
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(BIN)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home.path())
        .arg("set-admin-password")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("there is no Simmer data in"), "{err}");
    assert!(err.contains("sudo simmer-admin set-admin-password"), "{err}");
    assert!(err.contains("docker exec -it <container> simmer set-admin-password"), "{err}");
    assert!(!err.to_lowercase().contains("password:"), "nothing is asked first: {err}");
    assert!(!home.path().join(".local/share/simmer").exists(), "nothing is created");
}
