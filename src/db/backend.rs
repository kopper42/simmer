//! The two backends behind [`Pool`], [`Conn`], [`Tx`] and [`PoolConn`], and what the query
//! code needs to be written once for both: the `on_pool!` / `on_conn!` macros (in `mod.rs`)
//! and the row reader [`RowX`].

use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row, SqliteConnection, SqlitePool};
use uuid::Uuid;

/// Which database a pool or connection talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Postgres,
    Sqlite,
}

impl Backend {
    /// The backend a database URL names: `sqlite:...` is SQLite, anything else is Postgres
    /// (`postgres://` and `postgresql://`; a wrong URL is refused by the Postgres driver, as
    /// before).
    pub fn of_url(url: &str) -> Backend {
        if url.trim_start().starts_with("sqlite:") { Backend::Sqlite } else { Backend::Postgres }
    }
}

/// The connection pool.
#[derive(Debug, Clone)]
pub enum Pool {
    Pg(PgPool),
    Sqlite(SqliteDb),
}

/// A SQLite database file: its pool and the lock that lets one transaction of this process
/// write at a time (see [`super::begin`]).
#[derive(Debug, Clone)]
pub struct SqliteDb {
    pub(crate) pool: SqlitePool,
    pub(crate) writer: Arc<tokio::sync::Mutex<()>>,
}

impl SqliteDb {
    pub(crate) fn new(pool: SqlitePool) -> Self {
        SqliteDb { pool, writer: Arc::new(tokio::sync::Mutex::new(())) }
    }
}

impl Pool {
    pub fn backend(&self) -> Backend {
        match self {
            Pool::Pg(_) => Backend::Postgres,
            Pool::Sqlite(_) => Backend::Sqlite,
        }
    }

    pub fn is_sqlite(&self) -> bool {
        self.backend() == Backend::Sqlite
    }

    /// The sqlx pool, when this is Postgres (tests and tools that run their own SQL).
    pub fn as_pg(&self) -> Option<&PgPool> {
        match self {
            Pool::Pg(p) => Some(p),
            Pool::Sqlite(_) => None,
        }
    }

    /// The sqlx pool, when this is SQLite (tests and tools that run their own SQL).
    pub fn as_sqlite(&self) -> Option<&SqlitePool> {
        match self {
            Pool::Pg(_) => None,
            Pool::Sqlite(db) => Some(&db.pool),
        }
    }

    /// Close every connection (a SQLite file is checkpointed when its last connection closes).
    pub async fn close(&self) {
        match self {
            Pool::Pg(p) => p.close().await,
            Pool::Sqlite(db) => db.pool.close().await,
        }
    }

    /// The statement text for this backend.
    pub fn pick<'a>(&self, pg: &'a str, sqlite: &'a str) -> &'a str {
        match self {
            Pool::Pg(_) => pg,
            Pool::Sqlite(_) => sqlite,
        }
    }

    /// Are these two handles (clones of) the same pool? A pool whose connect options were
    /// replaced after cloning compares as different, which only means "not known to be the same".
    pub fn same_pool(&self, other: &Pool) -> bool {
        match (self, other) {
            (Pool::Pg(a), Pool::Pg(b)) => Arc::ptr_eq(&a.connect_options(), &b.connect_options()),
            (Pool::Sqlite(a), Pool::Sqlite(b)) => Arc::ptr_eq(&a.writer, &b.writer),
            _ => false,
        }
    }
}

impl From<PgPool> for Pool {
    fn from(p: PgPool) -> Self {
        Pool::Pg(p)
    }
}

impl From<SqlitePool> for Pool {
    fn from(p: SqlitePool) -> Self {
        Pool::Sqlite(SqliteDb::new(p))
    }
}

/// One connection: what the functions that run inside a transaction take. `&mut Tx` and
/// `&mut PoolConn` both give one.
pub struct Conn(pub(crate) ConnInner);

