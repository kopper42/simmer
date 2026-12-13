//! `AuthState::validate` for local-account sessions: the production wiring reads the session
//! epochs and the account's role in one query (plan 2.3.1). Every outcome must be the one the
//! two separate reads give, on the very next request, with no cache: each case is checked
//! against the folded state (`AuthState::new`) and against a state whose epoch store cannot
//! fold (the same table, read the old way).
//!
//! Needs TEST_DATABASE_URL (skips without it); runs on both backends, one database per test.

use std::sync::Arc;

use simmer::accounts;
use simmer::auth::{AuthState, EpochStore, Epochs, PgEpochStore, Session, SessionCheck, SessionSource};
use simmer::config::Config;
use simmer::db::testing::TempDatabase;
use simmer::db::Pool;
use simmer::error::AppResult;
use simmer::ldap::{AuthzPolicy, BoxFut, LdapMethod};
use simmer::ldap::fake::FakeDirectory;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The database epoch store without the one-query read: what `validate` did before.
struct Unfolded(PgEpochStore);

impl EpochStore for Unfolded {
    fn current<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<Epochs>> {
        self.0.current(uid)
    }
    fn bump_user<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<i64>> {
        self.0.bump_user(uid)
    }
    fn bump_global(&self) -> BoxFut<'_, AppResult<i64>> {
        self.0.bump_global()
    }
}

struct Env {
    pool: Pool,
    db: TempDatabase,
    folded: AuthState,
    unfolded: AuthState,
}

async fn env(tag: &str) -> Option<Env> {
    let base = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty())?;
    let db = TempDatabase::create(&base, tag).await?;
    let pool = simmer::db::connect_and_migrate(&db.url).await.unwrap();
    let cfg = Config::for_tests(&db.url);
    let mut folded = AuthState::new(&cfg, pool.clone());
    folded.local = Some(pool.clone());
    folded.directory = Arc::new(FakeDirectory::new());
    let unfolded = AuthState::with_parts(AuthzPolicy::from_config(&cfg), cfg.security.authz_recheck_secs, Arc::new(FakeDirectory::new()), Arc::new(Unfolded(PgEpochStore::new(pool.clone()))))
        .with_local(pool.clone())
        .with_ldap(LdapMethod::from_config(&cfg));
    Some(Env { pool, db, folded, unfolded })
}

impl Env {
    /// A session as a login would issue it now.
    async fn session(&self, uid: &str, password: &str) -> Session {
        let out = self.folded.login(uid, password).await.unwrap();
        assert_eq!(out.source, SessionSource::Local);
        Session { uid: out.uid, csrf: "c".into(), iat: 0, exp: u64::MAX, uep: out.epochs.user, gep: out.epochs.global, admin: out.admin, src: out.source }
    }

    /// Both states give the same answer; that answer.
    async fn check(&self, s: &Session) -> SessionCheck {
        let a = self.folded.validate(s).await;
        let b = self.unfolded.validate(s).await;
        match (&a, &b) {
            (SessionCheck::Unavailable(_), SessionCheck::Unavailable(_)) => {}
            _ => assert_eq!(a, b, "the one-query read and the two reads agree"),
        }
        a
    }

    async fn done(self) {
        self.pool.close().await;
        self.db.remove().await;
    }
}

fn table(pool: &Pool) -> &'static str {
    pool.pick("user_state.accounts", "user_state_accounts")
}

async fn exec(pool: &Pool, sql: String) {
    simmer::db::testing::execute(pool, &sql, &[]).await;
}

#[tokio::test]
async fn the_production_wiring_reads_epochs_and_role_in_one_query() {
    let _g = DB_LOCK.lock().await;
    let Some(e) = env("sv_fold").await else { return };
    let store = PgEpochStore::new(e.pool.clone());
    assert!(store.current_with_role("dave", &e.pool).is_some(), "same pool: one query");
    assert!(store.current_with_role("Dave", &e.pool).is_none(), "not a key: the two reads");
    let other = TempDatabase::create(&std::env::var("TEST_DATABASE_URL").unwrap(), "sv_fold2").await.unwrap();
    let other_pool = simmer::db::connect_and_migrate(&other.url).await.unwrap();
    assert!(store.current_with_role("dave", &other_pool).is_none(), "another database: the two reads");
    other_pool.close().await;
    other.remove().await;
    e.done().await;
}

