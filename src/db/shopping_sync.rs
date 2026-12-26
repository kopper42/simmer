//! The sync engine's statements (`src/shopping_sync/`, docs/SHOPPING_LISTS.md section 6): the
//! mapping of a list to a remote list (`shopping_list_destination`), the links of lines to
//! remote items (`shopping_sync_link`), the outbox cursor of the dispatcher and the reads of the
//! outbox it needs. Both backends, written once with the placeholders of
//! [`super::shopping::sql`] (`{list_destination}`, `{sync_link}`, `$n::uuid`, `{IDS:n}`,
//! `{TEXTS:n}`, `{TS:col}`).
//!
//! # Times
//!
//! Times this module writes (`last_push_at`, `retry_at`, `remote_checked_at`, ...) come from
//! the dispatcher's clock, not from the database, so tests can move time. They are bound as
//! RFC 3339 text (`$n::timestamptz`, [`ts`]) and read back as RFC 3339 text (`{TS:col}`); they
//! are only ever compared in Rust, never in SQL.
//!
//! # Columns of migration 0018
//!
//! `dirty_change` is the newest outbox id the dispatcher has seen for a mapped list,
//! `pushed_change` the newest whose state it pushed; `pull_now` asks for a pull at the next
//! step. `shopping_sync_link.owned` is false for a remote item Simmer adopted rather than made.
//! The link has no foreign key to its line any more: a line deleted for good (the cart cleared,
//! an extra line joined) leaves its link behind until the dispatcher has dealt with the remote
//! item.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use super::backend::{Backend, RowX};
use super::Conn;
use crate::error::AppResult;

/// The outbox consumer of the destination dispatcher.
pub const CONSUMER: &str = "destination";

/// The household setting (`shopping_setting`) that holds the identity of the destination the
/// links and mappings belong to (`type` and address): when the settings name another one, the
/// mappings and links are dropped.
pub const IDENTITY_KEY: &str = "sync_identity";

/// [`super::shopping::sql`], and `$n::timestamptz` (a time bound as RFC 3339 text, see
/// [`ts`]) for the backend.
fn sql(backend: Backend, text: &str) -> sqlx::AssertSqlSafe<String> {
    let s = super::shopping::sql(backend, text).0;
    sqlx::AssertSqlSafe(if backend == Backend::Postgres { s } else { s.replace("::timestamptz", "") })
}

/// A time as the text this module binds (`$n::timestamptz`): RFC 3339, UTC, microseconds.
fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Micros, true)
}

fn opt_time<R: RowX>(r: &R, col: &str) -> Option<DateTime<Utc>> {
    r.opt_str(col).and_then(|s| DateTime::parse_from_rfc3339(&s).ok()).map(|t| t.with_timezone(&Utc))
}

fn ids_json(ids: &[Uuid]) -> String {
    serde_json::to_string(&ids.iter().map(Uuid::to_string).collect::<Vec<_>>()).unwrap_or_else(|_| "[]".into())
}

// ----- the mapping of a list ---------------------------------------------------------------

/// One mapped list (`shopping_list_destination`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DestRow {
    pub list_id: Uuid,
    /// The list's id there (for the webhook: the list's own id).
    pub remote_list: String,
    pub remote_name: Option<String>,
    /// The destination's own cursor of its last pull (a sync-token, a ctag), opaque here.
    pub sync_cursor: Option<String>,
    pub last_pull_at: Option<DateTime<Utc>>,
    pub last_push_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub retry_at: Option<DateTime<Utc>>,
    pub failures: i64,
    pub dirty_change: i64,
    pub pushed_change: i64,
    pub pull_now: bool,
}

const DEST_COLS: &str = "list_id, remote_list, remote_name, sync_cursor, {TS:last_pull_at} AS last_pull_at, {TS:last_push_at} AS last_push_at, \
     last_error, {TS:retry_at} AS retry_at, failures, dirty_change, pushed_change, pull_now";

