//! The shopping lists (`user_state.shopping_*`, migration 0017; on SQLite
//! `user_state_shopping_*`, migration 0008): every statement on those tables. User state, not
//! part of the rebuildable index. The rules are in [`crate::shopping`], the service in
//! `service/shopping.rs`, the design in `docs/SHOPPING_LISTS.md` (section 4).
//!
//! Both backends are served from this file. Every statement is written once, with these
//! placeholders filled in by [`sql`]:
//!
//! * `{list}`, `{item}`, `{item_source}`, ... : the table of that name (without the
//!   `shopping_` prefix), `user_state.shopping_list` or `user_state_shopping_list`;
//! * `{NOW}`: the current time as the backend stores it;
//! * `$n::uuid`: a uuid bound as text. Postgres casts it; on SQLite the cast is removed (ids are
//!   hyphenated lowercase text there). Ids are always bound as text, never as `Uuid` (the
//!   SQLite driver would store a blob);
//! * `{IDS:n}` / `{TEXTS:n}`: the set of uuids / texts in parameter `n`, bound as a JSON array
//!   of strings (`jsonb_array_elements_text` on Postgres, `json_each` on SQLite), so a set is
//!   one parameter on both;
//! * `{AGO:n}`: the time `$n` days ago (an integer parameter);
//! * `{TS:col}`: an optional time column read as RFC 3339 text on both backends (the row reader
//!   has no optional time), read back with [`opt_time`];
//! * `{DAY:col}`: a date column read as text `YYYY-MM-DD` on both backends; `$n::date` binds a
//!   day as that text (Postgres casts it, SQLite stores the text);
//! * `{FOR_UPDATE}`: `FOR UPDATE` on Postgres, nothing on SQLite (a transaction there holds the
//!   write lock of the file already, see [`super::begin`]).
//!
//! Most functions take a [`Conn`]: inside a transaction (`&mut tx`) for writes, or a pooled
//! connection (`&mut db::acquire(pool).await?`) for reads.
//!
//! # Conventions of the service that live in these tables
//!
//! * `shopping_setting` holds the household settings (`skip_staples`), the mark that the
//!   defaults were made ([`DEFAULTS_KEY`]), and two kinds of per-row marks the schema has no
//!   column for: `keep_apart:<item id>` (a person answered "keep apart", so the line does not
//!   ask again) and `skipped_staples:<list_recipe id>` (the staples left out when that recipe
//!   was added, a JSON array). [`delete_items`], [`delete_checked`], [`delete_list_recipe`] and
//!   [`delete_list`] remove the marks of what they delete.
//! * The outbox's `change` is JSON text `{"kind", "list_id", "item_ids", "by"}`.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::backend::{Backend, ConnRef, RowX};
use super::{Conn, Pool};
use crate::error::AppResult;

/// The tables, without the `shopping_` prefix. `{name}` in a statement names one.
const TABLES: &[&str] = &[
    "store",
    "aisle",
    "list",
    "list_recipe",
    "item",
    "item_source",
    "staple",
    "food_aisle",
    "food_conversion",
    "density_confirmed",
    "setting",
    "list_destination",
    "sync_link",
    "item_history",
    "list_write",
    "outbox",
    "outbox_cursor",
    "list_plan_declined",
];

/// The key of the Postgres advisory lock that makes the defaults once ([`lock_defaults`]).
pub const DEFAULTS_LOCK_KEY: i64 = 0x7368_6f70_0000_0001;

/// The setting that says the defaults were made (the staples are seeded only then, so a
/// deleted default staple stays deleted).
pub const DEFAULTS_KEY: &str = "defaults_made";

/// The setting prefix of the "keep apart" mark of an item.
pub const KEEP_APART_PREFIX: &str = "keep_apart:";

/// The setting prefix of the staples skipped when a recipe was added.
pub const SKIPPED_PREFIX: &str = "skipped_staples:";

/// `text` with the placeholders of the module documentation filled in for the backend.
pub(crate) fn sql(backend: Backend, text: &str) -> sqlx::AssertSqlSafe<String> {
    let pg = backend == Backend::Postgres;
    let mut s = text.to_string();
    for t in TABLES {
        let name = if pg { format!("user_state.shopping_{t}") } else { format!("user_state_shopping_{t}") };
        s = s.replace(&format!("{{{t}}}"), &name);
    }
    s = s.replace("{NOW}", if pg { "now()" } else { "strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')" });
    s = s.replace("{FOR_UPDATE}", if pg { "FOR UPDATE" } else { "" });
    for n in 1..=12 {
        s = s.replace(
            &format!("{{IDS:{n}}}"),
            &if pg { format!("(SELECT (jsonb_array_elements_text(${n}::jsonb))::uuid)") } else { format!("(SELECT value FROM json_each(${n}))") },
        );
        s = s.replace(
            &format!("{{TEXTS:{n}}}"),
            &if pg { format!("(SELECT jsonb_array_elements_text(${n}::jsonb))") } else { format!("(SELECT value FROM json_each(${n}))") },
        );
        s = s.replace(
            &format!("{{AGO:{n}}}"),
            &if pg { format!("(now() - make_interval(days => ${n}::int))") } else { format!("strftime('%Y-%m-%dT%H:%M:%f000Z', 'now', '-' || ${n} || ' days')") },
        );
    }
    while let Some(start) = s.find("{DAY:") {
        let end = start + s[start..].find('}').expect("a {DAY:col} placeholder is closed");
        let col = s[start + 5..end].to_string();
        let rep = if pg { format!("to_char({col}, 'YYYY-MM-DD')") } else { col.clone() };
        s.replace_range(start..=end, &rep);
    }
    while let Some(start) = s.find("{TS:") {
        let end = start + s[start..].find('}').expect("a {TS:col} placeholder is closed");
        let col = s[start + 4..end].to_string();
        let rep = if pg { format!("to_char({col} AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')") } else { col.clone() };
        s.replace_range(start..=end, &rep);
    }
    if !pg {
        s = s.replace("::uuid", "").replace("::jsonb", "").replace("::int", "").replace("::date", "");
    }
    sqlx::AssertSqlSafe(s)
}

/// A set of ids as the JSON text `{IDS:n}` takes.
fn ids_json(ids: &[Uuid]) -> String {
    serde_json::to_string(&ids.iter().map(Uuid::to_string).collect::<Vec<_>>()).unwrap_or_else(|_| "[]".into())
}

/// A set of texts as the JSON text `{TEXTS:n}` takes.
fn texts_json(texts: &[String]) -> String {
    serde_json::to_string(texts).unwrap_or_else(|_| "[]".into())
}

fn opt_id(id: Option<Uuid>) -> Option<String> {
    id.map(|u| u.to_string())
}

/// An optional time read through `{TS:col}`.
fn opt_time<R: RowX>(r: &R, col: &str) -> Option<DateTime<Utc>> {
    r.opt_str(col).and_then(|s| DateTime::parse_from_rfc3339(&s).ok()).map(|t| t.with_timezone(&Utc))
}

fn opt_i64<R: RowX>(r: &R, col: &str) -> Option<i64> {
    r.opt_i32(col).map(i64::from)
}

// ----- locks and settings ------------------------------------------------------------------

/// Make the transactions that create the defaults wait for one another (Postgres: an advisory
/// lock held to the end of the transaction; SQLite: the transaction holds the file already).
pub async fn lock_defaults(conn: &mut Conn) -> AppResult<()> {
    if conn.backend() == Backend::Postgres {
        on_conn!(conn, |c| sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(DEFAULTS_LOCK_KEY).execute(&mut *c).await.map(|_| ())?);
    }
    Ok(())
}

/// A household setting.
pub async fn setting_get(conn: &mut Conn, key: &str) -> AppResult<Option<String>> {
    let q = sql(conn.backend(), "SELECT value FROM {setting} WHERE key = $1");
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, String>(q).bind(key).fetch_optional(&mut *c).await?))
}

/// The settings whose key starts with `prefix` (which must not contain `%` or `_` wildcards
/// other than literally; the prefixes of this module do not), as `(key, value)`.
pub async fn settings_with_prefix(conn: &mut Conn, prefix: &str) -> AppResult<Vec<(String, String)>> {
    let q = sql(conn.backend(), "SELECT key, value FROM {setting} WHERE substr(key, 1, length(CAST($1 AS text))) = CAST($1 AS text) ORDER BY key");
    let rows = on_conn!(conn, |c| sqlx::query(q).bind(prefix).fetch_all(&mut *c).await?.iter().map(|r| (r.str("key"), r.str("value"))).collect::<Vec<_>>());
    Ok(rows)
}

