//! Where each user name has logged in from (`user_state.login_known_address`, migration 0021;
//! on SQLite `user_state_login_known_address`, migration 0012): per name, the client address
//! keys of its recent successful logins, for the login limit ([`crate::auth::login_rate_hit`]).
//! User state, not part of the rebuildable index, and not part of any backup or export: these
//! are addresses of people, and no API shows them.
//!
//! Both backends are served from this file, with the placeholder `{T}` for the table, like
//! `accounts`. Times are seconds since 1970, given by the caller, so the limiter and its tests
//! share one clock.

use super::backend::Backend;
use super::{Conn, Pool};
use crate::error::AppResult;

fn sql(backend: Backend, text: &str) -> sqlx::AssertSqlSafe<String> {
    let table = match backend {
        Backend::Postgres => "user_state.login_known_address",
        Backend::Sqlite => "user_state_login_known_address",
    };
    sqlx::AssertSqlSafe(text.replace("{T}", table))
}

/// Has `name_key` logged in successfully from `addr_key` at or after `since`? One read by the
/// primary key; runs on every login attempt that the limits per address let through.
pub async fn is_known(pool: &Pool, name_key: &str, addr_key: &str, since: i64) -> AppResult<bool> {
    let q = sql(pool.backend(), "SELECT count(*) FROM {T} WHERE name_key = $1 AND addr_key = $2 AND last_ok >= $3");
    Ok(on_pool!(pool, |p| sqlx::query_scalar::<_, i64>(q).bind(name_key).bind(addr_key).bind(since).fetch_one(p).await?) > 0)
}

/// Note a successful login of `name_key` from `addr_key` at `now`, then keep only the `keep`
/// most recent keys of the name, and none older than `since`. One transaction.
pub async fn remember(pool: &Pool, name_key: &str, addr_key: &str, now: i64, keep: i64, since: i64) -> AppResult<()> {
    let backend = pool.backend();
    let upsert = sql(backend, "INSERT INTO {T} (name_key, addr_key, last_ok) VALUES ($1, $2, $3) ON CONFLICT (name_key, addr_key) DO UPDATE SET last_ok = excluded.last_ok");
    let prune = sql(
        backend,
        "DELETE FROM {T} WHERE name_key = $1 AND (last_ok < $2 OR addr_key NOT IN \
         (SELECT addr_key FROM {T} WHERE name_key = $1 ORDER BY last_ok DESC, addr_key LIMIT $3))",
    );
    let mut tx = super::begin(pool).await?;
    on_conn!(tx, |c| {
        sqlx::query(upsert).bind(name_key).bind(addr_key).bind(now).execute(&mut *c).await?;
        sqlx::query(prune).bind(name_key).bind(since).bind(keep).execute(&mut *c).await?;
    });
    super::commit(tx).await
}

/// Forget every key of `name_key` (its account is removed), inside the caller's transaction.
pub async fn forget_on(conn: &mut Conn, name_key: &str) -> AppResult<()> {
    let q = sql(conn.backend(), "DELETE FROM {T} WHERE name_key = $1");
    on_conn!(conn, |c| {
        sqlx::query(q).bind(name_key).execute(&mut *c).await?;
    });
    Ok(())
}