fn dest_row<R: RowX>(r: &R) -> DestRow {
    DestRow {
        list_id: r.uuid("list_id"),
        remote_list: r.str("remote_list"),
        remote_name: r.opt_str("remote_name"),
        sync_cursor: r.opt_str("sync_cursor"),
        last_pull_at: opt_time(r, "last_pull_at"),
        last_push_at: opt_time(r, "last_push_at"),
        last_error: r.opt_str("last_error"),
        retry_at: opt_time(r, "retry_at"),
        failures: r.opt_i32("failures").map(i64::from).unwrap_or(0),
        dirty_change: r.i64("dirty_change"),
        pushed_change: r.i64("pushed_change"),
        pull_now: r.bool("pull_now"),
    }
}

/// Every mapped list.
pub async fn dests(conn: &mut Conn) -> AppResult<Vec<DestRow>> {
    let text = format!("SELECT {DEST_COLS} FROM {{list_destination}} ORDER BY list_id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).fetch_all(&mut *c).await?.iter().map(dest_row).collect()))
}

/// The mapping of one list.
pub async fn dest_get(conn: &mut Conn, list_id: Uuid) -> AppResult<Option<DestRow>> {
    let text = format!("SELECT {DEST_COLS} FROM {{list_destination}} WHERE list_id = $1::uuid");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).fetch_optional(&mut *c).await?.as_ref().map(dest_row)))
}

/// The mappings of these lists.
pub async fn dests_of(conn: &mut Conn, ids: &[Uuid]) -> AppResult<HashMap<Uuid, DestRow>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let text = format!("SELECT {DEST_COLS} FROM {{list_destination}} WHERE list_id IN {{IDS:1}}");
    let q = sql(conn.backend(), &text);
    let rows: Vec<DestRow> = on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).fetch_all(&mut *c).await?.iter().map(dest_row).collect());
    Ok(rows.into_iter().map(|r| (r.list_id, r)).collect())
}

/// The list a remote list is mapped to.
pub async fn dest_by_remote(conn: &mut Conn, remote_list: &str) -> AppResult<Option<DestRow>> {
    let text = format!("SELECT {DEST_COLS} FROM {{list_destination}} WHERE remote_list = $1");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(remote_list).fetch_optional(&mut *c).await?.as_ref().map(dest_row)))
}

/// Map a list. `dirty_change` is the list's newest outbox id (0 when it has none) and
/// `pushed_change` one less, so the first push happens at the next step and every later outbox
/// row, the very first of the database (id 1) included, counts as a change not yet sent.
/// False when the list or the remote list is mapped already (nothing changed).
pub async fn dest_insert(conn: &mut Conn, list_id: Uuid, remote_list: &str, remote_name: Option<&str>, dirty_change: i64) -> AppResult<bool> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {list_destination} (list_id, remote_list, remote_name, failures, dirty_change, pushed_change, pull_now) \
         VALUES ($1::uuid, $2, $3, 0, $4, $4 - 1, true) ON CONFLICT DO NOTHING",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(remote_list).bind(remote_name).bind(dirty_change.max(0)).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Unmap a list. Its remote list, when it was mapped.
pub async fn dest_delete(conn: &mut Conn, list_id: Uuid) -> AppResult<Option<String>> {
    let q = sql(conn.backend(), "DELETE FROM {list_destination} WHERE list_id = $1::uuid RETURNING remote_list");
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, String>(q).bind(list_id.to_string()).fetch_optional(&mut *c).await?))
}

/// Unmap every list and drop every link (the destination changed).
pub async fn forget_all(conn: &mut Conn) -> AppResult<(u64, u64)> {
    let q = sql(conn.backend(), "DELETE FROM {list_destination}");
    let lists = on_conn!(conn, |c| sqlx::query(q).execute(&mut *c).await?.rows_affected());
    let q = sql(conn.backend(), "DELETE FROM {sync_link}");
    let links = on_conn!(conn, |c| sqlx::query(q).execute(&mut *c).await?.rows_affected());
    Ok((lists, links))
}