/// Set a household setting, replacing its value.
pub async fn setting_set(conn: &mut Conn, key: &str, value: &str) -> AppResult<()> {
    let q = sql(conn.backend(), "INSERT INTO {setting} (key, value) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET value = excluded.value");
    on_conn!(conn, |c| sqlx::query(q).bind(key).bind(value).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Set a household setting unless it has a value. True when it was set.
pub async fn setting_insert_missing(conn: &mut Conn, key: &str, value: &str) -> AppResult<bool> {
    let q = sql(conn.backend(), "INSERT INTO {setting} (key, value) VALUES ($1, $2) ON CONFLICT (key) DO NOTHING");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(key).bind(value).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Remove a setting. True when there was one.
pub async fn setting_delete(conn: &mut Conn, key: &str) -> AppResult<bool> {
    let q = sql(conn.backend(), "DELETE FROM {setting} WHERE key = $1");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(key).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Remove the settings `prefix` + each id.
async fn delete_marks(conn: &mut Conn, prefix: &str, ids: &[Uuid]) -> AppResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let keys: Vec<String> = ids.iter().map(|i| format!("{prefix}{i}")).collect();
    let q = sql(conn.backend(), "DELETE FROM {setting} WHERE key IN {TEXTS:1}");
    on_conn!(conn, |c| sqlx::query(q).bind(texts_json(&keys)).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

// ----- stores and aisles -------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StoreRow {
    pub id: Uuid,
    pub name: String,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AisleRow {
    pub id: Uuid,
    pub store_id: Uuid,
    pub name: String,
    pub position: i64,
}

/// Every store, in order.
pub async fn stores(conn: &mut Conn) -> AppResult<Vec<StoreRow>> {
    let q = sql(conn.backend(), "SELECT id, name, position FROM {store} ORDER BY position, name");
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .fetch_all(&mut *c)
        .await?
        .iter()
        .map(|r| StoreRow { id: r.uuid("id"), name: r.str("name"), position: opt_i64(r, "position").unwrap_or(0) })
        .collect()))
}

pub async fn insert_store(conn: &mut Conn, id: Uuid, name: &str, position: i64) -> AppResult<()> {
    let q = sql(conn.backend(), "INSERT INTO {store} (id, name, position) VALUES ($1::uuid, $2, $3)");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(name).bind(position as i32).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Rename a store. True when it exists.
pub async fn rename_store(conn: &mut Conn, id: Uuid, name: &str) -> AppResult<bool> {
    let q = sql(conn.backend(), "UPDATE {store} SET name = $2 WHERE id = $1::uuid");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(name).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Remove a store with its aisles; a line in one of its aisles is left without an aisle.
pub async fn delete_store(conn: &mut Conn, id: Uuid) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {item} SET aisle_id = NULL WHERE aisle_id IN (SELECT id FROM {aisle} WHERE store_id = $1::uuid)");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).execute(&mut *c).await.map(|_| ())?);
    let q = sql(conn.backend(), "DELETE FROM {aisle} WHERE store_id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).execute(&mut *c).await.map(|_| ())?);
    let q = sql(conn.backend(), "DELETE FROM {store} WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// The names of the lists (archived ones too) sorted by this store's aisles: those that name it,
/// and, when it is the first store, those that name none.
pub async fn lists_using_store(conn: &mut Conn, id: Uuid, first: bool) -> AppResult<Vec<String>> {
    let q = sql(conn.backend(), "SELECT name FROM {list} WHERE store_id = $1::uuid OR ($2 AND store_id IS NULL) ORDER BY name");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(first).fetch_all(&mut *c).await?.iter().map(|r| r.str("name")).collect()))
}

/// Every aisle of every store, in the order of the stores and then of the aisles.
pub async fn aisles(conn: &mut Conn) -> AppResult<Vec<AisleRow>> {
    let q = sql(
        conn.backend(),
        "SELECT a.id, a.store_id, a.name, a.position FROM {aisle} a JOIN {store} s ON s.id = a.store_id ORDER BY s.position, s.name, a.position, a.name",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q).fetch_all(&mut *c).await?.iter().map(aisle_row).collect()))
}

fn aisle_row<R: RowX>(r: &R) -> AisleRow {
    AisleRow { id: r.uuid("id"), store_id: r.uuid("store_id"), name: r.str("name"), position: opt_i64(r, "position").unwrap_or(0) }
}

pub async fn insert_aisle(conn: &mut Conn, a: &AisleRow) -> AppResult<()> {
    let q = sql(conn.backend(), "INSERT INTO {aisle} (id, store_id, name, position) VALUES ($1::uuid, $2::uuid, $3, $4)");
    on_conn!(conn, |c| sqlx::query(q).bind(a.id.to_string()).bind(a.store_id.to_string()).bind(&a.name).bind(a.position as i32).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Rename an aisle and move it. True when it exists.
pub async fn update_aisle(conn: &mut Conn, id: Uuid, name: &str, position: i64) -> AppResult<bool> {
    let q = sql(conn.backend(), "UPDATE {aisle} SET name = $2, position = $3 WHERE id = $1::uuid");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(name).bind(position as i32).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Remove aisles. The items in them are moved to `to` first (their list's Other).
pub async fn delete_aisles(conn: &mut Conn, ids: &[Uuid], to: Uuid) -> AppResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let q = sql(conn.backend(), "UPDATE {item} SET aisle_id = $2::uuid WHERE aisle_id IN {IDS:1}");
    on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).bind(to.to_string()).execute(&mut *c).await.map(|_| ())?);
    let q = sql(conn.backend(), "DELETE FROM {aisle} WHERE id IN {IDS:1}");
    on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// The lists that have a line (not removed) in one of these aisles.
pub async fn lists_with_items_in_aisles(conn: &mut Conn, ids: &[Uuid]) -> AppResult<Vec<Uuid>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let q = sql(conn.backend(), "SELECT DISTINCT list_id FROM {item} WHERE removed_at IS NULL AND aisle_id IN {IDS:1}");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).fetch_all(&mut *c).await?.iter().map(|r| r.uuid("list_id")).collect()))
}

// ----- lists -------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ListRow {
    pub id: Uuid,
    pub name: String,
    pub is_default: bool,
    pub store_id: Option<Uuid>,
    pub archived_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub created_by: String,
    pub revision: i64,
}

const LIST_COLS: &str = "id, name, is_default, store_id, {TS:archived_at} AS archived_at, created_at, updated_at, created_by, revision";

fn list_row<R: RowX>(r: &R) -> ListRow {
    ListRow {
        id: r.uuid("id"),
        name: r.str("name"),
        is_default: r.bool("is_default"),
        store_id: r.opt_uuid("store_id"),
        archived_at: opt_time(r, "archived_at"),
        created_at: r.time("created_at"),
        updated_at: r.time("updated_at"),
        created_by: r.str("created_by"),
        revision: r.i64("revision"),
    }
}

/// The lists, the default first, then by name. Archived ones only with `archived`.
pub async fn lists(conn: &mut Conn, archived: bool) -> AppResult<Vec<ListRow>> {
    let text = format!("SELECT {LIST_COLS} FROM {{list}} WHERE ($1 OR archived_at IS NULL) ORDER BY is_default DESC, lower(name), created_at");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(archived).fetch_all(&mut *c).await?.iter().map(list_row).collect()))
}

/// One list; `lock` takes its row lock until the end of the transaction (Postgres).
pub async fn list_get(conn: &mut Conn, id: Uuid, lock: bool) -> AppResult<Option<ListRow>> {
    let text = format!("SELECT {LIST_COLS} FROM {{list}} WHERE id = $1::uuid {}", if lock { "{FOR_UPDATE}" } else { "" });
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).fetch_optional(&mut *c).await?.as_ref().map(list_row)))
}

/// The lists that are not archived and hold a recipe built from this plan entry (a top-level
/// recipe with this `plan_entry_id`), the default first, then by name.
pub async fn lists_with_plan_entry(conn: &mut Conn, entry: &str) -> AppResult<Vec<ListRow>> {
    let text = format!(
        "SELECT {LIST_COLS} FROM {{list}} WHERE archived_at IS NULL \
         AND id IN (SELECT list_id FROM {{list_recipe}} WHERE plan_entry_id = $1 AND parent_id IS NULL) \
         ORDER BY is_default DESC, lower(name), created_at"
    );
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(entry).fetch_all(&mut *c).await?.iter().map(list_row).collect()))
}

/// The id of the default list.
pub async fn default_list_id(conn: &mut Conn) -> AppResult<Option<Uuid>> {
    let q = sql(conn.backend(), "SELECT id FROM {list} WHERE is_default");
    Ok(on_conn!(conn, |c| sqlx::query(q).fetch_optional(&mut *c).await?.as_ref().map(|r| r.uuid("id"))))
}

pub async fn insert_list(conn: &mut Conn, id: Uuid, name: &str, is_default: bool, store_id: Option<Uuid>, by: &str) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {list} (id, name, is_default, store_id, created_at, updated_at, created_by, revision) VALUES ($1::uuid, $2, $3, $4::uuid, {NOW}, {NOW}, $5, 1)",
    );
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(name).bind(is_default).bind(opt_id(store_id)).bind(by).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

pub async fn set_list_name(conn: &mut Conn, id: Uuid, name: &str) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {list} SET name = $2 WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(name).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

