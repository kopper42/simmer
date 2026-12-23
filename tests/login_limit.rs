//! The login limit through `POST /api/login` (docs/LOGIN.md, "Too many attempts"): IPv6 by
//! /64, the limit per name across addresses, the addresses a name has logged in from (kept in
//! the database, so a restart keeps them), and `Retry-After`. The limiter's own rules, the
//! bound of its table included, are unit tests in `src/auth.rs`.
//!
//! Needs TEST_DATABASE_URL (skips without it) and runs on both backends. Every test has a
//! database of its own. Requests carry a socket peer (`ConnectInfo`), as real ones do; no
//! proxy is trusted, so the peer is the client address.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::auth::{self, AuthState};
use simmer::config::Config;
use simmer::db::testing::{self, TempDatabase};
use simmer::db::Pool;
use simmer::service::AppService;
use tower::ServiceExt;

struct Env {
    app: Router,
    pool: Pool,
    cfg: Config,
    db: TempDatabase,
}

/// A server on a database of its own, with the accounts `alice`, `bob`, `carol` and `admin`
/// (password `password-<name>`), local accounts only.
async fn env(tag: &str) -> Option<Env> {
    let Some(base) = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty()) else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return None;
    };
    let db = TempDatabase::create(&base, tag).await?;
    let pool = simmer::db::connect_and_migrate(&db.url).await.unwrap();
    let cfg = Config::for_tests(&db.url);
    for name in ["alice", "bob", "carol", "mallory"] {
        simmer::accounts::create(&pool, name, &format!("password-{name}"), "user").await.unwrap();
    }
    simmer::accounts::set_admin_password(&pool, "password-admin").await.unwrap();
    let app = server(&pool, &cfg);
    Some(Env { app, pool, cfg, db })
}

/// A new service on the same database: what a restart gives (the limiter's memory is empty).
fn server(pool: &Pool, cfg: &Config) -> Router {
    let mut svc = AppService::from_parts(pool.clone(), cfg.clone());
    svc.auth = Arc::new(AuthState::new(cfg, pool.clone()).with_ldap(simmer::ldap::LdapMethod::Off));
    simmer::routes::app(svc)
}

impl Env {
    async fn done(self) {
        self.pool.close().await;
        self.db.remove().await;
    }

    fn restart(&mut self) {
        self.app = server(&self.pool, &self.cfg);
    }

    async fn known_rows(&self, name: &str) -> i64 {
        let t = self.pool.pick("user_state.login_known_address", "user_state_login_known_address");
        testing::int(&self.pool, &format!("SELECT count(*) FROM {t} WHERE name_key = $1"), &[name]).await
    }
}

/// One login attempt from `ip`: the status and the `Retry-After` header, if any.
async fn attempt(e: &Env, ip: &str, uid: &str, password: &str) -> (StatusCode, Option<u64>) {
    let peer: SocketAddr = match ip.parse::<std::net::IpAddr>().unwrap() {
        std::net::IpAddr::V4(a) => SocketAddr::from((a, 50000)),
        std::net::IpAddr::V6(a) => SocketAddr::from((a, 50000)),
    };
    let body = json!({ "uid": uid, "password": password }).to_string();
    let mut req = Request::builder().method("POST").uri("/api/login").header("content-type", "application/json").body(Body::from(body)).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer));
    let resp = e.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let retry = resp.headers().get(header::RETRY_AFTER).map(|v| v.to_str().unwrap().parse::<u64>().unwrap());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    if status == StatusCode::TOO_MANY_REQUESTS {
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["error"]["code"], "busy", "{v}");
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.starts_with("too many login attempts; try again in "), "one message for every limit: {msg}");
    }
    (status, retry)
}

async fn wrong(e: &Env, ip: &str, uid: &str) -> StatusCode {
    attempt(e, ip, uid, "not-the-password").await.0
}

async fn right(e: &Env, ip: &str, uid: &str) -> StatusCode {
    attempt(e, ip, uid, &format!("password-{uid}")).await.0
}