/// Note that the list has changes up to outbox id `change`.
pub async fn dest_mark_dirty(conn: &mut Conn, list_id: Uuid, change: i64) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {list_destination} SET dirty_change = CASE WHEN dirty_change < $2 THEN $2 ELSE dirty_change END WHERE list_id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(change).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Ask for a push and a pull at the next step, now (no waiting for a retry).
pub async fn dest_request(conn: &mut Conn, list_id: Uuid, change: i64) -> AppResult<bool> {
    let q = sql(
        conn.backend(),
        "UPDATE {list_destination} SET dirty_change = CASE WHEN dirty_change < $2 THEN $2 ELSE dirty_change END, pull_now = true, retry_at = NULL \
         WHERE list_id = $1::uuid",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(change).execute(&mut *c).await?.rows_affected()) == 1)
}

/// A push of the state up to `change` worked: the error and the delay are cleared.
/// `at`: when a batch was sent (none: there was nothing to send, `last_push_at` stays).
pub async fn dest_pushed(conn: &mut Conn, list_id: Uuid, change: i64, at: Option<DateTime<Utc>>) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "UPDATE {list_destination} SET pushed_change = CASE WHEN pushed_change < $2 THEN $2 ELSE pushed_change END, \
         last_push_at = coalesce($3::timestamptz, last_push_at), last_error = NULL, failures = 0, retry_at = NULL WHERE list_id = $1::uuid",
    );
    on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(change).bind(at.map(ts)).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// A batch was sent but not all of it is done (some items failed, or the list must be read
/// again first): only the time is stored; the changes still count as not sent.
pub async fn dest_pushed_partly(conn: &mut Conn, list_id: Uuid, at: DateTime<Utc>) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {list_destination} SET last_push_at = $2::timestamptz WHERE list_id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(ts(at)).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// A push or a pull failed: the error, how many times in a row, and when to try again. A
/// request for a sync counts as answered (the error is the answer).
pub async fn dest_failed(conn: &mut Conn, list_id: Uuid, error: &str, failures: i64, retry_at: DateTime<Utc>) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {list_destination} SET last_error = $2, failures = $3, retry_at = $4::timestamptz, pull_now = false WHERE list_id = $1::uuid");
    let failures = i32::try_from(failures).unwrap_or(i32::MAX);
    on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(error).bind(failures).bind(ts(retry_at)).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// A pull worked: the destination's new cursor and when; a request for a pull is done.