pub async fn set_list_store(conn: &mut Conn, id: Uuid, store_id: Option<Uuid>) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {list} SET store_id = $2::uuid WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(opt_id(store_id)).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Archive (now) or bring back a list.
pub async fn set_list_archived(conn: &mut Conn, id: Uuid, archived: bool) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {list} SET archived_at = CASE WHEN $2 THEN {NOW} ELSE NULL END WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(archived).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Make `id` the default list: the old default stops being it first (the unique index allows
/// one). The old default's id, if another list was the default.
pub async fn set_default_list(conn: &mut Conn, id: Uuid) -> AppResult<Option<Uuid>> {
    let old = default_list_id(conn).await?.filter(|o| *o != id);
    let q = sql(conn.backend(), "UPDATE {list} SET is_default = false, updated_at = {NOW} WHERE is_default AND id <> $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).execute(&mut *c).await.map(|_| ())?);
    let q = sql(conn.backend(), "UPDATE {list} SET is_default = true WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).execute(&mut *c).await.map(|_| ())?);
    Ok(old)
}

/// Raise a list's revision by one (and its `updated_at`). The new revision.
pub async fn bump_list(conn: &mut Conn, id: Uuid) -> AppResult<i64> {
    let q = sql(conn.backend(), "UPDATE {list} SET revision = revision + 1, updated_at = {NOW} WHERE id = $1::uuid RETURNING revision");
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(q).bind(id.to_string()).fetch_one(&mut *c).await?))
}

/// Set a list's `updated_at` without raising its revision (a tick).
pub async fn touch_list(conn: &mut Conn, id: Uuid) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {list} SET updated_at = {NOW} WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Delete a list with its recipes, lines and sources (the foreign keys cascade) and the marks
/// of its lines and recipes. True when it existed.
pub async fn delete_list(conn: &mut Conn, id: Uuid) -> AppResult<bool> {
    let items: Vec<Uuid> = items_of_list(conn, id, true).await?.iter().map(|i| i.id).collect();
    let recipes: Vec<Uuid> = list_recipes(conn, id).await?.iter().map(|r| r.id).collect();
    delete_marks(conn, KEEP_APART_PREFIX, &items).await?;
    delete_marks(conn, SKIPPED_PREFIX, &recipes).await?;
    let q = sql(conn.backend(), "DELETE FROM {list} WHERE id = $1::uuid");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Per list: open lines, ticked lines (removed ones not counted) and the newest outbox id.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListStats {
    pub open: i64,
    pub checked: i64,
    pub change: i64,
}

pub async fn list_stats(conn: &mut Conn, ids: &[Uuid]) -> AppResult<HashMap<Uuid, ListStats>> {
    let mut out: HashMap<Uuid, ListStats> = ids.iter().map(|i| (*i, ListStats::default())).collect();
    if ids.is_empty() {
        return Ok(out);
    }
    let q = sql(
        conn.backend(),
        "SELECT list_id, count(*) FILTER (WHERE checked_at IS NULL) AS open, count(*) FILTER (WHERE checked_at IS NOT NULL) AS checked \
         FROM {item} WHERE removed_at IS NULL AND list_id IN {IDS:1} GROUP BY list_id",
    );
    let rows: Vec<(Uuid, i64, i64)> =
        on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).fetch_all(&mut *c).await?.iter().map(|r| (r.uuid("list_id"), r.i64("open"), r.i64("checked"))).collect());
    for (id, open, checked) in rows {
        let e = out.entry(id).or_default();
        e.open = open;
        e.checked = checked;
    }
    let q = sql(conn.backend(), "SELECT list_id, max(id) AS change FROM {outbox} WHERE list_id IN {IDS:1} GROUP BY list_id");
    let rows: Vec<(Uuid, i64)> = on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).fetch_all(&mut *c).await?.iter().map(|r| (r.uuid("list_id"), r.i64("change"))).collect());
    for (id, change) in rows {
        out.entry(id).or_default().change = change;
    }
    Ok(out)
}

// ----- recipes on a list -------------------------------------------------------------------

/// One addition of a recipe to a list (`shopping_list_recipe`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ListRecipeRow {
    pub id: Uuid,
    pub list_id: Uuid,
    /// A soft reference: the recipe's id when it was added; no foreign key.
    pub recipe_id: String,
    pub recipe_title: String,
    /// The recipe's blob sha when it was added.
    pub recipe_revision: String,
    pub servings: Option<f64>,
    pub base_servings: Option<f64>,
    pub scale_factor: f64,
    pub parent_id: Option<Uuid>,
    /// The meal plan entry this recipe was built from (a top-level recipe only; its uuid as
    /// text). On one list, one recipe belongs to one entry.
    pub plan_entry_id: Option<String>,
    /// The entry's day when the list was last built from the plan.
    pub plan_day: Option<NaiveDate>,
    /// The factor the plan asked for when the list was last built from it.
    pub plan_factor: Option<f64>,
    pub added_by: String,
    /// Ignored by [`insert_list_recipe`] (the database sets it).
    pub added_at: DateTime<Utc>,
}

const LIST_RECIPE_COLS: &str =
    "id, list_id, recipe_id, recipe_title, recipe_revision, servings, base_servings, scale_factor, parent_id, plan_entry_id, {DAY:plan_day} AS plan_day, plan_factor, added_by, added_at";

fn list_recipe_row<R: RowX>(r: &R) -> ListRecipeRow {
    ListRecipeRow {
        id: r.uuid("id"),
        list_id: r.uuid("list_id"),
        recipe_id: r.str("recipe_id"),
        recipe_title: r.str("recipe_title"),
        recipe_revision: r.str("recipe_revision"),
        servings: r.opt_f64("servings"),
        base_servings: r.opt_f64("base_servings"),
        scale_factor: r.opt_f64("scale_factor").unwrap_or(1.0),
        parent_id: r.opt_uuid("parent_id"),
        plan_entry_id: r.opt_str("plan_entry_id"),
        plan_day: r.opt_str("plan_day").and_then(|d| NaiveDate::parse_from_str(&d, "%Y-%m-%d").ok()),
        plan_factor: r.opt_f64("plan_factor"),
        added_by: r.str("added_by"),
        added_at: r.time("added_at"),
    }
}

/// The recipes on a list, in the order they were added.
pub async fn list_recipes(conn: &mut Conn, list_id: Uuid) -> AppResult<Vec<ListRecipeRow>> {
    let text = format!("SELECT {LIST_RECIPE_COLS} FROM {{list_recipe}} WHERE list_id = $1::uuid ORDER BY added_at, id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).fetch_all(&mut *c).await?.iter().map(list_recipe_row).collect()))
}

pub async fn list_recipe_get(conn: &mut Conn, id: Uuid) -> AppResult<Option<ListRecipeRow>> {
    let text = format!("SELECT {LIST_RECIPE_COLS} FROM {{list_recipe}} WHERE id = $1::uuid");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).fetch_optional(&mut *c).await?.as_ref().map(list_recipe_row)))
}

pub async fn insert_list_recipe(conn: &mut Conn, r: &ListRecipeRow) -> AppResult<()> {
    insert_list_recipe_with(conn, r, None).await
}

/// [`insert_list_recipe`] with `added_at` taken from the row: the recipes one build from the meal
/// plan adds get times a microsecond apart, so they keep the plan's order on the list.
pub async fn insert_list_recipe_at(conn: &mut Conn, r: &ListRecipeRow) -> AppResult<()> {
    insert_list_recipe_with(conn, r, Some(r.added_at)).await
}

async fn insert_list_recipe_with(conn: &mut Conn, r: &ListRecipeRow, at: Option<DateTime<Utc>>) -> AppResult<()> {
    let at_sql = if conn.backend() == Backend::Postgres { "coalesce($14::timestamptz, now())" } else { "coalesce($14, {NOW})" };
    let text = format!(
        "INSERT INTO {{list_recipe}} (id, list_id, recipe_id, recipe_title, recipe_revision, servings, base_servings, scale_factor, parent_id, plan_entry_id, plan_day, plan_factor, added_by, added_at) \
         VALUES ($1::uuid, $2::uuid, $3, $4, $5, $6, $7, $8, $9::uuid, $10, $12::date, $13, $11, {at_sql})"
    );
    let q = sql(conn.backend(), &text);
    on_conn!(conn, |c| sqlx::query(q)
        .bind(r.id.to_string())
        .bind(r.list_id.to_string())
        .bind(&r.recipe_id)
        .bind(&r.recipe_title)
        .bind(&r.recipe_revision)
        .bind(r.servings)
        .bind(r.base_servings)
        .bind(r.scale_factor)
        .bind(opt_id(r.parent_id))
        .bind(&r.plan_entry_id)
        .bind(&r.added_by)
        .bind(r.plan_day.map(|d| d.format("%Y-%m-%d").to_string()))
        .bind(r.plan_factor)
        .bind(at.map(super::backend::sqlite_ts))
        .execute(&mut *c)
        .await.map(|_| ())?);
    Ok(())
}

/// Store the day and factor a recipe on a list was last built from the plan with.
pub async fn set_plan_mark(conn: &mut Conn, id: Uuid, plan_day: Option<NaiveDate>, plan_factor: Option<f64>) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {list_recipe} SET plan_day = $2::date, plan_factor = $3 WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q)
        .bind(id.to_string())
        .bind(plan_day.map(|d| d.format("%Y-%m-%d").to_string()))
        .bind(plan_factor)
        .execute(&mut *c)
        .await
        .map(|_| ())?);
    Ok(())
}

// ----- plan entries a list declined --------------------------------------------------------

/// The plan entries whose recipe left this list and stays off it
/// (`shopping_list_plan_declined`): entry id → `removed` or `emptied`.
pub async fn plan_declined(conn: &mut Conn, list_id: Uuid) -> AppResult<HashMap<String, String>> {
    let q = sql(conn.backend(), "SELECT plan_entry_id, why FROM {list_plan_declined} WHERE list_id = $1::uuid");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).fetch_all(&mut *c).await?.iter().map(|r| (r.str("plan_entry_id"), r.str("why"))).collect()))
}

/// Remember that the recipe of plan entry `entry` left the list (`why`: `removed` or
/// `emptied`); a row that is there already takes the new reason and time.
pub async fn decline_plan_entry(conn: &mut Conn, list_id: Uuid, entry: &str, why: &str) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {list_plan_declined} (list_id, plan_entry_id, why, at) VALUES ($1::uuid, $2, $3, {NOW}) \
         ON CONFLICT (list_id, plan_entry_id) DO UPDATE SET why = excluded.why, at = excluded.at",
    );
    on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(entry).bind(why).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Forget that these plan entries left the list (they are added again). The rows deleted.
pub async fn undecline_plan_entries(conn: &mut Conn, list_id: Uuid, entries: &[String]) -> AppResult<u64> {
    if entries.is_empty() {
        return Ok(0);
    }
    let q = sql(conn.backend(), "DELETE FROM {list_plan_declined} WHERE list_id = $1::uuid AND plan_entry_id IN {TEXTS:2}");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(texts_json(entries)).execute(&mut *c).await?.rows_affected()))
}

