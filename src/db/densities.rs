//! The density cache (`user_state.density_cache`, migration 0016; on SQLite
//! `user_state_density_cache`, migration 0007): what the AI model or an administrator said about
//! ingredient names the built-in table does not know ([`crate::density`]). User state, not part
//! of the rebuildable index.
//!
//! Both backends are served from this file. A statement that reads the same on both is written
//! once with the placeholders `{T}` (the table) and `{NOW}` (the current time as the backend
//! stores it), like `accounts`.

use chrono::{DateTime, Utc};

use super::backend::{Backend, ConnRef, RowX};
use super::{Conn, Pool};
use crate::density::Verdict;
use crate::error::AppResult;

/// One stored row.
#[derive(Debug, Clone, PartialEq)]
pub struct DensityRow {
    /// The normalised ingredient name (`density::name_key`).
    pub name_key: String,
    /// `density`, `same_as` or `not_weighed`.
    pub verdict: String,
    pub density: Option<f64>,
    pub table_key: Option<String>,
    pub liquid: Option<bool>,
    /// `ai` or `admin`.
    pub source: String,
    pub model: Option<String>,
    pub updated_at: DateTime<Utc>,
}

impl DensityRow {
    /// The row as a verdict; `None` for a row that no longer makes sense (a table key that is
    /// gone, a density outside the band).
    pub fn verdict(&self) -> Option<Verdict> {
        match self.verdict.as_str() {
            "same_as" => crate::density::entry(self.table_key.as_deref()?).map(|e| Verdict::SameAs(e.key)),
            "density" => {
                let d = self.density.filter(|d| crate::density::density_ok(*d))?;
                Some(Verdict::Density { density: d, liquid: self.liquid? })
            }
            "not_weighed" => Some(Verdict::NotWeighed),
            _ => None,
        }
    }
}

const COLS: &str = "name_key, verdict, density, table_key, liquid, source, model, updated_at";

fn sql(backend: Backend, text: &str) -> sqlx::AssertSqlSafe<String> {
    let (table, now) = match backend {
        Backend::Postgres => ("user_state.density_cache", "now()"),
        Backend::Sqlite => ("user_state_density_cache", "strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')"),
    };
    sqlx::AssertSqlSafe(text.replace("{T}", table).replace("{NOW}", now).replace("{COLS}", COLS))
}

fn row<R: RowX>(r: &R) -> DensityRow {
    DensityRow {
        name_key: r.str("name_key"),
        verdict: r.str("verdict"),
        density: r.opt_f64("density"),
        table_key: r.opt_str("table_key"),
        liquid: r.opt_bool("liquid"),
        source: r.str("source"),
        model: r.opt_str("model"),
        updated_at: r.time("updated_at"),
    }
}

/// The columns a verdict is stored in: `(verdict, density, table_key, liquid)`.
fn columns(v: &Verdict) -> (&'static str, Option<f64>, Option<String>, Option<bool>) {
    match v {
        Verdict::SameAs(k) => ("same_as", None, Some((*k).to_string()), None),
        Verdict::Density { density, liquid } => ("density", Some(*density), None, Some(*liquid)),
        Verdict::NotWeighed => ("not_weighed", None, None, None),
    }
}

/// The rows of these names.
pub async fn get_many(pool: &Pool, keys: &[String]) -> AppResult<Vec<DensityRow>> {
    if keys.is_empty() {
        return Ok(vec![]);
    }
    Ok(match pool {
        Pool::Pg(p) => {
            let q = sql(Backend::Postgres, "SELECT {COLS} FROM {T} WHERE name_key = ANY($1)");
            sqlx::query(q).bind(keys).fetch_all(p).await?.iter().map(row).collect()
        }
        Pool::Sqlite(db) => {
            let q = sql(Backend::Sqlite, "SELECT {COLS} FROM {T} WHERE name_key IN (SELECT value FROM json_each($1))");
            let list = serde_json::to_string(keys).unwrap_or_else(|_| "[]".into());
            sqlx::query(q).bind(list).fetch_all(&db.pool).await?.iter().map(row).collect()
        }
    })
}

/// [`get_many`] on a connection the caller holds (a shopping read or write), so it takes no
/// second connection from the pool. Inside a transaction it reads what the transaction sees.
pub async fn get_many_on(conn: &mut Conn, keys: &[String]) -> AppResult<Vec<DensityRow>> {
    if keys.is_empty() {
        return Ok(vec![]);
    }
    Ok(match conn.kind() {
        ConnRef::Pg(c) => {
            let q = sql(Backend::Postgres, "SELECT {COLS} FROM {T} WHERE name_key = ANY($1)");
            sqlx::query(q).bind(keys).fetch_all(&mut *c).await?.iter().map(row).collect()
        }
        ConnRef::Sqlite(c) => {
            let q = sql(Backend::Sqlite, "SELECT {COLS} FROM {T} WHERE name_key IN (SELECT value FROM json_each($1))");
            let list = serde_json::to_string(keys).unwrap_or_else(|_| "[]".into());
            sqlx::query(q).bind(list).fetch_all(&mut *c).await?.iter().map(row).collect()
        }
    })
}

/// Every row, ordered by name.
pub async fn list(pool: &Pool) -> AppResult<Vec<DensityRow>> {
    let q = sql(pool.backend(), "SELECT {COLS} FROM {T} ORDER BY name_key");
    Ok(on_pool!(pool, |p| sqlx::query(q).fetch_all(p).await?.iter().map(row).collect()))
}

/// Store a model's answer unless the name has a row already (an administrator's entry or an
/// answer stored meanwhile is never replaced). True when it was stored.
pub async fn insert_ai(pool: &Pool, key: &str, v: &Verdict, model: &str) -> AppResult<bool> {
    let (verdict, density, table_key, liquid) = columns(v);
    let q = sql(
        pool.backend(),
        "INSERT INTO {T} (name_key, verdict, density, table_key, liquid, source, model, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'ai', $6, {NOW}, {NOW}) ON CONFLICT (name_key) DO NOTHING",
    );
    let n = on_pool!(pool, |p| sqlx::query(q).bind(key).bind(verdict).bind(density).bind(&table_key).bind(liquid).bind(model).execute(p).await?.rows_affected());
    Ok(n == 1)
}

/// Store an administrator's entry, replacing whatever the name had. True when the name had no row.
pub async fn set_admin(pool: &Pool, key: &str, v: &Verdict) -> AppResult<bool> {
    let existed = !get_many(pool, &[key.to_string()]).await?.is_empty();
    let (verdict, density, table_key, liquid) = columns(v);
    let q = sql(
        pool.backend(),
        "INSERT INTO {T} (name_key, verdict, density, table_key, liquid, source, model, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, 'admin', NULL, {NOW}, {NOW}) \
         ON CONFLICT (name_key) DO UPDATE SET verdict = excluded.verdict, density = excluded.density, table_key = excluded.table_key, \
         liquid = excluded.liquid, source = excluded.source, model = excluded.model, updated_at = excluded.updated_at",
    );
    on_pool!(pool, |p| sqlx::query(q).bind(key).bind(verdict).bind(density).bind(&table_key).bind(liquid).execute(p).await?.rows_affected());
    Ok(!existed)
}

/// Remove a name's row. False when there was none.
pub async fn delete(pool: &Pool, key: &str) -> AppResult<bool> {
    let q = sql(pool.backend(), "DELETE FROM {T} WHERE name_key = $1");
    Ok(on_pool!(pool, |p| sqlx::query(q).bind(key).execute(p).await?.rows_affected()) == 1)
}