pub async fn dest_pulled(conn: &mut Conn, list_id: Uuid, cursor: Option<&str>, at: DateTime<Utc>) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {list_destination} SET sync_cursor = $2, last_pull_at = $3::timestamptz, pull_now = false WHERE list_id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).bind(cursor).bind(ts(at)).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// A request for a pull is done without one (a direction that pulls nothing).
pub async fn dest_pull_done(conn: &mut Conn, list_id: Uuid) -> AppResult<()> {
    let q = sql(conn.backend(), "UPDATE {list_destination} SET pull_now = false WHERE list_id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(q).bind(list_id.to_string()).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

// ----- links of lines to remote items ------------------------------------------------------

/// One line's remote item (`shopping_sync_link`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LinkRow {
    pub item_id: Uuid,
    pub remote_list: String,
    pub remote_id: String,
    pub remote_etag: Option<String>,
    /// What Simmer last sent, or the remote state it last took: the base of every comparison.
    pub pushed_title: String,
    pub pushed_checked: bool,
    pub pushed_note: Option<String>,
    /// The category (the aisle) last sent; `None` when none was, and for an adopted item.
    pub pushed_category: Option<String>,
    /// When the remote item was ticked (for `keep_ticked_for_a_day`).
    pub remote_checked_at: Option<DateTime<Utc>>,
    /// Simmer made the remote item (true) or adopted it (false). Simmer deletes only its own.
    pub owned: bool,
}

const LINK_COLS: &str = "item_id, remote_list, remote_id, remote_etag, pushed_title, pushed_checked, pushed_note, pushed_category, {TS:remote_checked_at} AS remote_checked_at, owned";

fn link_row<R: RowX>(r: &R) -> LinkRow {
    LinkRow {
        item_id: r.uuid("item_id"),
        remote_list: r.str("remote_list"),
        remote_id: r.str("remote_id"),
        remote_etag: r.opt_str("remote_etag"),
        pushed_title: r.str("pushed_title"),
        pushed_checked: r.bool("pushed_checked"),
        pushed_note: r.opt_str("pushed_note"),
        pushed_category: r.opt_str("pushed_category"),
        remote_checked_at: opt_time(r, "remote_checked_at"),
        owned: r.bool("owned"),
    }
}

/// The links of a remote list.
pub async fn links_of(conn: &mut Conn, remote_list: &str) -> AppResult<Vec<LinkRow>> {
    let text = format!("SELECT {LINK_COLS} FROM {{sync_link}} WHERE remote_list = $1 ORDER BY remote_id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(remote_list).fetch_all(&mut *c).await?.iter().map(link_row).collect()))
}

/// Every link (tests and the status).
pub async fn links_all(conn: &mut Conn) -> AppResult<Vec<LinkRow>> {
    let text = format!("SELECT {LINK_COLS} FROM {{sync_link}} ORDER BY remote_list, remote_id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).fetch_all(&mut *c).await?.iter().map(link_row).collect()))
}

/// Store a link (insert, or replace the line's link).
pub async fn link_save(conn: &mut Conn, l: &LinkRow, at: DateTime<Utc>) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {sync_link} (item_id, remote_list, remote_id, remote_etag, synced_at, pushed_title, pushed_checked, pushed_note, remote_checked_at, owned, pushed_category) \
         VALUES ($1::uuid, $2, $3, $4, $5::timestamptz, $6, $7, $8, $9::timestamptz, $10, $11) \
         ON CONFLICT (item_id) DO UPDATE SET remote_list = excluded.remote_list, remote_id = excluded.remote_id, remote_etag = excluded.remote_etag, \
         synced_at = excluded.synced_at, pushed_title = excluded.pushed_title, pushed_checked = excluded.pushed_checked, pushed_note = excluded.pushed_note, \
         remote_checked_at = excluded.remote_checked_at, owned = excluded.owned, pushed_category = excluded.pushed_category",
    );
    on_conn!(conn, |c| sqlx::query(q)
        .bind(l.item_id.to_string())
        .bind(&l.remote_list)
        .bind(&l.remote_id)
        .bind(&l.remote_etag)
        .bind(ts(at))
        .bind(&l.pushed_title)
        .bind(l.pushed_checked)
        .bind(&l.pushed_note)
        .bind(l.remote_checked_at.map(ts))
        .bind(l.owned)
        .bind(&l.pushed_category)
        .execute(&mut *c)
        .await
        .map(|_| ())?);
    Ok(())
}

/// Drop the link of a line.
pub async fn link_delete(conn: &mut Conn, item_id: Uuid) -> AppResult<bool> {
    let q = sql(conn.backend(), "DELETE FROM {sync_link} WHERE item_id = $1::uuid");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(item_id.to_string()).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Drop the link of a remote item.
pub async fn link_delete_remote(conn: &mut Conn, remote_list: &str, remote_id: &str) -> AppResult<bool> {
    let q = sql(conn.backend(), "DELETE FROM {sync_link} WHERE remote_list = $1 AND remote_id = $2");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(remote_list).bind(remote_id).execute(&mut *c).await?.rows_affected()) == 1)
}

/// Drop the links of a remote list (it was unmapped). The number dropped.
pub async fn links_delete_list(conn: &mut Conn, remote_list: &str) -> AppResult<u64> {
    let q = sql(conn.backend(), "DELETE FROM {sync_link} WHERE remote_list = $1");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(remote_list).execute(&mut *c).await?.rows_affected()))
}