/// Store a recipe entry's servings, scale factor, title and revision (a rescale or a refresh).
pub async fn update_list_recipe(conn: &mut Conn, r: &ListRecipeRow) -> AppResult<bool> {
    let q = sql(
        conn.backend(),
        "UPDATE {list_recipe} SET recipe_title = $2, recipe_revision = $3, servings = $4, base_servings = $5, scale_factor = $6 WHERE id = $1::uuid",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .bind(r.id.to_string())
        .bind(&r.recipe_title)
        .bind(&r.recipe_revision)
        .bind(r.servings)
        .bind(r.base_servings)
        .bind(r.scale_factor)
        .execute(&mut *c)
        .await?
        .rows_affected())
        == 1)
}

/// Delete a recipe entry; its sources and its expanded sub-recipes (and theirs) go with it
/// (the foreign keys cascade), and so do the skipped-staples marks of all of them. The lines
/// the sources belonged to stay: the caller recomputes or removes them. True when it existed.
pub async fn delete_list_recipe(conn: &mut Conn, id: Uuid) -> AppResult<bool> {
    // the entry and its descendants, for their marks
    let mut all = vec![id];
    let mut frontier = vec![id];
    while !frontier.is_empty() {
        let q = sql(conn.backend(), "SELECT id FROM {list_recipe} WHERE parent_id IN {IDS:1}");
        let kids: Vec<Uuid> = on_conn!(conn, |c| sqlx::query(q).bind(ids_json(&frontier)).fetch_all(&mut *c).await?.iter().map(|r| r.uuid("id")).collect());
        frontier = kids.into_iter().filter(|k| !all.contains(k)).collect();
        all.extend(frontier.iter().copied());
    }
    delete_marks(conn, SKIPPED_PREFIX, &all).await?;
    let q = sql(conn.backend(), "DELETE FROM {list_recipe} WHERE id = $1::uuid");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).execute(&mut *c).await?.rows_affected()) == 1)
}

/// The recipe entries of a list that a live line (open or ticked, not removed) has a source of.
pub async fn live_list_recipe_ids(conn: &mut Conn, list_id: Uuid) -> AppResult<HashSet<Uuid>> {
    let q = sql(
        conn.backend(),
        "SELECT DISTINCT s.list_recipe_id FROM {item_source} s JOIN {item} i ON i.id = s.item_id \
         WHERE i.list_id = $1::uuid AND i.removed_at IS NULL AND s.list_recipe_id IS NOT NULL",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).fetch_all(&mut *c).await?.iter().map(|r| r.uuid("list_recipe_id")).collect()))
}

/// The removed lines that have a source of one of these recipe entries.
pub async fn removed_items_of_list_recipes(conn: &mut Conn, list_recipe_ids: &[Uuid]) -> AppResult<Vec<Uuid>> {
    if list_recipe_ids.is_empty() {
        return Ok(vec![]);
    }
    let q = sql(
        conn.backend(),
        "SELECT DISTINCT i.id FROM {item} i JOIN {item_source} s ON s.item_id = i.id \
         WHERE i.removed_at IS NOT NULL AND s.list_recipe_id IN {IDS:1}",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(ids_json(list_recipe_ids)).fetch_all(&mut *c).await?.iter().map(|r| r.uuid("id")).collect()))
}

/// Of these lines, the removed ones that have no source left.
pub async fn sourceless_removed_items(conn: &mut Conn, ids: &[Uuid]) -> AppResult<Vec<Uuid>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let q = sql(
        conn.backend(),
        "SELECT i.id FROM {item} i WHERE i.id IN {IDS:1} AND i.removed_at IS NOT NULL \
         AND NOT EXISTS (SELECT 1 FROM {item_source} s WHERE s.item_id = i.id) ORDER BY i.position, i.id",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).fetch_all(&mut *c).await?.iter().map(|r| r.uuid("id")).collect()))
}

/// A staple left out when a recipe was added (`skipped_staples` of a list).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkippedStaple {
    pub food_key: String,
    pub name: String,
    pub amount_text: String,
}

/// Store the staples skipped when this recipe entry was added (replacing what was stored; an
/// empty list removes the mark).
pub async fn set_skipped_staples(conn: &mut Conn, list_recipe_id: Uuid, staples: &[SkippedStaple]) -> AppResult<()> {
    let key = format!("{SKIPPED_PREFIX}{list_recipe_id}");
    if staples.is_empty() {
        setting_delete(conn, &key).await?;
        return Ok(());
    }
    setting_set(conn, &key, &serde_json::to_string(staples).unwrap_or_else(|_| "[]".into())).await
}

/// The skipped staples of these recipe entries, by entry.
pub async fn skipped_staples(conn: &mut Conn, list_recipe_ids: &[Uuid]) -> AppResult<HashMap<Uuid, Vec<SkippedStaple>>> {
    if list_recipe_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let keys: Vec<String> = list_recipe_ids.iter().map(|i| format!("{SKIPPED_PREFIX}{i}")).collect();
    let q = sql(conn.backend(), "SELECT key, value FROM {setting} WHERE key IN {TEXTS:1}");
    let rows: Vec<(String, String)> = on_conn!(conn, |c| sqlx::query(q).bind(texts_json(&keys)).fetch_all(&mut *c).await?.iter().map(|r| (r.str("key"), r.str("value"))).collect());
    let mut out = HashMap::new();
    for (k, v) in rows {
        let Some(id) = k.strip_prefix(SKIPPED_PREFIX).and_then(|s| Uuid::parse_str(s).ok()) else { continue };
        out.insert(id, serde_json::from_str(&v).unwrap_or_default());
    }
    Ok(out)
}

// ----- lines -------------------------------------------------------------------------------

/// One line of a list (`shopping_item`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemRow {
    pub id: Uuid,
    pub list_id: Uuid,
    pub food_key: String,
    pub name: String,
    /// The line as shown (`override_text` when set), stored when a write changes the line.
    pub display_text: String,
    pub note: Option<String>,
    pub aisle_id: Option<Uuid>,
    pub total_min: Option<f64>,
    pub total_max: Option<f64>,
    pub total_unit: Option<String>,
    pub estimate: bool,
    pub to_taste: bool,
    pub override_text: Option<String>,
    /// Set by [`tick`] and [`untick`] only.
    pub checked_at: Option<DateTime<Utc>>,
    pub checked_by: Option<String>,
    pub bought_text: Option<String>,
    pub bought_min: Option<f64>,
    pub bought_max: Option<f64>,
    pub bought_unit: Option<String>,
    pub extra_of: Option<Uuid>,
    /// Set by [`remove_item`] and [`unremove_item`] only.
    pub removed_at: Option<DateTime<Utc>>,
    pub removed_by: Option<String>,
    pub changed_remote: bool,
    pub position: f64,
    pub added_by: String,
    /// Ignored by [`insert_item`] (the database sets it).
    pub added_at: DateTime<Utc>,
    pub revision: i64,
}

impl ItemRow {
    /// A new line: not ticked, not removed, revision 1.
    pub fn new(list_id: Uuid, food_key: &str, name: &str, aisle_id: Option<Uuid>, position: f64, added_by: &str) -> ItemRow {
        ItemRow {
            id: Uuid::new_v4(),
            list_id,
            food_key: food_key.to_string(),
            name: name.to_string(),
            display_text: name.to_string(),
            note: None,
            aisle_id,
            total_min: None,
            total_max: None,
            total_unit: None,
            estimate: false,
            to_taste: false,
            override_text: None,
            checked_at: None,
            checked_by: None,
            bought_text: None,
            bought_min: None,
            bought_max: None,
            bought_unit: None,
            extra_of: None,
            removed_at: None,
            removed_by: None,
            changed_remote: false,
            position,
            added_by: added_by.to_string(),
            added_at: Utc::now(),
            revision: 1,
        }
    }

    pub fn is_open(&self) -> bool {
        self.checked_at.is_none() && self.removed_at.is_none()
    }
}

const ITEM_COLS: &str = "id, list_id, food_key, name, display_text, note, aisle_id, total_min, total_max, total_unit, estimate, to_taste, override_text, \
     {TS:checked_at} AS checked_at, checked_by, bought_text, bought_min, bought_max, bought_unit, extra_of, {TS:removed_at} AS removed_at, removed_by, \
     changed_remote, position, added_by, added_at, revision";

fn item_row<R: RowX>(r: &R) -> ItemRow {
    ItemRow {
        id: r.uuid("id"),
        list_id: r.uuid("list_id"),
        food_key: r.str("food_key"),
        name: r.str("name"),
        display_text: r.str("display_text"),
        note: r.opt_str("note"),
        aisle_id: r.opt_uuid("aisle_id"),
        total_min: r.opt_f64("total_min"),
        total_max: r.opt_f64("total_max"),
        total_unit: r.opt_str("total_unit"),
        estimate: r.bool("estimate"),
        to_taste: r.bool("to_taste"),
        override_text: r.opt_str("override_text"),
        checked_at: opt_time(r, "checked_at"),
        checked_by: r.opt_str("checked_by"),
        bought_text: r.opt_str("bought_text"),
        bought_min: r.opt_f64("bought_min"),
        bought_max: r.opt_f64("bought_max"),
        bought_unit: r.opt_str("bought_unit"),
        extra_of: r.opt_uuid("extra_of"),
        removed_at: opt_time(r, "removed_at"),
        removed_by: r.opt_str("removed_by"),
        changed_remote: r.bool("changed_remote"),
        position: r.opt_f64("position").unwrap_or(0.0),
        added_by: r.str("added_by"),
        added_at: r.time("added_at"),
        revision: r.i64("revision"),
    }
}

