//! The operations cache (`operations`): completed write operations by id. Git is the record;
//! this table only saves a lookup in the history. The rules are in [`crate::service`].

use super::backend::RowX;
use super::{sqlite, Pool};
use crate::error::AppResult;
use crate::service::OpRecord;

/// Is `op_id` cached with a commit time within the last `days` days?
pub async fn is_recent(pool: &Pool, op_id: &str, days: i32) -> AppResult<bool> {
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::op_is_recent(&db.pool, op_id, days).await,
    };
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM operations WHERE op_id = $1 AND committed_at > now() - make_interval(days => $2))",
    )
    .bind(op_id)
    .bind(days)
    .fetch_one(pool)
    .await?)
}

/// The cached record of `op_id`, if its commit time is within the last `days` days.
pub async fn get(pool: &Pool, op_id: &str, days: i32) -> AppResult<Option<OpRecord>> {
    fn record<R: RowX>(r: &R) -> OpRecord {
        OpRecord {
            op_id: r.str("op_id"),
            caller: r.str("caller"),
            op_type: r.str("op_type"),
            request_hash: r.str("request_hash"),
            commit: r.str("commit_sha"),
            committed_at: r.time("committed_at"),
            path: r.opt_str("path"),
            revision: r.opt_str("revision"),
        }
    }
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => {
            let row = sqlx::query(
                "SELECT op_id, caller, op_type, request_hash, commit_sha, committed_at, path, revision FROM operations
                 WHERE op_id = $1 AND committed_at > $2",
            )
            .bind(op_id)
            .bind(sqlite::days_ago(days))
            .fetch_optional(&db.pool)
            .await?;
            return Ok(row.as_ref().map(record));
        }
    };
    let row = sqlx::query(
        "SELECT op_id, caller, op_type, request_hash, commit_sha, committed_at, path, revision FROM operations
             WHERE op_id = $1 AND committed_at > now() - make_interval(days => $2)",
    )
    .bind(op_id)
    .bind(days)
    .fetch_optional(pool)
    .await?;
    Ok(row.as_ref().map(record))
}

/// Cache `rec` unless its id is cached already.
pub async fn insert(pool: &Pool, rec: &OpRecord) -> AppResult<()> {
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::op_insert(&db.pool, rec).await,
    };
    sqlx::query(
        "INSERT INTO operations (op_id, caller, op_type, request_hash, commit_sha, committed_at, path, revision)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (op_id) DO NOTHING",
    )
    .bind(&rec.op_id)
    .bind(&rec.caller)
    .bind(&rec.op_type)
    .bind(&rec.request_hash)
    .bind(&rec.commit)
    .bind(rec.committed_at)
    .bind(&rec.path)
    .bind(&rec.revision)
    .execute(pool)
    .await?;
    Ok(())
}

/// Forget the records whose commit time is more than `days` days ago.
pub async fn delete_older_than(pool: &Pool, days: i32) -> AppResult<()> {
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::op_delete_older_than(&db.pool, days).await,
    };
    sqlx::query("DELETE FROM operations WHERE committed_at < now() - make_interval(days => $1)").bind(days).execute(pool).await?;
    Ok(())
}

/// Forget the record of `op_id`.
pub async fn delete(pool: &Pool, op_id: &str) -> AppResult<()> {
    on_pool!(pool, |p| sqlx::query("DELETE FROM operations WHERE op_id = $1").bind(op_id).execute(p).await.map(|r| r.rows_affected()))?;
    Ok(())
}