/// Drop the links of remote lists no list is mapped to any more (a deleted list's mapping goes
/// with the list). The number dropped.
pub async fn links_delete_unmapped(conn: &mut Conn) -> AppResult<u64> {
    let q = sql(conn.backend(), "DELETE FROM {sync_link} WHERE remote_list NOT IN (SELECT remote_list FROM {list_destination})");
    Ok(on_conn!(conn, |c| sqlx::query(q).execute(&mut *c).await?.rows_affected()))
}

// ----- the outbox --------------------------------------------------------------------------

/// How far `consumer` got in the outbox (0 when it never read it).
pub async fn cursor_get(conn: &mut Conn, consumer: &str) -> AppResult<i64> {
    let q = sql(conn.backend(), "SELECT last_id FROM {outbox_cursor} WHERE consumer = $1");
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(q).bind(consumer).fetch_optional(&mut *c).await?).unwrap_or(0))
}

/// Move `consumer`'s cursor to `id`.
pub async fn cursor_set(conn: &mut Conn, consumer: &str, id: i64) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {outbox_cursor} (consumer, last_id, updated_at) VALUES ($1, $2, {NOW}) \
         ON CONFLICT (consumer) DO UPDATE SET last_id = excluded.last_id, updated_at = excluded.updated_at",
    );
    on_conn!(conn, |c| sqlx::query(q).bind(consumer).bind(id).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// The outbox rows after `after`, oldest first: `(id, list_id, change)`.
pub async fn outbox_after(conn: &mut Conn, after: i64, limit: i64) -> AppResult<Vec<(i64, Uuid, serde_json::Value)>> {
    let q = sql(conn.backend(), "SELECT id, list_id, change FROM {outbox} WHERE id > $1 ORDER BY id LIMIT $2");
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .bind(after)
        .bind(limit)
        .fetch_all(&mut *c)
        .await?
        .iter()
        .map(|r| (r.i64("id"), r.uuid("list_id"), serde_json::from_str(&r.str("change")).unwrap_or(serde_json::Value::Null)))
        .collect()))
}

/// The newest outbox id (0 when the outbox is empty).
pub async fn outbox_max(conn: &mut Conn) -> AppResult<i64> {
    let q = sql(conn.backend(), "SELECT coalesce(max(id), 0) AS m FROM {outbox}");
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(q).fetch_one(&mut *c).await?))
}

/// The newest outbox id of each of these lists (lists without a row are left out).
pub async fn outbox_latest_of(conn: &mut Conn, ids: &[Uuid]) -> AppResult<HashMap<Uuid, i64>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let q = sql(conn.backend(), "SELECT list_id, max(id) AS m FROM {outbox} WHERE list_id IN {IDS:1} GROUP BY list_id");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(ids_json(ids)).fetch_all(&mut *c).await?.iter().map(|r| (r.uuid("list_id"), r.i64("m"))).collect()))
}

// ----- the history of a line ---------------------------------------------------------------

/// One row of a list's history: `(item_id, by, origin, field, old, new)`, oldest first.
pub type HistoryRow = (Uuid, String, String, String, Option<String>, Option<String>);

/// The history rows of a list with this origin (`local` or `remote`), oldest first.
pub async fn history_of_list(conn: &mut Conn, list_id: Uuid, origin: &str) -> AppResult<Vec<HistoryRow>> {
    let q = sql(conn.backend(), "SELECT item_id, by, origin, field, old, new FROM {item_history} WHERE list_id = $1::uuid AND origin = $2 ORDER BY at, id");
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .bind(list_id.to_string())
        .bind(origin)
        .fetch_all(&mut *c)
        .await?
        .iter()
        .map(|r| (r.uuid("item_id"), r.str("by"), r.str("origin"), r.str("field"), r.opt_str("old"), r.opt_str("new")))
        .collect()))
}