/// The lines of a list in their order; removed ones only with `with_removed`.
pub async fn items_of_list(conn: &mut Conn, list_id: Uuid, with_removed: bool) -> AppResult<Vec<ItemRow>> {
    let text = format!("SELECT {ITEM_COLS} FROM {{item}} WHERE list_id = $1::uuid AND ($2 OR removed_at IS NULL) ORDER BY position, added_at, id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(with_removed).fetch_all(&mut *c).await?.iter().map(item_row).collect()))
}

/// The lines of a list with this food key (removed ones included), in their order.
pub async fn items_of_food(conn: &mut Conn, list_id: Uuid, food_key: &str) -> AppResult<Vec<ItemRow>> {
    let text = format!("SELECT {ITEM_COLS} FROM {{item}} WHERE list_id = $1::uuid AND food_key = $2 ORDER BY position, added_at, id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(food_key).fetch_all(&mut *c).await?.iter().map(item_row).collect()))
}

/// The lines of any list with one of these food keys that are open (not ticked, not removed).
pub async fn open_items_of_foods(conn: &mut Conn, food_keys: &[String]) -> AppResult<Vec<ItemRow>> {
    if food_keys.is_empty() {
        return Ok(vec![]);
    }
    let text = format!("SELECT {ITEM_COLS} FROM {{item}} WHERE checked_at IS NULL AND removed_at IS NULL AND food_key IN {{TEXTS:1}} ORDER BY list_id, position");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(texts_json(food_keys)).fetch_all(&mut *c).await?.iter().map(item_row).collect()))
}

/// The lines that hold extra demand for this ticked line (removed ones left out).
pub async fn extra_items(conn: &mut Conn, of: Uuid) -> AppResult<Vec<ItemRow>> {
    let text = format!("SELECT {ITEM_COLS} FROM {{item}} WHERE extra_of = $1::uuid AND removed_at IS NULL ORDER BY position, added_at, id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(of.to_string()).fetch_all(&mut *c).await?.iter().map(item_row).collect()))
}

/// One line; `lock` takes its row lock until the end of the transaction (Postgres), so two
/// ticks of the same line wait for each other.
pub async fn item_get(conn: &mut Conn, id: Uuid, lock: bool) -> AppResult<Option<ItemRow>> {
    let text = format!("SELECT {ITEM_COLS} FROM {{item}} WHERE id = $1::uuid {}", if lock { "{FOR_UPDATE}" } else { "" });
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).fetch_optional(&mut *c).await?.as_ref().map(item_row)))
}

/// Several lines by id, in one statement (ids that name no line are left out), in the order of
/// the list (`position, added_at, id`); `lock` takes their row locks as [`item_get`] does. The
/// caller keys them by id when it needs another order.
pub async fn items_by_ids(conn: &mut Conn, ids: &[Uuid], lock: bool) -> AppResult<Vec<ItemRow>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let text = format!("SELECT {ITEM_COLS} FROM {{item}} WHERE id IN {{IDS:1}} ORDER BY position, added_at, id {}", if lock { "{FOR_UPDATE}" } else { "" });
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).fetch_all(&mut *c).await?.iter().map(item_row).collect()))
}

/// The lines of a list with one of these food keys (removed ones included), in their order:
/// [`items_of_food`] for several foods in one statement.
pub async fn items_of_foods(conn: &mut Conn, list_id: Uuid, food_keys: &[String]) -> AppResult<Vec<ItemRow>> {
    if food_keys.is_empty() {
        return Ok(vec![]);
    }
    let text = format!("SELECT {ITEM_COLS} FROM {{item}} WHERE list_id = $1::uuid AND food_key IN {{TEXTS:2}} ORDER BY position, added_at, id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(texts_json(food_keys)).fetch_all(&mut *c).await?.iter().map(item_row).collect()))
}

/// The position after the last line of a list.
pub async fn next_position(conn: &mut Conn, list_id: Uuid) -> AppResult<f64> {
    let q = sql(conn.backend(), "SELECT max(position) AS p FROM {item} WHERE list_id = $1::uuid");
    let p = on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).fetch_one(&mut *c).await?.opt_f64("p"));
    Ok(p.map(|p| p.floor() + 1.0).unwrap_or(1.0))
}

/// Insert a line as it is (its times are set by the database; a ticked or removed state is
/// not inserted: use [`tick`] or [`remove_item`] after).
pub async fn insert_item(conn: &mut Conn, i: &ItemRow) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {item} (id, list_id, food_key, name, display_text, note, aisle_id, total_min, total_max, total_unit, estimate, to_taste, override_text, \
         extra_of, changed_remote, position, added_by, added_at, updated_at, revision) \
         VALUES ($1::uuid, $2::uuid, $3, $4, $5, $6, $7::uuid, $8, $9, $10, $11, $12, $13, $14::uuid, $15, $16, $17, {NOW}, {NOW}, $18)",
    );
    on_conn!(conn, |c| sqlx::query(q)
        .bind(i.id.to_string())
        .bind(i.list_id.to_string())
        .bind(&i.food_key)
        .bind(&i.name)
        .bind(&i.display_text)
        .bind(&i.note)
        .bind(opt_id(i.aisle_id))
        .bind(i.total_min)
        .bind(i.total_max)
        .bind(&i.total_unit)
        .bind(i.estimate)
        .bind(i.to_taste)
        .bind(&i.override_text)
        .bind(opt_id(i.extra_of))
        .bind(i.changed_remote)
        .bind(i.position)
        .bind(&i.added_by)
        .bind(i.revision)
        .execute(&mut *c)
        .await.map(|_| ())?);
    Ok(())
}

/// Store the fields a write changes: name, food key, the computed columns, note, aisle,
/// override, the bought snapshot, `extra_of`, `changed_remote`, position and revision. Times
/// (`checked_at`, `removed_at`) are set by their own functions. True when the line exists.
pub async fn save_item(conn: &mut Conn, i: &ItemRow) -> AppResult<bool> {
    let q = sql(
        conn.backend(),
        "UPDATE {item} SET food_key = $2, name = $3, display_text = $4, note = $5, aisle_id = $6::uuid, total_min = $7, total_max = $8, total_unit = $9, \
         estimate = $10, to_taste = $11, override_text = $12, bought_text = $13, bought_min = $14, bought_max = $15, bought_unit = $16, \
         extra_of = $17::uuid, changed_remote = $18, position = $19, revision = $20, updated_at = {NOW} WHERE id = $1::uuid",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .bind(i.id.to_string())
        .bind(&i.food_key)
        .bind(&i.name)
        .bind(&i.display_text)
        .bind(&i.note)
        .bind(opt_id(i.aisle_id))
        .bind(i.total_min)
        .bind(i.total_max)
        .bind(&i.total_unit)
        .bind(i.estimate)
        .bind(i.to_taste)
        .bind(&i.override_text)
        .bind(&i.bought_text)
        .bind(i.bought_min)
        .bind(i.bought_max)
        .bind(&i.bought_unit)
        .bind(opt_id(i.extra_of))
        .bind(i.changed_remote)
        .bind(i.position)
        .bind(i.revision)
        .execute(&mut *c)
        .await?
        .rows_affected())
        == 1)
}

/// Tick a line now, by `by`, with what it said (the bought snapshot).
pub async fn tick(conn: &mut Conn, id: Uuid, by: &str, bought_text: &str, bought_min: Option<f64>, bought_max: Option<f64>, bought_unit: Option<&str>) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "UPDATE {item} SET checked_at = {NOW}, checked_by = $2, bought_text = $3, bought_min = $4, bought_max = $5, bought_unit = $6, updated_at = {NOW} WHERE id = $1::uuid",
    );
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(by).bind(bought_text).bind(bought_min).bind(bought_max).bind(bought_unit).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Untick a line: the tick and the bought snapshot are cleared.
pub async fn untick(conn: &mut Conn, id: Uuid) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "UPDATE {item} SET checked_at = NULL, checked_by = NULL, bought_text = NULL, bought_min = NULL, bought_max = NULL, bought_unit = NULL, updated_at = {NOW} WHERE id = $1::uuid",
    );
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Mark a line removed by `by` (its row and sources stay, so nothing recreates it).
pub async fn remove_item(conn: &mut Conn, id: Uuid, by: &str) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {item} SET removed_at = {NOW}, removed_by = $2, updated_at = {NOW} WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(by).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Bring a removed line back (a person added that food again).
pub async fn unremove_item(conn: &mut Conn, id: Uuid) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {item} SET removed_at = NULL, removed_by = NULL, updated_at = {NOW} WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Delete lines for good, with their sources and "keep apart" marks; lines that held extra
/// demand for them lose the link.
pub async fn delete_items(conn: &mut Conn, ids: &[Uuid]) -> AppResult<u64> {
    if ids.is_empty() {
        return Ok(0);
    }
    delete_marks(conn, KEEP_APART_PREFIX, ids).await?;
    let q = sql(conn.backend(), "UPDATE {item} SET extra_of = NULL WHERE extra_of IN {IDS:1}");
    on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).execute(&mut *c).await.map(|_| ())?);
    let q = sql(conn.backend(), "DELETE FROM {item} WHERE id IN {IDS:1}");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).execute(&mut *c).await?.rows_affected()))
}

