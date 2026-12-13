//! Local accounts (`user_state.accounts`, migration 0011; on SQLite `user_state_accounts`):
//! user state, not part of the rebuildable index. The rules are in [`crate::accounts`].
//!
//! Both backends are served from this file. A statement that reads the same on both is
//! written once with two placeholders: `{T}` (the table) and `{NOW}` (the current time as
//! the backend stores it).

use chrono::{DateTime, Utc};

use super::backend::{sqlite_ts, Backend, ConnRef, RowX};
use super::{Conn, Pool};
use crate::error::AppResult;

/// One stored account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRow {
    /// The name as it was typed when the account was made. Its lowercase form is the key.
    pub name: String,
    /// Argon2id hash in PHC string form. Never logged, never sent to a client.
    pub password_hash: String,
    /// `user` or `admin`.
    pub role: String,
    pub created_at: DateTime<Utc>,
    /// Last change of the password or the role.
    pub updated_at: DateTime<Utc>,
}

const COLS: &str = "name, password_hash, role, created_at, updated_at";

/// `text` with `{T}` and `{NOW}` filled in for the backend.
fn sql(backend: Backend, text: &str) -> sqlx::AssertSqlSafe<String> {
    let (table, now) = match backend {
        Backend::Postgres => ("user_state.accounts", "now()"),
        // the same text form as `backend::sqlite_ts` writes, to the millisecond
        Backend::Sqlite => ("user_state_accounts", "strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')"),
    };
    sqlx::AssertSqlSafe(text.replace("{T}", table).replace("{NOW}", now).replace("{COLS}", COLS))
}

fn row<R: RowX>(r: &R) -> AccountRow {
    AccountRow { name: r.str("name"), password_hash: r.str("password_hash"), role: r.str("role"), created_at: r.time("created_at"), updated_at: r.time("updated_at") }
}

/// The account whose lowercase name is `key`.
pub async fn find(pool: &Pool, key: &str) -> AppResult<Option<AccountRow>> {
    let q = sql(pool.backend(), "SELECT {COLS} FROM {T} WHERE name_key = $1");
    Ok(on_pool!(pool, |p| sqlx::query(q).bind(key).fetch_optional(p).await?.as_ref().map(row)))
}

/// Every account, ordered by name.
pub async fn list(pool: &Pool) -> AppResult<Vec<AccountRow>> {
    let q = sql(pool.backend(), "SELECT {COLS} FROM {T} ORDER BY name_key");
    Ok(on_pool!(pool, |p| sqlx::query(q).fetch_all(p).await?.iter().map(row).collect()))
}

/// Make the changes of this transaction to the accounts wait for one another, so that a rule
/// over several rows (the last administrator) holds. On SQLite a transaction from
/// [`super::begin`] holds the write lock of the file already.
pub async fn lock(conn: &mut Conn) -> AppResult<()> {
    match conn.kind() {
        ConnRef::Pg(c) => {
            sqlx::query("LOCK TABLE user_state.accounts IN SHARE ROW EXCLUSIVE MODE").execute(c).await?;
        }
        ConnRef::Sqlite(_) => {}
    }
    Ok(())
}

/// As [`find`], inside a transaction.
pub async fn find_on(conn: &mut Conn, key: &str) -> AppResult<Option<AccountRow>> {
    let q = sql(conn.backend(), "SELECT {COLS} FROM {T} WHERE name_key = $1");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(key).fetch_optional(&mut *c).await?.as_ref().map(row)))
}

/// How many accounts are administrators.
pub async fn count_admins(conn: &mut Conn) -> AppResult<i64> {
    let q = sql(conn.backend(), "SELECT count(*) FROM {T} WHERE role = 'admin'");
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(q).fetch_one(&mut *c).await?))
}

/// Add an account. False when the name is taken (nothing is changed then).
pub async fn insert(conn: &mut Conn, key: &str, name: &str, password_hash: &str, role: &str) -> AppResult<bool> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {T} (name_key, name, password_hash, role, created_at, updated_at) VALUES ($1, $2, $3, $4, {NOW}, {NOW}) ON CONFLICT (name_key) DO NOTHING",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(key).bind(name).bind(password_hash).bind(role).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Replace the password hash. False when there is no such account.
pub async fn set_password(conn: &mut Conn, key: &str, password_hash: &str) -> AppResult<bool> {
    let q = sql(conn.backend(), "UPDATE {T} SET password_hash = $2, updated_at = {NOW} WHERE name_key = $1");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(key).bind(password_hash).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Replace the role. False when there is no such account.
pub async fn set_role(conn: &mut Conn, key: &str, role: &str) -> AppResult<bool> {
    let q = sql(conn.backend(), "UPDATE {T} SET role = $2, updated_at = {NOW} WHERE name_key = $1");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(key).bind(role).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Remove an account. False when there is no such account.
pub async fn delete(conn: &mut Conn, key: &str) -> AppResult<bool> {
    let q = sql(conn.backend(), "DELETE FROM {T} WHERE name_key = $1");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(key).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Store `row` as it is, times included, replacing the account of the same name (the import
/// of an export). True when the account did not exist before.
pub async fn upsert(conn: &mut Conn, key: &str, row: &AccountRow) -> AppResult<bool> {
    let existed = find_on(conn, key).await?.is_some();
    let text = "INSERT INTO {T} (name_key, name, password_hash, role, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6) \
                ON CONFLICT (name_key) DO UPDATE SET name = excluded.name, password_hash = excluded.password_hash, role = excluded.role, \
                created_at = excluded.created_at, updated_at = excluded.updated_at";
    let q = sql(conn.backend(), text);
    match conn.kind() {
        ConnRef::Pg(c) => {
            sqlx::query(q).bind(key).bind(&row.name).bind(&row.password_hash).bind(&row.role).bind(row.created_at).bind(row.updated_at).execute(c).await?;
        }
        ConnRef::Sqlite(c) => {
            sqlx::query(q)
                .bind(key)
                .bind(&row.name)
                .bind(&row.password_hash)
                .bind(&row.role)
                .bind(sqlite_ts(row.created_at))
                .bind(sqlite_ts(row.updated_at))
                .execute(c)
                .await?;
        }
    }
    Ok(!existed)
}

/// Add one to the session epoch of `key` inside the transaction that changes the account, so
/// the change and the end of the account's sessions happen together
/// (as [`super::epochs::bump_user`]). The new epoch.
pub async fn bump_epoch(conn: &mut Conn, key: &str) -> AppResult<i64> {
    let q = sql(
        conn.backend(),
        "INSERT INTO session_epochs (uid, epoch, updated_at) VALUES ($1, 1, {NOW}) \
         ON CONFLICT (uid) DO UPDATE SET epoch = session_epochs.epoch + 1, updated_at = {NOW} RETURNING epoch",
    );
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(q).bind(key).fetch_one(&mut *c).await?))
}
