//! Encrypted connections to PostgreSQL (`sslmode` in the database address).
//!
//! Two parts:
//! - against the ordinary dev PostgreSQL of `TEST_DATABASE_URL`, which has no TLS: `require`
//!   refuses with a clear message and `prefer` connects unencrypted. Skipped on SQLite.
//! - against a throwaway PostgreSQL with ssl=on and a certificate made for the check
//!   (`dev/pg-tls-live.sh` starts it): `require` is really encrypted, `verify-full` checks the
//!   certificate authority and the host name, `disable` still works. Skipped unless the
//!   directory that script writes is there: `SIMMER_PG_TLS_TEST`, or `pg-tls-live/` in the
//!   build directory. It holds `host`, `other-host` (a second name of the same server that the
//!   certificate does not carry), `ca.crt` and `other-ca.crt`.

use std::path::PathBuf;

use simmer::db::{self, probe, testing, Pool};

const TLS_PASSWORD: &str = "tls-check-password";

/// The URL of the dev PostgreSQL, or `None` (with a "skipped" line) on SQLite or without one.
fn plain_pg_url() -> Option<String> {
    let url = std::env::var("TEST_DATABASE_URL").ok().filter(|u| !u.is_empty());
    match url {
        Some(u) if u.starts_with("postgres") => Some(u),
        Some(_) => {
            eprintln!("skipped on SQLite: this is about connections to a PostgreSQL server");
            None
        }
        None => {
            eprintln!("skipped: TEST_DATABASE_URL is not set");
            None
        }
    }
}

fn with_param(url: &str, param: &str) -> String {
    format!("{url}{}{param}", if url.contains('?') { '&' } else { '?' })
}

/// Is the pool's own connection encrypted? Asked of the server.
async fn encrypted(pool: &Pool) -> bool {
    testing::flag(pool, "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()", &[]).await
}

/// The password of a postgres:// address, to check that no message repeats it.
fn password_of(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let userinfo = rest.split_once('@').map(|(u, _)| u).unwrap_or("");
    userinfo.split_once(':').map(|(_, p)| p.to_string()).unwrap_or_default()
}

/// Connecting fails, at start (the message the server prints) and in the setup screen's
/// Test (the message shown there); both are returned, and neither may contain the password.
async fn refused(url: &str) -> (String, String) {
    let at_start = match db::connect(url).await {
        Ok(_) => panic!("connected, but should have been refused: {}", url.replace(&password_of(url), "***")),
        Err(e) => e.to_string(),
    };
    let in_setup = probe::probe(url).await.expect_err("the setup screen's Test should fail");
    let password = password_of(url);
    assert!(!password.is_empty());
    assert!(!at_start.contains(&password), "the start message repeats the password: {at_start}");
    assert!(!in_setup.contains(&password), "the setup message repeats the password: {in_setup}");
    eprintln!("refused as expected\n  at start: {at_start}\n  in setup: {in_setup}");
    (at_start, in_setup)
}

#[tokio::test]
async fn server_without_tls() {
    let Some(url) = plain_pg_url() else { return };

    // prefer (also what an address without sslmode means) falls back to a plain connection:
    // it never guarantees encryption, which is why the documents name require and verify-full
    let pool = db::connect(&with_param(&url, "sslmode=prefer")).await.expect("prefer connects to a server without TLS");
    assert!(!encrypted(&pool).await, "a server without TLS cannot have given an encrypted connection");
    pool.close().await;

    // require must not fall back
    let (at_start, in_setup) = refused(&with_param(&url, "sslmode=require")).await;
    assert!(at_start.to_lowercase().contains("tls"), "the start message should say that TLS failed: {at_start}");
    assert!(in_setup.contains("encrypted connection"), "the setup message should say the encrypted connection failed: {in_setup}");
}

struct TlsServer {
    host: String,
    other_host: String,
    dir: PathBuf,
}

fn tls_server() -> Option<TlsServer> {
    let dir = match std::env::var("SIMMER_PG_TLS_TEST").ok().filter(|d| !d.is_empty()) {
        Some(d) => PathBuf::from(d),
        None => match std::env::var("CARGO_TARGET_DIR").ok().filter(|d| !d.is_empty()) {
            Some(t) => PathBuf::from(t).join("pg-tls-live"),
            None => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/pg-tls-live"),
        },
    };
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    match (read("host"), read("other-host")) {
        (Some(host), Some(other_host)) => Some(TlsServer { host, other_host, dir }),
        _ => {
            eprintln!("skipped: no TLS PostgreSQL to check against (dev/pg-tls-live.sh starts one; or set SIMMER_PG_TLS_TEST)");
            None
        }
    }
}

impl TlsServer {
    fn url(&self, host: &str, params: &str) -> String {
        format!("postgres://recipes:{TLS_PASSWORD}@{host}/tls_check?{params}")
    }
    fn cert(&self, name: &str) -> String {
        self.dir.join(name).display().to_string()
    }
}

#[tokio::test]
async fn server_with_tls() {
    let Some(s) = tls_server() else { return };

    // (a) require: encrypted, the certificate not checked (its authority is unknown here)
    let pool = db::connect(&s.url(&s.host, "sslmode=require")).await.expect("require connects to a TLS server");
    assert!(encrypted(&pool).await, "sslmode=require gave an unencrypted connection");
    pool.close().await;

    // prefer against a TLS server is encrypted too (but only because the server offers it)
    let pool = db::connect(&s.url(&s.host, "sslmode=prefer")).await.expect("prefer connects");
    assert!(encrypted(&pool).await, "sslmode=prefer did not use the TLS the server offers");
    pool.close().await;

    // (b) verify-full with the authority that signed the certificate, and the name in it
    let ca = s.cert("ca.crt");
    let pool = db::connect(&s.url(&s.host, &format!("sslmode=verify-full&sslrootcert={ca}"))).await.expect("verify-full with the right authority connects");
    assert!(encrypted(&pool).await);
    pool.close().await;
    // the setup screen's Test agrees
    let found = probe::probe(&s.url(&s.host, &format!("sslmode=verify-full&sslrootcert={ca}"))).await.expect("setup Test with verify-full");
    assert_eq!(found.backend, "postgres");

    // ... with an authority that did not sign it
    let other = s.cert("other-ca.crt");
    let (at_start, in_setup) = refused(&s.url(&s.host, &format!("sslmode=verify-full&sslrootcert={other}"))).await;
    assert!(at_start.to_lowercase().contains("tls"), "{at_start}");
    assert!(in_setup.contains("encrypted connection"), "{in_setup}");
    // ... with no authority given: the system's own do not know the throwaway one
    refused(&s.url(&s.host, "sslmode=verify-full")).await;
    // ... reached under a name the certificate does not carry
    let (at_start, in_setup) = refused(&s.url(&s.other_host, &format!("sslmode=verify-full&sslrootcert={ca}"))).await;
    assert!(at_start.to_lowercase().contains("tls"), "{at_start}");
    assert!(in_setup.contains("encrypted connection"), "{in_setup}");
    // verify-ca checks the authority only, so that other name is accepted there
    let pool = db::connect(&s.url(&s.other_host, &format!("sslmode=verify-ca&sslrootcert={ca}"))).await.expect("verify-ca does not check the name");
    assert!(encrypted(&pool).await);
    pool.close().await;

    // (c) disable still works against a server that allows plain connections
    let pool = db::connect(&s.url(&s.host, "sslmode=disable")).await.expect("disable connects");
    assert!(!encrypted(&pool).await, "sslmode=disable gave an encrypted connection");
    pool.close().await;
}