/// Delete the ticked lines of a list (removed ones stay), as [`delete_items`]. Their ids.
pub async fn delete_checked(conn: &mut Conn, list_id: Uuid) -> AppResult<Vec<Uuid>> {
    let q = sql(conn.backend(), "SELECT id FROM {item} WHERE list_id = $1::uuid AND checked_at IS NOT NULL AND removed_at IS NULL ORDER BY position");
    let ids: Vec<Uuid> = on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).fetch_all(&mut *c).await?.iter().map(|r| r.uuid("id")).collect());
    delete_items(conn, &ids).await?;
    Ok(ids)
}

/// The items that have a "keep apart" mark, of these.
pub async fn kept_apart(conn: &mut Conn, ids: &[Uuid]) -> AppResult<HashSet<Uuid>> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let keys: Vec<String> = ids.iter().map(|i| format!("{KEEP_APART_PREFIX}{i}")).collect();
    let q = sql(conn.backend(), "SELECT key FROM {setting} WHERE key IN {TEXTS:1}");
    let rows: Vec<String> = on_conn!(conn, |c| sqlx::query(q).bind(texts_json(&keys)).fetch_all(&mut *c).await?.iter().map(|r| r.str("key")).collect());
    Ok(rows.iter().filter_map(|k| k.strip_prefix(KEEP_APART_PREFIX).and_then(|s| Uuid::parse_str(s).ok())).collect())
}

/// Mark a line "keep apart" (or clear the mark).
pub async fn set_kept_apart(conn: &mut Conn, id: Uuid, apart: bool) -> AppResult<()> {
    let key = format!("{KEEP_APART_PREFIX}{id}");
    if apart {
        setting_set(conn, &key, "1").await
    } else {
        setting_delete(conn, &key).await.map(|_| ())
    }
}

// ----- sources -----------------------------------------------------------------------------

/// Where a line's amount came from (`shopping_item_source`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceRow {
    pub id: Uuid,
    pub item_id: Uuid,
    /// `recipe`, `plan`, `hand` or `remote`.
    pub kind: String,
    pub list_recipe_id: Option<Uuid>,
    /// The unscaled amount.
    pub base_min: Option<f64>,
    pub base_max: Option<f64>,
    pub unit: Option<String>,
    pub fixed: bool,
    pub optional: bool,
    pub note: Option<String>,
    pub raw_text: Option<String>,
    /// The ingredient name as written.
    pub name: String,
    pub position: i64,
}

const SOURCE_COLS: &str = "s.id, s.item_id, s.kind, s.list_recipe_id, s.base_min, s.base_max, s.unit, s.fixed, s.optional, s.note, s.raw_text, s.name, s.position";

fn source_row<R: RowX>(r: &R) -> SourceRow {
    SourceRow {
        id: r.uuid("id"),
        item_id: r.uuid("item_id"),
        kind: r.str("kind"),
        list_recipe_id: r.opt_uuid("list_recipe_id"),
        base_min: r.opt_f64("base_min"),
        base_max: r.opt_f64("base_max"),
        unit: r.opt_str("unit"),
        fixed: r.bool("fixed"),
        optional: r.bool("optional"),
        note: r.opt_str("note"),
        raw_text: r.opt_str("raw_text"),
        name: r.str("name"),
        position: opt_i64(r, "position").unwrap_or(0),
    }
}

/// Every source of the lines of a list (removed lines included), by line, each line's in order.
pub async fn sources_of_list(conn: &mut Conn, list_id: Uuid) -> AppResult<HashMap<Uuid, Vec<SourceRow>>> {
    let text = format!("SELECT {SOURCE_COLS} FROM {{item_source}} s JOIN {{item}} i ON i.id = s.item_id WHERE i.list_id = $1::uuid ORDER BY s.item_id, s.position, s.id");
    let q = sql(conn.backend(), &text);
    let rows: Vec<SourceRow> = on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).fetch_all(&mut *c).await?.iter().map(source_row).collect());
    let mut out: HashMap<Uuid, Vec<SourceRow>> = HashMap::new();
    for r in rows {
        out.entry(r.item_id).or_default().push(r);
    }
    Ok(out)
}

/// The sources of these lines, by line, each line's in order.
pub async fn sources_of_items(conn: &mut Conn, ids: &[Uuid]) -> AppResult<HashMap<Uuid, Vec<SourceRow>>> {
    let mut out: HashMap<Uuid, Vec<SourceRow>> = ids.iter().map(|i| (*i, vec![])).collect();
    if ids.is_empty() {
        return Ok(out);
    }
    let text = format!("SELECT {SOURCE_COLS} FROM {{item_source}} s WHERE s.item_id IN {{IDS:1}} ORDER BY s.item_id, s.position, s.id");
    let q = sql(conn.backend(), &text);
    let rows: Vec<SourceRow> = on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).fetch_all(&mut *c).await?.iter().map(source_row).collect());
    for r in rows {
        out.entry(r.item_id).or_default().push(r);
    }
    Ok(out)
}

/// The sources that belong to this recipe entry (on any line).
pub async fn sources_of_list_recipe(conn: &mut Conn, list_recipe_id: Uuid) -> AppResult<Vec<SourceRow>> {
    let text = format!("SELECT {SOURCE_COLS} FROM {{item_source}} s WHERE s.list_recipe_id = $1::uuid ORDER BY s.item_id, s.position, s.id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_recipe_id.to_string()).fetch_all(&mut *c).await?.iter().map(source_row).collect()))
}

/// The position after a line's last source.
pub async fn next_source_position(conn: &mut Conn, item_id: Uuid) -> AppResult<i64> {
    let q = sql(conn.backend(), "SELECT max(position) AS p FROM {item_source} WHERE item_id = $1::uuid");
    let p = on_conn!(conn, |c| sqlx::query(q).bind(item_id.to_string()).fetch_one(&mut *c).await?.opt_i32("p"));
    Ok(p.map(|p| i64::from(p) + 1).unwrap_or(0))
}

/// [`next_source_position`] of several lines in one statement: every id is in the answer (0
/// for a line without sources).
pub async fn next_source_positions(conn: &mut Conn, item_ids: &[Uuid]) -> AppResult<HashMap<Uuid, i64>> {
    let mut out: HashMap<Uuid, i64> = item_ids.iter().map(|i| (*i, 0)).collect();
    if item_ids.is_empty() {
        return Ok(out);
    }
    let q = sql(conn.backend(), "SELECT item_id, max(position) AS p FROM {item_source} WHERE item_id IN {IDS:1} GROUP BY item_id");
    let rows: Vec<(Uuid, Option<i32>)> = on_conn!(conn, |c| sqlx::query(q).bind(ids_json(item_ids)).fetch_all(&mut *c).await?.iter().map(|r| (r.uuid("item_id"), r.opt_i32("p"))).collect());
    for (id, p) in rows {
        out.insert(id, p.map(|p| i64::from(p) + 1).unwrap_or(0));
    }
    Ok(out)
}

pub async fn insert_source(conn: &mut Conn, s: &SourceRow) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {item_source} (id, item_id, kind, list_recipe_id, base_min, base_max, unit, fixed, optional, note, raw_text, name, position) \
         VALUES ($1::uuid, $2::uuid, $3, $4::uuid, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
    );
    on_conn!(conn, |c| sqlx::query(q)
        .bind(s.id.to_string())
        .bind(s.item_id.to_string())
        .bind(&s.kind)
        .bind(opt_id(s.list_recipe_id))
        .bind(s.base_min)
        .bind(s.base_max)
        .bind(&s.unit)
        .bind(s.fixed)
        .bind(s.optional)
        .bind(&s.note)
        .bind(&s.raw_text)
        .bind(&s.name)
        .bind(s.position as i32)
        .execute(&mut *c)
        .await.map(|_| ())?);
    Ok(())
}

/// Store a source's amount, flags, note, text, name and position. True when it exists.
pub async fn update_source(conn: &mut Conn, s: &SourceRow) -> AppResult<bool> {
    let q = sql(
        conn.backend(),
        "UPDATE {item_source} SET item_id = $2::uuid, kind = $3, list_recipe_id = $4::uuid, base_min = $5, base_max = $6, unit = $7, fixed = $8, optional = $9, \
         note = $10, raw_text = $11, name = $12, position = $13 WHERE id = $1::uuid",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .bind(s.id.to_string())
        .bind(s.item_id.to_string())
        .bind(&s.kind)
        .bind(opt_id(s.list_recipe_id))
        .bind(s.base_min)
        .bind(s.base_max)
        .bind(&s.unit)
        .bind(s.fixed)
        .bind(s.optional)
        .bind(&s.note)
        .bind(&s.raw_text)
        .bind(&s.name)
        .bind(s.position as i32)
        .execute(&mut *c)
        .await?
        .rows_affected())
        == 1)
}

/// Delete sources by id.
pub async fn delete_sources(conn: &mut Conn, ids: &[Uuid]) -> AppResult<u64> {
    if ids.is_empty() {
        return Ok(0);
    }
    let q = sql(conn.backend(), "DELETE FROM {item_source} WHERE id IN {IDS:1}");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).execute(&mut *c).await?.rows_affected()))
}

/// Delete the sources that hold the extra demand of a ticked line (a `recipe` source with no
/// recipe entry, which only a rescale, refresh or removal of a recipe makes, see
/// `service/shopping/recipes.rs`) from these lines. The number deleted.
pub async fn delete_extra_sources(conn: &mut Conn, item_ids: &[Uuid]) -> AppResult<u64> {
    if item_ids.is_empty() {
        return Ok(0);
    }
    let q = sql(conn.backend(), "DELETE FROM {item_source} WHERE item_id IN {IDS:1} AND kind = 'recipe' AND list_recipe_id IS NULL");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(ids_json(item_ids)).execute(&mut *c).await?.rows_affected()))
}