pub(crate) enum ConnInner {
    PgTx(sqlx::Transaction<'static, sqlx::Postgres>),
    PgPooled(sqlx::pool::PoolConnection<sqlx::Postgres>),
    /// The transaction comes first: it is dropped (rolled back) before the writer lock is
    /// released.
    SqliteTx(sqlx::Transaction<'static, sqlx::Sqlite>, tokio::sync::OwnedMutexGuard<()>),
    SqlitePooled(sqlx::pool::PoolConnection<sqlx::Sqlite>),
}

/// The driver connection inside a [`Conn`].
pub(crate) enum ConnRef<'a> {
    Pg(&'a mut PgConnection),
    Sqlite(&'a mut SqliteConnection),
}

impl Conn {
    pub(crate) fn kind(&mut self) -> ConnRef<'_> {
        match &mut self.0 {
            ConnInner::PgTx(t) => ConnRef::Pg(&mut **t),
            ConnInner::PgPooled(c) => ConnRef::Pg(&mut **c),
            ConnInner::SqliteTx(t, _) => ConnRef::Sqlite(&mut **t),
            ConnInner::SqlitePooled(c) => ConnRef::Sqlite(&mut **c),
        }
    }

    pub fn backend(&self) -> Backend {
        match &self.0 {
            ConnInner::PgTx(_) | ConnInner::PgPooled(_) => Backend::Postgres,
            ConnInner::SqliteTx(..) | ConnInner::SqlitePooled(_) => Backend::Sqlite,
        }
    }

    /// The statement text for this backend.
    pub(crate) fn pick(&self, pg: &'static str, sqlite: &'static str) -> &'static str {
        match self.backend() {
            Backend::Postgres => pg,
            Backend::Sqlite => sqlite,
        }
    }
}

/// An open transaction ([`super::begin`]); dropping it rolls it back.
pub struct Tx(pub(crate) Conn);

/// A connection checked out of the pool ([`super::acquire`]).
pub struct PoolConn(pub(crate) Conn);

impl Deref for Tx {
    type Target = Conn;
    fn deref(&self) -> &Conn {
        &self.0
    }
}

impl DerefMut for Tx {
    fn deref_mut(&mut self) -> &mut Conn {
        &mut self.0
    }
}

impl Deref for PoolConn {
    type Target = Conn;
    fn deref(&self) -> &Conn {
        &self.0
    }
}

impl DerefMut for PoolConn {
    fn deref_mut(&mut self) -> &mut Conn {
        &mut self.0
    }
}

/// A timestamp as the SQLite backend stores it: UTC, microseconds, fixed width, so that the
/// order of the text is the order of the times.
pub(crate) fn sqlite_ts(t: DateTime<Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

/// The current time as the SQLite backend stores it (Postgres uses `now()`).
pub(crate) fn sqlite_now() -> String {
    sqlite_ts(Utc::now())
}

/// Read a stored SQLite timestamp. Unreadable text (only possible after an edit by hand)
/// reads as the Unix epoch instead of failing the whole request.
fn parse_sqlite_ts(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s)
        .map(|t| t.with_timezone(&Utc))
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f").map(|n| n.and_utc()))
        .unwrap_or_default()
}

/// Reading a row of either backend with one set of names, so a row is mapped to its struct
/// once. Each method panics, like `sqlx::Row::get`, when the column is missing or holds
/// another type; the `try_` forms return `None` instead.
pub(crate) trait RowX {
    fn str(&self, col: &str) -> String;
    fn opt_str(&self, col: &str) -> Option<String>;
    fn bool(&self, col: &str) -> bool;
    fn opt_i32(&self, col: &str) -> Option<i32>;
    fn i64(&self, col: &str) -> i64;
    fn uuid(&self, col: &str) -> Uuid;
    fn opt_uuid(&self, col: &str) -> Option<Uuid>;
    fn time(&self, col: &str) -> DateTime<Utc>;
    fn json(&self, col: &str) -> Value;
    fn opt_json(&self, col: &str) -> Option<Value>;
    /// A `text[]` column (Postgres) or a JSON array of strings (SQLite).
    fn strings(&self, col: &str) -> Vec<String>;
    /// As [`Self::strings`], for an array that may hold nulls.
    fn opt_strings(&self, col: &str) -> Vec<Option<String>>;
    fn try_str(&self, col: &str) -> Option<String>;
    fn try_opt_str(&self, col: &str) -> Option<Option<String>>;
    fn try_bool(&self, col: &str) -> Option<bool>;
    fn try_uuid(&self, col: &str) -> Option<Uuid>;
    fn opt_f64(&self, col: &str) -> Option<f64>;
    fn opt_bool(&self, col: &str) -> Option<bool>;
}

impl RowX for sqlx::postgres::PgRow {
    fn str(&self, col: &str) -> String {
        self.get(col)
    }
    fn opt_str(&self, col: &str) -> Option<String> {
        self.get(col)
    }
    fn bool(&self, col: &str) -> bool {
        self.get(col)
    }
    fn opt_i32(&self, col: &str) -> Option<i32> {
        self.get(col)
    }
    fn i64(&self, col: &str) -> i64 {
        self.get(col)
    }
    fn uuid(&self, col: &str) -> Uuid {
        self.get(col)
    }
    fn opt_uuid(&self, col: &str) -> Option<Uuid> {
        self.get(col)
    }
    fn time(&self, col: &str) -> DateTime<Utc> {
        self.get(col)
    }
    fn json(&self, col: &str) -> Value {
        self.get(col)
    }
    fn opt_json(&self, col: &str) -> Option<Value> {
        self.get(col)
    }
    fn strings(&self, col: &str) -> Vec<String> {
        self.get(col)
    }
    fn opt_strings(&self, col: &str) -> Vec<Option<String>> {
        self.get(col)
    }
    fn try_str(&self, col: &str) -> Option<String> {
        self.try_get(col).ok()
    }
    fn try_opt_str(&self, col: &str) -> Option<Option<String>> {
        self.try_get(col).ok()
    }
    fn try_bool(&self, col: &str) -> Option<bool> {
        self.try_get(col).ok()
    }
    fn try_uuid(&self, col: &str) -> Option<Uuid> {
        self.try_get(col).ok()
    }
    fn opt_f64(&self, col: &str) -> Option<f64> {
        self.get(col)
    }
    fn opt_bool(&self, col: &str) -> Option<bool> {
        self.get(col)
    }
}

impl RowX for sqlx::sqlite::SqliteRow {
    fn str(&self, col: &str) -> String {
        self.get(col)
    }
    fn opt_str(&self, col: &str) -> Option<String> {
        self.get(col)
    }
    fn bool(&self, col: &str) -> bool {
        self.get(col)
    }
    fn opt_i32(&self, col: &str) -> Option<i32> {
        self.get(col)
    }
    fn i64(&self, col: &str) -> i64 {
        self.get(col)
    }
    fn uuid(&self, col: &str) -> Uuid {
        self.try_uuid(col).unwrap_or_else(|| panic!("column {col} does not hold a uuid"))
    }
    fn opt_uuid(&self, col: &str) -> Option<Uuid> {
        self.opt_str(col).map(|s| Uuid::parse_str(&s).unwrap_or_else(|_| panic!("column {col} does not hold a uuid")))
    }
    fn time(&self, col: &str) -> DateTime<Utc> {
        parse_sqlite_ts(&self.str(col))
    }
    fn json(&self, col: &str) -> Value {
        serde_json::from_str(&self.str(col)).unwrap_or(Value::Null)
    }
    fn opt_json(&self, col: &str) -> Option<Value> {
        self.opt_str(col).and_then(|s| serde_json::from_str(&s).ok())
    }
    fn strings(&self, col: &str) -> Vec<String> {
        self.opt_str(col).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    fn opt_strings(&self, col: &str) -> Vec<Option<String>> {
        self.opt_str(col).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    fn try_str(&self, col: &str) -> Option<String> {
        self.try_get(col).ok()
    }
    fn try_opt_str(&self, col: &str) -> Option<Option<String>> {
        self.try_get(col).ok()
    }
    fn try_bool(&self, col: &str) -> Option<bool> {
        self.try_get(col).ok()
    }
    fn try_uuid(&self, col: &str) -> Option<Uuid> {
        self.try_str(col).and_then(|s| Uuid::parse_str(&s).ok())
    }
    fn opt_f64(&self, col: &str) -> Option<f64> {
        self.get(col)
    }
    fn opt_bool(&self, col: &str) -> Option<bool> {
        self.get(col)
    }
}
