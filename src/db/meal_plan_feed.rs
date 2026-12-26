//! The calendar feed's token (`user_state.meal_plan_feed`, migration 0022; on SQLite
//! `user_state_meal_plan_feed`, migration 0013): one row, `id = 1`, with the secret part of the
//! feed's address, who made it and when. User state, not part of the rebuildable index, and not
//! part of any backup or export (docs/MEAL_PLAN.md 14.7). The service is
//! `service/meal_plan/feed.rs`.

use super::backend::Backend;
use super::Pool;
use crate::error::AppResult;

fn sql(backend: Backend, text: &str) -> sqlx::AssertSqlSafe<String> {
    let (table, now) = match backend {
        Backend::Postgres => ("user_state.meal_plan_feed", "now()"),
        Backend::Sqlite => ("user_state_meal_plan_feed", "strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')"),
    };
    sqlx::AssertSqlSafe(text.replace("{T}", table).replace("{NOW}", now))
}

/// The stored token, if one was made.
pub async fn token(pool: &Pool) -> AppResult<Option<String>> {
    let q = sql(pool.backend(), "SELECT token FROM {T} WHERE id = 1");
    Ok(on_pool!(pool, |p| sqlx::query_scalar::<_, String>(q).fetch_optional(p).await?))
}

/// Store `token` unless a token is stored already; the token stored afterwards (two first
/// reads at once agree on one).
pub async fn token_or_insert(pool: &Pool, token: &str, by: &str) -> AppResult<String> {
    let backend = pool.backend();
    let insert = sql(backend, "INSERT INTO {T} (id, token, made_at, made_by) VALUES (1, $1, {NOW}, $2) ON CONFLICT (id) DO NOTHING");
    let read = sql(backend, "SELECT token FROM {T} WHERE id = 1");
    on_pool!(pool, |p| sqlx::query(insert).bind(token).bind(by).execute(p).await.map(|_| ())?);
    Ok(on_pool!(pool, |p| sqlx::query_scalar::<_, String>(read).fetch_one(p).await?))
}

/// Store `token` in place of the one stored (or as the first one).
pub async fn replace(pool: &Pool, token: &str, by: &str) -> AppResult<()> {
    let q = sql(
        pool.backend(),
        "INSERT INTO {T} (id, token, made_at, made_by) VALUES (1, $1, {NOW}, $2) \
         ON CONFLICT (id) DO UPDATE SET token = excluded.token, made_at = excluded.made_at, made_by = excluded.made_by",
    );
    on_pool!(pool, |p| sqlx::query(q).bind(token).bind(by).execute(p).await.map(|_| ())?);
    Ok(())
}