/// Delete a line's sources of one kind (`hand`, ...).
pub async fn delete_sources_of_kind(conn: &mut Conn, item_id: Uuid, kind: &str) -> AppResult<u64> {
    let q = sql(conn.backend(), "DELETE FROM {item_source} WHERE item_id = $1::uuid AND kind = $2");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(item_id.to_string()).bind(kind).execute(&mut *c).await?.rows_affected()))
}

/// Move every source of line `from` to line `to`, after the sources `to` has (their order
/// kept). The number moved.
pub async fn move_sources(conn: &mut Conn, from: Uuid, to: Uuid) -> AppResult<u64> {
    let start = next_source_position(conn, to).await?;
    let q = sql(conn.backend(), "UPDATE {item_source} SET item_id = $2::uuid, position = position + $3 WHERE item_id = $1::uuid");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(from.to_string()).bind(to.to_string()).bind(start as i32).execute(&mut *c).await?.rows_affected()))
}

/// Move some sources to line `to`, after the sources it has.
pub async fn move_sources_by_id(conn: &mut Conn, ids: &[Uuid], to: Uuid) -> AppResult<u64> {
    if ids.is_empty() {
        return Ok(0);
    }
    let start = next_source_position(conn, to).await?;
    let q = sql(conn.backend(), "UPDATE {item_source} SET item_id = $2::uuid, position = position + $3 WHERE id IN {IDS:1}");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).bind(to.to_string()).bind(start as i32).execute(&mut *c).await?.rows_affected()))
}

// ----- what the household learned ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StapleRow {
    pub food_key: String,
    pub name: String,
    pub synonyms: Vec<String>,
    pub running_low: bool,
    /// `staple` or `dismissed` (a suggestion that is not offered again).
    pub state: String,
}

/// Every staple and dismissed suggestion, by name.
pub async fn staples(conn: &mut Conn) -> AppResult<Vec<StapleRow>> {
    let q = sql(conn.backend(), "SELECT food_key, name, synonyms, running_low, state FROM {staple} ORDER BY lower(name), food_key");
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .fetch_all(&mut *c)
        .await?
        .iter()
        .map(|r| StapleRow {
            food_key: r.str("food_key"),
            name: r.str("name"),
            synonyms: serde_json::from_str(&r.str("synonyms")).unwrap_or_default(),
            running_low: r.bool("running_low"),
            state: r.str("state"),
        })
        .collect()))
}

/// Store a staple row, replacing the one of its food key.
pub async fn upsert_staple(conn: &mut Conn, s: &StapleRow) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {staple} (food_key, name, synonyms, running_low, state, updated_at) VALUES ($1, $2, $3, $4, $5, {NOW}) \
         ON CONFLICT (food_key) DO UPDATE SET name = excluded.name, synonyms = excluded.synonyms, running_low = excluded.running_low, \
         state = excluded.state, updated_at = excluded.updated_at",
    );
    let synonyms = serde_json::to_string(&s.synonyms).unwrap_or_else(|_| "[]".into());
    on_conn!(conn, |c| sqlx::query(q).bind(&s.food_key).bind(&s.name).bind(synonyms).bind(s.running_low).bind(&s.state).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Insert a staple unless its food key has a row. True when inserted.
pub async fn insert_staple_missing(conn: &mut Conn, s: &StapleRow) -> AppResult<bool> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {staple} (food_key, name, synonyms, running_low, state, updated_at) VALUES ($1, $2, $3, $4, $5, {NOW}) ON CONFLICT (food_key) DO NOTHING",
    );
    let synonyms = serde_json::to_string(&s.synonyms).unwrap_or_else(|_| "[]".into());
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(&s.food_key).bind(&s.name).bind(synonyms).bind(s.running_low).bind(&s.state).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Clear the "running low" mark of a staple.
pub async fn clear_running_low(conn: &mut Conn, food_key: &str) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {staple} SET running_low = false, updated_at = {NOW} WHERE food_key = $1 AND running_low");
    on_conn!(conn, |c| sqlx::query(q).bind(food_key).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Delete a staple row (of either state). True when there was one.
pub async fn delete_staple(conn: &mut Conn, food_key: &str) -> AppResult<bool> {
    let q = sql(conn.backend(), "DELETE FROM {staple} WHERE food_key = $1");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(food_key).execute(&mut *c).await?.rows_affected()) == 1)
}

/// A learned aisle: the aisle's name (matched by name, so it survives a change of store) and
/// who set it (`rule`, `ai` or `user`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FoodAisleRow {
    pub food_key: String,
    pub aisle_name: String,
    pub source: String,
}

/// The learned aisles of these foods.
pub async fn food_aisles(conn: &mut Conn, food_keys: &[String]) -> AppResult<HashMap<String, FoodAisleRow>> {
    if food_keys.is_empty() {
        return Ok(HashMap::new());
    }
    let q = sql(conn.backend(), "SELECT food_key, aisle_name, source FROM {food_aisle} WHERE food_key IN {TEXTS:1}");
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .bind(texts_json(food_keys))
        .fetch_all(&mut *c)
        .await?
        .iter()
        .map(|r| (r.str("food_key"), FoodAisleRow { food_key: r.str("food_key"), aisle_name: r.str("aisle_name"), source: r.str("source") }))
        .collect()))
}

/// Store a food's aisle. A `user` row is never replaced by a guess (`rule`, `ai`); a guess
/// never replaces another row. True when stored.
pub async fn set_food_aisle(conn: &mut Conn, food_key: &str, aisle_name: &str, source: &str) -> AppResult<bool> {
    let text = if source == "user" {
        "INSERT INTO {food_aisle} (food_key, aisle_name, source, updated_at) VALUES ($1, $2, $3, {NOW}) \
         ON CONFLICT (food_key) DO UPDATE SET aisle_name = excluded.aisle_name, source = excluded.source, updated_at = excluded.updated_at"
    } else {
        "INSERT INTO {food_aisle} (food_key, aisle_name, source, updated_at) VALUES ($1, $2, $3, {NOW}) ON CONFLICT (food_key) DO NOTHING"
    };
    let q = sql(conn.backend(), text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(food_key).bind(aisle_name).bind(source).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Every learned aisle, with the name a food is best shown by: a staple's name, else the name of
/// the newest line of that food on any list, else the food key. Ordered by that name.
pub async fn all_food_aisles(conn: &mut Conn) -> AppResult<Vec<(FoodAisleRow, String)>> {
    let q = sql(
        conn.backend(),
        "SELECT a.food_key, a.aisle_name, a.source, \
         coalesce((SELECT s.name FROM {staple} s WHERE s.food_key = a.food_key), \
                  (SELECT i.name FROM {item} i WHERE i.food_key = a.food_key ORDER BY i.added_at DESC, i.id LIMIT 1), \
                  a.food_key) AS name \
         FROM {food_aisle} a",
    );
    let mut rows: Vec<(FoodAisleRow, String)> = on_conn!(conn, |c| sqlx::query(q)
        .fetch_all(&mut *c)
        .await?
        .iter()
        .map(|r| (FoodAisleRow { food_key: r.str("food_key"), aisle_name: r.str("aisle_name"), source: r.str("source") }, r.str("name")))
        .collect());
    rows.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()).then_with(|| a.0.food_key.cmp(&b.0.food_key)));
    Ok(rows)
}

/// Rename the aisle every learned aisle of `old` names (an aisle was renamed).
pub async fn rename_food_aisles(conn: &mut Conn, old: &str, new: &str) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {food_aisle} SET aisle_name = $2, updated_at = {NOW} WHERE aisle_name = $1");
    on_conn!(conn, |c| sqlx::query(q).bind(old).bind(new).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// A stored conversion (`shopping_food_conversion`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConversionRow {
    pub food_key: String,
    pub from_unit: String,
    pub to_unit: String,
    pub factor: f64,
    /// `ai` or `user`.
    pub source: String,
}

/// The conversions of these foods, by food key.
pub async fn conversions(conn: &mut Conn, food_keys: &[String]) -> AppResult<HashMap<String, Vec<ConversionRow>>> {
    if food_keys.is_empty() {
        return Ok(HashMap::new());
    }
    let q = sql(conn.backend(), "SELECT food_key, from_unit, to_unit, factor, source FROM {food_conversion} WHERE food_key IN {TEXTS:1} ORDER BY food_key, from_unit, to_unit");
    let rows: Vec<ConversionRow> = on_conn!(conn, |c| sqlx::query(q)
        .bind(texts_json(food_keys))
        .fetch_all(&mut *c)
        .await?
        .iter()
        .map(|r| ConversionRow { food_key: r.str("food_key"), from_unit: r.str("from_unit"), to_unit: r.str("to_unit"), factor: r.opt_f64("factor").unwrap_or(1.0), source: r.str("source") })
        .collect());
    let mut out: HashMap<String, Vec<ConversionRow>> = HashMap::new();
    for r in rows {
        out.entry(r.food_key.clone()).or_default().push(r);
    }
    Ok(out)
}

/// Store a conversion. A `user` row replaces what was there; an `ai` row never replaces one.
pub async fn upsert_conversion(conn: &mut Conn, c: &ConversionRow) -> AppResult<()> {
    let text = if c.source == "user" {
        "INSERT INTO {food_conversion} (food_key, from_unit, to_unit, factor, source, updated_at) VALUES ($1, $2, $3, $4, $5, {NOW}) \
         ON CONFLICT (food_key, from_unit, to_unit) DO UPDATE SET factor = excluded.factor, source = excluded.source, updated_at = excluded.updated_at"
    } else {
        "INSERT INTO {food_conversion} (food_key, from_unit, to_unit, factor, source, updated_at) VALUES ($1, $2, $3, $4, $5, {NOW}) \
         ON CONFLICT (food_key, from_unit, to_unit) DO NOTHING"
    };
    let q = sql(conn.backend(), text);
    let row = c;
    on_conn!(conn, |cx| sqlx::query(q).bind(&row.food_key).bind(&row.from_unit).bind(&row.to_unit).bind(row.factor).bind(&row.source).execute(&mut *cx).await.map(|_| ())?);
    Ok(())
}