#[tokio::test]
async fn every_change_takes_effect_on_the_next_request() {
    let _g = DB_LOCK.lock().await;
    let Some(e) = env("sv_next").await else { return };
    accounts::create(&e.pool, "dave", "password-1", "user").await.unwrap();
    accounts::create(&e.pool, "erin", "password-e", "admin").await.unwrap();

    // valid, with the role in the table
    let s = e.session("dave", "password-1").await;
    assert_eq!(e.check(&s).await, SessionCheck::Valid { admin: false });
    // no per-user epoch row: epoch 0
    exec(&e.pool, "DELETE FROM session_epochs WHERE uid = 'dave'".into()).await;
    assert_eq!(e.check(&s).await, SessionCheck::Invalid("session was revoked"), "{} is not 0", s.uep);
    let s = e.session("dave", "password-1").await;
    assert_eq!(s.uep, 0);
    assert_eq!(e.check(&s).await, SessionCheck::Valid { admin: false });
    let admin = e.session("erin", "password-e").await;
    assert_eq!(e.check(&admin).await, SessionCheck::Valid { admin: true });

    // a revoked session
    e.folded.revoke_user("dave").await.unwrap();
    assert_eq!(e.check(&s).await, SessionCheck::Invalid("session was revoked"));
    assert_eq!(e.check(&admin).await, SessionCheck::Valid { admin: true }, "nobody else's");

    // a changed password (raises the epoch)
    let s = e.session("dave", "password-1").await;
    accounts::set_password(&e.pool, "dave", "password-2").await.unwrap();
    assert_eq!(e.check(&s).await, SessionCheck::Invalid("session was revoked"));

    // a changed role through the accounts module (raises the epoch)
    let s = e.session("dave", "password-2").await;
    accounts::set_role(&e.pool, "dave", "admin").await.unwrap();
    assert_eq!(e.check(&s).await, SessionCheck::Invalid("session was revoked"));

    // a role changed in the table without an epoch change: the live role, next request
    let s = e.session("dave", "password-2").await;
    assert_eq!(e.check(&s).await, SessionCheck::Valid { admin: true });
    exec(&e.pool, format!("UPDATE {} SET role = 'user' WHERE name_key = 'dave'", table(&e.pool))).await;
    assert_eq!(e.check(&s).await, SessionCheck::Valid { admin: false });

    // a deleted account without an epoch change
    exec(&e.pool, format!("DELETE FROM {} WHERE name_key = 'dave'", table(&e.pool))).await;
    assert_eq!(e.check(&s).await, SessionCheck::Invalid("the account no longer exists"));

    // a deleted account through the accounts module (raises the epoch first)
    let s = e.session("erin", "password-e").await;
    accounts::create(&e.pool, "fay", "password-f", "admin").await.unwrap();
    accounts::remove(&e.pool, "erin").await.unwrap();
    assert_eq!(e.check(&s).await, SessionCheck::Invalid("session was revoked"));

    // every session ends
    let s = e.session("fay", "password-f").await;
    e.folded.revoke_all().await.unwrap();
    assert_eq!(e.check(&s).await, SessionCheck::Invalid("session was revoked"));
    e.done().await;
}

#[tokio::test]
async fn a_missing_global_epoch_is_recreated_and_ends_the_session() {
    let _g = DB_LOCK.lock().await;
    let Some(e) = env("sv_global").await else { return };
    accounts::create(&e.pool, "dave", "password-1", "user").await.unwrap();
    let s = e.session("dave", "password-1").await;
    exec(&e.pool, "DELETE FROM session_epochs WHERE uid = '*'".into()).await;
    // the folded read recreates the row (a new random epoch) ...
    assert_eq!(e.folded.validate(&s).await, SessionCheck::Invalid("session was revoked"));
    // ... and the old read finds it and agrees
    assert_eq!(e.check(&s).await, SessionCheck::Invalid("session was revoked"));
    let fresh = e.session("dave", "password-1").await;
    assert_ne!(fresh.gep, s.gep);
    assert_eq!(e.check(&fresh).await, SessionCheck::Valid { admin: false });
    e.done().await;
}

#[tokio::test]
async fn other_sessions_and_switched_off_accounts_are_unchanged() {
    let _g = DB_LOCK.lock().await;
    let Some(mut e) = env("sv_other").await else { return };
    accounts::create(&e.pool, "dave", "password-1", "user").await.unwrap();
    let s = e.session("dave", "password-1").await;

    // a directory session of a name that has a local account is not read with the account:
    // the directory rules apply as before (here the method of the test settings), and the
    // two states agree
    let mut dir = s.clone();
    dir.src = SessionSource::Directory;
    e.check(&dir).await;
    let mut reserved = dir.clone();
    reserved.uid = "admin".into();
    reserved.uep = 0;
    assert_eq!(e.check(&reserved).await, SessionCheck::Invalid("the name is reserved for the local administrator"));

    // local accounts switched off: the session is not a login
    e.folded.local = None;
    e.unfolded.local = None;
    assert_eq!(e.check(&s).await, SessionCheck::Invalid("local accounts are switched off"));
    e.done().await;
}

#[tokio::test]
async fn a_database_that_cannot_be_asked_is_unavailable() {
    let _g = DB_LOCK.lock().await;
    let Some(e) = env("sv_down").await else { return };
    accounts::create(&e.pool, "dave", "password-1", "user").await.unwrap();
    let s = e.session("dave", "password-1").await;
    e.pool.close().await;
    match e.folded.validate(&s).await {
        SessionCheck::Unavailable(m) => assert!(m.starts_with("session store unavailable: "), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(e.check(&s).await, SessionCheck::Unavailable(_)));
    e.db.remove().await;
}
