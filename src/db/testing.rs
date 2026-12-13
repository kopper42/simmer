//! What the test suite needs to run its own statements on either backend. Not used by the
//! server, and compiled only with the Cargo feature `testing` (on for tests and examples). A statement is given as text for the backend at hand (choose with
//! [`Pool::pick`] where the two differ); parameters are text, `$1`, `$2`, ..
//!
//! The functions panic on a database error, like the `unwrap()` of the tests they serve.

use std::time::Duration;

use super::Pool;

pub mod reference;

macro_rules! bound {
    ($query:expr, $binds:expr) => {{
        let mut q = $query;
        for b in $binds {
            q = q.bind(*b);
        }
        q
    }};
}

/// Run one statement; the number of rows it changed.
pub async fn execute(pool: &Pool, sql: &str, binds: &[&str]) -> u64 {
    on_pool!(pool, |p| bound!(sqlx::query(sqlx::AssertSqlSafe(sql.to_string())), binds).execute(p).await.expect(sql).rows_affected())
}

/// As [`execute`], returning the error instead of panicking.
pub async fn try_execute(pool: &Pool, sql: &str, binds: &[&str]) -> Result<u64, sqlx::Error> {
    Ok(on_pool!(pool, |p| bound!(sqlx::query(sqlx::AssertSqlSafe(sql.to_string())), binds).execute(p).await?.rows_affected()))
}

/// The first column of every row, as text (it must not be NULL).
pub async fn strings(pool: &Pool, sql: &str, binds: &[&str]) -> Vec<String> {
    on_pool!(pool, |p| bound!(sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql.to_string())), binds).fetch_all(p).await.expect(sql))
}

/// The first column of the first row as text; `None` when there is no row or it is NULL.
pub async fn opt_string(pool: &Pool, sql: &str, binds: &[&str]) -> Option<String> {
    on_pool!(pool, |p| {
        bound!(sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(sql.to_string())), binds).fetch_optional(p).await.expect(sql).flatten()
    })
}

/// The first column of the first row as a 64-bit integer (`count(*)`, a migration version).
pub async fn int(pool: &Pool, sql: &str, binds: &[&str]) -> i64 {
    on_pool!(pool, |p| bound!(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_string())), binds).fetch_one(p).await.expect(sql))
}

/// The first column of every row as a 64-bit integer.
pub async fn ints(pool: &Pool, sql: &str, binds: &[&str]) -> Vec<i64> {
    on_pool!(pool, |p| bound!(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_string())), binds).fetch_all(p).await.expect(sql))
}

/// The first column of every row as a nullable 32-bit integer.
pub async fn opt_i32s(pool: &Pool, sql: &str, binds: &[&str]) -> Vec<Option<i32>> {
    on_pool!(pool, |p| bound!(sqlx::query_scalar::<_, Option<i32>>(sqlx::AssertSqlSafe(sql.to_string())), binds).fetch_all(p).await.expect(sql))
}

/// The first column of the first row as a boolean.
pub async fn flag(pool: &Pool, sql: &str, binds: &[&str]) -> bool {
    on_pool!(pool, |p| bound!(sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(sql.to_string())), binds).fetch_one(p).await.expect(sql))
}

/// Empty `tables`. Postgres: `TRUNCATE <tables> <options>` (`options` is the tail of the
/// statement, e.g. `"RESTART IDENTITY CASCADE"`). SQLite: `DELETE FROM` each of them in one
/// transaction; the foreign keys cascade as `CASCADE` does, the search rows go with their
/// recipes, and an emptied table numbers its rows from 1 again.
pub async fn truncate(pool: &Pool, tables: &[&str], options: &str) {
    match pool {
        Pool::Pg(p) => {
            let sql = format!("TRUNCATE {} {options}", tables.join(", "));
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(p).await.expect("truncate");
        }
        Pool::Sqlite(_) => {
            let mut tx = super::begin(pool).await.expect("begin");
            for t in tables {
                let sql = format!("DELETE FROM {t}");
                on_conn!(tx, |c| sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&mut *c).await.map(|r| r.rows_affected())).expect("delete");
            }
            super::commit(tx).await.expect("commit");
        }
    }
}

/// A pool of the same backend as `like` whose database cannot be reached: every statement
/// fails with an error that [`super::is_unreachable`] recognises. Postgres: nothing listens
/// at the address. SQLite: the file is in a directory that does not exist.
pub fn dead_pool(like: &Pool, acquire_timeout: Duration) -> Pool {
    match like {
        Pool::Pg(_) => sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(acquire_timeout)
            .connect_lazy("postgres://nobody:nothing@127.0.0.1:1/none")
            .expect("lazy pool")
            .into(),
        Pool::Sqlite(_) => {
            let opts = sqlx::sqlite::SqliteConnectOptions::new().filename("/nonexistent-simmer-test-directory/none.db");
            sqlx::sqlite::SqlitePoolOptions::new().acquire_timeout(acquire_timeout).connect_lazy_with(opts).into()
        }
    }
}

/// A new, empty SQLite database file in `dir`, as a database URL.
pub fn sqlite_url_in(dir: &std::path::Path, name: &str) -> String {
    format!("sqlite:{}", dir.join(format!("{name}.db")).display())
}

/// Does the test run use SQLite (`TEST_DATABASE_URL` is a `sqlite:` URL)?
pub fn sqlite_run() -> bool {
    std::env::var("TEST_DATABASE_URL").is_ok_and(|u| super::Backend::of_url(&u) == super::Backend::Sqlite)
}

/// A database of its own for one test, next to the one `base_url` names; removed by
/// [`TempDatabase::remove`]. Postgres: `CREATE DATABASE "<base>_<tag>_<random>"`, `None`
/// when the role may not create databases. SQLite: a file in a new temporary directory.
pub struct TempDatabase {
    pub url: String,
    pg: Option<(sqlx::PgPool, String)>,
    _dir: Option<tempfile::TempDir>,
}

impl TempDatabase {
    pub async fn create(base_url: &str, tag: &str) -> Option<TempDatabase> {
        if super::Backend::of_url(base_url) == super::Backend::Sqlite {
            let dir = tempfile::tempdir().expect("temporary directory");
            return Some(TempDatabase { url: sqlite_url_in(dir.path(), tag), pg: None, _dir: Some(dir) });
        }
        let admin = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect(base_url).await.expect("connect");
        let base = base_url.rsplit('/').next().unwrap_or_default().split('?').next().unwrap_or_default();
        let name = format!("{base}_{tag}_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        if let Err(e) = sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\""))).execute(&admin).await {
            eprintln!("cannot create a database ({e}); skipping");
            return None;
        }
        let url = format!("{}/{name}", base_url.rsplit_once('/').map(|(b, _)| b).unwrap_or_default());
        Some(TempDatabase { url, pg: Some((admin, name)), _dir: None })
    }

    pub async fn remove(self) {
        if let Some((admin, name)) = &self.pg {
            let _ = sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"))).execute(admin).await;
        }
    }
}

/// For a test that is about Postgres itself: true (after saying why) on a SQLite run, and the
/// test returns.
pub fn skip_on_sqlite(reason: &str) -> bool {
    let skip = sqlite_run();
    if skip {
        eprintln!("skipped on SQLite: {reason}");
    }
    skip
}