/// Make `n` wrong attempts for `uid` from fresh IPv4 addresses of `net` (`198.51.100`), each
/// address used once; every one must reach the password check.
async fn fill_name(e: &Env, net: &str, uid: &str, n: u32) {
    for i in 0..n {
        assert_eq!(wrong(e, &format!("{net}.{}", i + 1), uid).await, StatusCode::UNAUTHORIZED, "attempt {i} from a fresh address");
    }
}

#[tokio::test]
async fn fresh_ipv6_addresses_of_one_64_share_one_limit() {
    let Some(e) = env("ll_v6").await else { return };
    // a new address of the same /64 for every guess
    for i in 0..auth::LOGIN_RATE_MAX_PER_USER {
        assert_eq!(wrong(&e, &format!("2001:db8:1:2::{:x}", i + 1), "alice").await, StatusCode::UNAUTHORIZED);
    }
    let (st, retry) = attempt(&e, "2001:db8:1:2:ffff::1", "alice", "password-alice").await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "a fresh address in the same /64 is the same address");
    assert!(matches!(retry, Some(s) if (1..=auth::LOGIN_RATE_WINDOW_SECS).contains(&s)), "{retry:?}");
    // another /64 is another address
    assert_eq!(right(&e, "2001:db8:1:3::1", "alice").await, StatusCode::OK);
    // two people behind the refused /64 still log in, each from an address of their own
    assert_eq!(right(&e, "2001:db8:1:2::b0b", "bob").await, StatusCode::OK);
    assert_eq!(right(&e, "2001:db8:1:2::ca4", "carol").await, StatusCode::OK);
    // an IPv4-mapped address is its IPv4 address
    for _ in 0..auth::LOGIN_RATE_MAX_PER_USER {
        assert_eq!(wrong(&e, "192.0.2.7", "bob").await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(wrong(&e, "::ffff:192.0.2.7", "bob").await, StatusCode::TOO_MANY_REQUESTS);
    e.done().await;
}

#[tokio::test]
async fn a_refused_address_does_not_lock_the_name_for_another_address() {
    let Some(e) = env("ll_other").await else { return };
    for _ in 0..auth::LOGIN_RATE_MAX_PER_USER {
        assert_eq!(wrong(&e, "198.51.100.1", "alice").await, StatusCode::UNAUTHORIZED);
    }
    // the address keeps guessing; only its first 8 count against the name
    for _ in 0..20 {
        assert_eq!(wrong(&e, "198.51.100.1", "alice").await, StatusCode::TOO_MANY_REQUESTS);
    }
    assert_eq!(right(&e, "198.51.100.2", "alice").await, StatusCode::OK, "alice from another address");
    e.done().await;
}

#[tokio::test]
async fn many_addresses_one_name_are_refused_after_the_name_limit() {
    let Some(e) = env("ll_name").await else { return };
    fill_name(&e, "198.51.100", "admin", auth::LOGIN_RATE_MAX_PER_NAME).await;
    for ip in ["203.0.113.1", "2001:db8:77::1"] {
        let (st, retry) = attempt(&e, ip, "admin", "password-admin").await;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "the right password from a new place is refused too");
        assert!(matches!(retry, Some(s) if (1..=auth::LOGIN_RATE_NAME_WINDOW_SECS).contains(&s)), "Retry-After at most the window: {retry:?}");
    }
    // other names are not touched
    assert_eq!(right(&e, "203.0.113.1", "bob").await, StatusCode::OK);
    e.done().await;
}

