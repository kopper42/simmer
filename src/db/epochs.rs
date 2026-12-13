//! Session epochs (`session_epochs`, migration 0002): operational state, not part of the
//! rebuildable index. The rules are in [`crate::auth`].

use super::{sqlite, Pool};
use crate::error::AppResult;

/// The (uid, epoch) rows of `uid` and of the global key `global_key`; either may be missing.
pub async fn read(pool: &Pool, uid: &str, global_key: &str) -> AppResult<Vec<(String, i64)>> {
    Ok(on_pool!(pool, |p| sqlx::query_as("SELECT uid, epoch FROM session_epochs WHERE uid = $1 OR uid = $2").bind(uid).bind(global_key).fetch_all(p).await)?)
}

/// The epoch of `uid`, the epoch of `global_key` and the role of the local account whose key is
/// `uid`, read by one statement (one snapshot); each is `None` when its row is missing. The
/// password hash is not read.
pub async fn read_with_role(pool: &Pool, uid: &str, global_key: &str) -> AppResult<(Option<i64>, Option<i64>, Option<String>)> {
    let q = sqlx::AssertSqlSafe(format!(
        "SELECT (SELECT epoch FROM session_epochs WHERE uid = $1), (SELECT epoch FROM session_epochs WHERE uid = $2), \
         (SELECT role FROM {} WHERE name_key = $1)",
        pool.pick("user_state.accounts", "user_state_accounts")
    ));
    Ok(on_pool!(pool, |p| sqlx::query_as(q).bind(uid).bind(global_key).fetch_one(p).await)?)
}

/// Create the global row with a random epoch, unless it exists.
pub async fn create_global(pool: &Pool, global_key: &str) -> AppResult<()> {
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::epochs_create_global(&db.pool, global_key).await,
    };
    sqlx::query("INSERT INTO session_epochs (uid, epoch) VALUES ($1, (floor(random() * 9e15))::bigint + 1) ON CONFLICT (uid) DO NOTHING")
        .bind(global_key)
        .execute(pool)
        .await?;
    Ok(())
}

/// Add one to the epoch of `uid` (1 for a new row); the new epoch.
pub async fn bump_user(pool: &Pool, uid: &str) -> AppResult<i64> {
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::epochs_bump(&db.pool, uid, false).await,
    };
    Ok(sqlx::query_scalar(
        "INSERT INTO session_epochs (uid, epoch) VALUES ($1, 1) \
                 ON CONFLICT (uid) DO UPDATE SET epoch = session_epochs.epoch + 1, updated_at = now() RETURNING epoch",
    )
    .bind(uid)
    .fetch_one(pool)
    .await?)
}

/// Add one to the global epoch (a random value for a new row); the new epoch.
pub async fn bump_global(pool: &Pool, global_key: &str) -> AppResult<i64> {
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::epochs_bump(&db.pool, global_key, true).await,
    };
    Ok(sqlx::query_scalar(
        "INSERT INTO session_epochs (uid, epoch) VALUES ($1, (floor(random() * 9e15))::bigint + 1) \
                 ON CONFLICT (uid) DO UPDATE SET epoch = session_epochs.epoch + 1, updated_at = now() RETURNING epoch",
    )
    .bind(global_key)
    .fetch_one(pool)
    .await?)
}