/// Which of these foods have an AI density a person accepted.
pub async fn density_confirmed(conn: &mut Conn, food_keys: &[String]) -> AppResult<HashSet<String>> {
    if food_keys.is_empty() {
        return Ok(HashSet::new());
    }
    let q = sql(conn.backend(), "SELECT food_key FROM {density_confirmed} WHERE food_key IN {TEXTS:1}");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(texts_json(food_keys)).fetch_all(&mut *c).await?.iter().map(|r| r.str("food_key")).collect()))
}

/// Mark a food's AI density accepted by `by` (kept when it was already).
pub async fn confirm_density(conn: &mut Conn, food_key: &str, by: &str) -> AppResult<()> {
    let q = sql(conn.backend(), "INSERT INTO {density_confirmed} (food_key, confirmed_by, confirmed_at) VALUES ($1, $2, {NOW}) ON CONFLICT (food_key) DO NOTHING");
    on_conn!(conn, |c| sqlx::query(q).bind(food_key).bind(by).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

// ----- the record of writes ----------------------------------------------------------------

/// Add a row to a line's history (`origin` local or remote).
pub async fn insert_history(conn: &mut Conn, item_id: Uuid, list_id: Uuid, by: &str, origin: &str, field: &str, old: Option<&str>, new: Option<&str>) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {item_history} (id, item_id, list_id, at, by, origin, field, old, new) VALUES ($1::uuid, $2::uuid, $3::uuid, {NOW}, $4, $5, $6, $7, $8)",
    );
    on_conn!(conn, |c| sqlx::query(q)
        .bind(Uuid::new_v4().to_string())
        .bind(item_id.to_string())
        .bind(list_id.to_string())
        .bind(by)
        .bind(origin)
        .bind(field)
        .bind(old)
        .bind(new)
        .execute(&mut *c)
        .await.map(|_| ())?);
    Ok(())
}

/// One row of a line's history: `(by, origin, field, old, new)`, oldest first.
pub async fn history_of_item(conn: &mut Conn, item_id: Uuid) -> AppResult<Vec<(String, String, String, Option<String>, Option<String>)>> {
    let q = sql(conn.backend(), "SELECT by, origin, field, old, new FROM {item_history} WHERE item_id = $1::uuid ORDER BY at, id");
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .bind(item_id.to_string())
        .fetch_all(&mut *c)
        .await?
        .iter()
        .map(|r| (r.str("by"), r.str("origin"), r.str("field"), r.opt_str("old"), r.opt_str("new")))
        .collect()))
}

/// The stored write of `(caller, key)`: its request hash and result (JSON text).
pub async fn write_get(conn: &mut Conn, caller: &str, key: &str) -> AppResult<Option<(String, String)>> {
    let q = sql(conn.backend(), "SELECT request_hash, result FROM {list_write} WHERE caller = $1 AND key = $2");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(caller).bind(key).fetch_optional(&mut *c).await?.as_ref().map(|r| (r.str("request_hash"), r.str("result")))))
}

/// Record a write. False when `(caller, key)` has a record already (a request with the same
/// key that committed first): nothing is changed then.
pub async fn write_insert(conn: &mut Conn, caller: &str, key: &str, request_hash: &str, result: &str) -> AppResult<bool> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {list_write} (key, caller, request_hash, result, at) VALUES ($1, $2, $3, $4, {NOW}) ON CONFLICT (caller, key) DO NOTHING",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(key).bind(caller).bind(request_hash).bind(result).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Delete the write records older than `days` days. The number deleted.
pub async fn prune_writes(pool: &Pool, days: i32) -> AppResult<u64> {
    let q = sql(pool.backend(), "DELETE FROM {list_write} WHERE at < {AGO:1}");
    Ok(on_pool!(pool, |p| sqlx::query(q).bind(days).execute(p).await?.rows_affected()))
}

/// Add a row to the outbox. Its id (the `change` a write answers).
pub async fn outbox_insert(conn: &mut Conn, list_id: Uuid, change: &serde_json::Value) -> AppResult<i64> {
    let q = sql(conn.backend(), "INSERT INTO {outbox} (list_id, at, change) VALUES ($1::uuid, {NOW}, $2) RETURNING id");
    let text = change.to_string();
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(q).bind(list_id.to_string()).bind(&text).fetch_one(&mut *c).await?))
}

/// The newest outbox id of a list, 0 when it has none. One statement on the outbox.
pub async fn outbox_latest(pool: &Pool, list_id: Uuid) -> AppResult<i64> {
    let q = sql(pool.backend(), "SELECT coalesce(max(id), 0) AS change FROM {outbox} WHERE list_id = $1::uuid");
    Ok(on_pool!(pool, |p| sqlx::query_scalar::<_, i64>(q).bind(list_id.to_string()).fetch_one(p).await?))
}

/// [`outbox_latest`] on a connection the caller holds, so a read or write that has one open
/// takes no second connection from the pool. Inside a transaction it sees the transaction's
/// own outbox rows.
pub async fn outbox_latest_on(conn: &mut Conn, list_id: Uuid) -> AppResult<i64> {
    let q = sql(conn.backend(), "SELECT coalesce(max(id), 0) AS change FROM {outbox} WHERE list_id = $1::uuid");
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(q).bind(list_id.to_string()).fetch_one(&mut *c).await?))
}

/// One outbox row: `(id, list_id, change)`.
pub async fn outbox_after(pool: &Pool, after: i64, limit: i64) -> AppResult<Vec<(i64, Uuid, serde_json::Value)>> {
    let q = sql(pool.backend(), "SELECT id, list_id, change FROM {outbox} WHERE id > $1 ORDER BY id LIMIT $2");
    Ok(on_pool!(pool, |p| sqlx::query(q)
        .bind(after)
        .bind(limit)
        .fetch_all(p)
        .await?
        .iter()
        .map(|r| (r.i64("id"), r.uuid("list_id"), serde_json::from_str(&r.str("change")).unwrap_or(serde_json::Value::Null)))
        .collect()))
}

/// Delete the outbox rows older than `days` days. The number deleted.
pub async fn prune_outbox(pool: &Pool, days: i32) -> AppResult<u64> {
    let q = sql(pool.backend(), "DELETE FROM {outbox} WHERE at < {AGO:1}");
    Ok(on_pool!(pool, |p| sqlx::query(q).bind(days).execute(p).await?.rows_affected()))
}

// ----- the recipe index (read only) --------------------------------------------------------

/// The recipes in the index with one of these ids (a recipe whose id is unique or the winner
/// of a shared id): id → (title, blob sha).
pub async fn recipe_revisions(conn: &mut Conn, ids: &[String]) -> AppResult<HashMap<String, (String, String)>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(match conn.kind() {
        ConnRef::Pg(c) => {
            // Bound as uuid[] so `recipes_id_idx` is used (a cast of the column would defeat it).
            // A string that is no uuid can name no recipe, as before.
            let uuids: Vec<Uuid> = ids.iter().filter_map(|s| Uuid::parse_str(s).ok()).collect();
            if uuids.is_empty() {
                return Ok(HashMap::new());
            }
            sqlx::query("SELECT id::text AS id, title, blob_sha FROM recipes WHERE id = ANY($1) AND id_state IN ('unique', 'winner')")
                .bind(&uuids)
                .fetch_all(&mut *c)
                .await?
                .iter()
                .map(|r| (r.str("id"), (r.str("title"), r.str("blob_sha"))))
                .collect()
        }
        ConnRef::Sqlite(c) => sqlx::query("SELECT id, title, blob_sha FROM recipes WHERE id IN (SELECT value FROM json_each($1)) AND id_state IN ('unique', 'winner')")
            .bind(texts_json(ids))
            .fetch_all(&mut *c)
            .await?
            .iter()
            .map(|r| (r.str("id"), (r.str("title"), r.str("blob_sha"))))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_filled_for_each_backend() {
        let t = "SELECT {TS:checked_at} AS c FROM {item} i JOIN {item_source} s ON true WHERE i.id = $1::uuid AND i.id IN {IDS:2} AND at < {AGO:3} AND x = {NOW} {FOR_UPDATE}";
        let pg = sql(Backend::Postgres, t).0;
        assert!(pg.contains("user_state.shopping_item i") && pg.contains("user_state.shopping_item_source s"), "{pg}");
        assert!(pg.contains("$1::uuid") && pg.contains("jsonb_array_elements_text($2::jsonb)") && pg.contains("make_interval(days => $3::int)"), "{pg}");
        assert!(pg.contains("to_char(checked_at AT TIME ZONE 'UTC'") && pg.ends_with("FOR UPDATE"), "{pg}");
        let lite = sql(Backend::Sqlite, t).0;
        assert!(lite.contains("user_state_shopping_item i") && lite.contains("user_state_shopping_item_source s"), "{lite}");
        assert!(!lite.contains("::") && lite.contains("json_each($2)") && lite.contains("'-' || $3 || ' days'") && !lite.contains("FOR UPDATE"), "{lite}");
        assert!(lite.starts_with("SELECT checked_at AS c"), "{lite}");
    }
}