#[tokio::test]
async fn a_known_address_is_spared_and_not_counted_also_after_a_restart() {
    let Some(mut e) = env("ll_known").await else { return };
    // the owner logs in from home (an IPv4 address and an IPv6 /64)
    assert_eq!(right(&e, "192.0.2.50", "admin").await, StatusCode::OK);
    assert_eq!(right(&e, "2001:db8:5:5::1", "admin").await, StatusCode::OK);
    assert_eq!(e.known_rows("admin").await, 2);
    // those two logins came from places not known yet, so they counted against the name; the
    // mistakes from home now do not: 6 here, and strangers still get the 18 that are left
    for _ in 0..6 {
        assert_eq!(wrong(&e, "192.0.2.50", "admin").await, StatusCode::UNAUTHORIZED);
    }
    fill_name(&e, "198.51.100", "admin", auth::LOGIN_RATE_MAX_PER_NAME - 2).await;
    assert_eq!(wrong(&e, "198.51.100.200", "admin").await, StatusCode::TOO_MANY_REQUESTS, "the name is full for strangers");
    // the owner still gets in from home: the same address, and another address of the same /64
    assert_eq!(right(&e, "192.0.2.50", "admin").await, StatusCode::OK);
    assert_eq!(right(&e, "2001:db8:5:5::abcd", "admin").await, StatusCode::OK);

    // a restart forgets the counts but not the places: the stranger fills the name again
    e.restart();
    fill_name(&e, "198.51.101", "admin", auth::LOGIN_RATE_MAX_PER_NAME).await;
    assert_eq!(right(&e, "203.0.113.9", "admin").await, StatusCode::TOO_MANY_REQUESTS, "a new place is refused");
    assert_eq!(right(&e, "192.0.2.50", "admin").await, StatusCode::OK, "home is still known after the restart");
    assert_eq!(right(&e, "2001:db8:5:5::2", "admin").await, StatusCode::OK);
    e.done().await;
}

#[tokio::test]
async fn an_attacker_cannot_make_their_address_known_without_the_password() {
    let Some(e) = env("ll_attacker").await else { return };
    // wrong guesses, and a login to the attacker's own account, from the attacker's /64
    for _ in 0..4 {
        assert_eq!(wrong(&e, "2001:db8:66::1", "alice").await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(right(&e, "2001:db8:66::1", "mallory").await, StatusCode::OK);
    assert_eq!(e.known_rows("alice").await, 0, "a wrong password remembers nothing");
    assert_eq!(e.known_rows("mallory").await, 1);
    // the attacker's /64 is a stranger for alice: once the name is full it is refused (by the
    // limit per name: its own limit per address + name is at 4 of 8)
    fill_name(&e, "198.51.100", "alice", auth::LOGIN_RATE_MAX_PER_NAME - 4).await;
    assert_eq!(wrong(&e, "2001:db8:66::2", "alice").await, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(right(&e, "2001:db8:66::2", "mallory").await, StatusCode::OK, "while mallory's own place is known for mallory");
    // a removed account's places go with it
    simmer::accounts::remove(&e.pool, "mallory").await.unwrap();
    assert_eq!(e.known_rows("mallory").await, 0);
    e.done().await;
}

#[tokio::test]
async fn the_known_places_keep_32_per_name_for_180_days() {
    let Some(e) = env("ll_keep").await else { return };
    let (keep, age) = (auth::KNOWN_ADDR_KEEP, auth::KNOWN_ADDR_MAX_AGE_SECS as i64);
    let now = 2_000_000_000_i64;
    for i in 0..40 {
        simmer::db::known_logins::remember(&e.pool, "alice", &format!("192.0.2.{i}"), now + i, keep, now - age).await.unwrap();
    }
    simmer::db::known_logins::remember(&e.pool, "bob", "192.0.2.1", now, keep, now - age).await.unwrap();
    assert_eq!(e.known_rows("alice").await, keep, "the most recent 32 are kept");
    assert!(!simmer::db::known_logins::is_known(&e.pool, "alice", "192.0.2.7", now - age).await.unwrap(), "the oldest went");
    assert!(simmer::db::known_logins::is_known(&e.pool, "alice", "192.0.2.39", now - age).await.unwrap());
    assert!(simmer::db::known_logins::is_known(&e.pool, "bob", "192.0.2.1", now - age).await.unwrap(), "another name keeps its own");
    // a place not used for 180 days no longer counts, and goes at the next login of the name
    let later = now + age + 100;
    assert!(!simmer::db::known_logins::is_known(&e.pool, "bob", "192.0.2.1", later - age).await.unwrap());
    simmer::db::known_logins::remember(&e.pool, "bob", "192.0.2.2", later, keep, later - age).await.unwrap();
    assert_eq!(e.known_rows("bob").await, 1);
    // a login again moves a place forward
    simmer::db::known_logins::remember(&e.pool, "bob", "192.0.2.2", later + 5, keep, later - age).await.unwrap();
    assert_eq!(e.known_rows("bob").await, 1);
    e.done().await;
}
