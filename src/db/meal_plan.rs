//! The meal plan (`user_state.meal_plan_*`, migration 0020; on SQLite `user_state_meal_plan_*`,
//! migration 0011): every statement on those tables. User state, not part of the rebuildable
//! index. The service is `service/meal_plan.rs`, the design `docs/MEAL_PLAN.md`.
//!
//! Statements are written once, for both backends, with the placeholders of
//! [`crate::db::shopping`] (`{NOW}`, `{FOR_UPDATE}`, `$n::uuid`) and these:
//!
//! * `{entry}`, `{state}`: the plan's tables; `{declined}`: `shopping_list_plan_declined`;
//! * `$n::date`: a day bound as text `YYYY-MM-DD` (Postgres casts it; SQLite stores the text);
//! * `{DAY:col}`: a date column read as text `YYYY-MM-DD` on both backends;
//! * `{TS:col}`: an optional time column read as RFC 3339 text;
//! * `{DAY_AGO}`: the time one day ago;
//! * `{DAY_IS}`: `IS NOT DISTINCT FROM` (Postgres) or `IS` (SQLite), for `day {DAY_IS}
//!   $n::date`, which matches a day and also the shelf (a day bound as NULL).
//!
//! A day is a [`NaiveDate`]: a calendar date without a time or a time zone. An entry without a
//! day is on the shelf (migration 0022; SQLite 0013): `Option<NaiveDate>`, `None` the shelf.
//! A *place* is a day or the shelf.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use uuid::Uuid;

use super::backend::{Backend, ConnRef, RowX};
use super::{Conn, Pool};
use crate::error::AppResult;

/// `text` with the placeholders of the module documentation filled in for the backend.
pub(crate) fn sql(backend: Backend, text: &str) -> sqlx::AssertSqlSafe<String> {
    let pg = backend == Backend::Postgres;
    let mut s = text.to_string();
    for (name, table) in [("{entry}", "meal_plan_entry"), ("{state}", "meal_plan_state"), ("{declined}", "shopping_list_plan_declined")] {
        s = s.replace(name, &if pg { format!("user_state.{table}") } else { format!("user_state_{table}") });
    }
    s = s.replace("{NOW}", if pg { "now()" } else { "strftime('%Y-%m-%dT%H:%M:%f000Z', 'now')" });
    s = s.replace("{DAY_AGO}", if pg { "(now() - interval '1 day')" } else { "strftime('%Y-%m-%dT%H:%M:%f000Z', 'now', '-1 days')" });
    s = s.replace("{FOR_UPDATE}", if pg { "FOR UPDATE" } else { "" });
    s = s.replace("{DAY_IS}", if pg { "IS NOT DISTINCT FROM" } else { "IS" });
    for (tag, pg_form) in [("{DAY:", "to_char({col}, 'YYYY-MM-DD')"), ("{TS:", "to_char({col} AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')")] {
        while let Some(start) = s.find(tag) {
            let end = start + s[start..].find('}').expect("a placeholder is closed");
            let col = s[start + tag.len()..end].to_string();
            let rep = if pg { pg_form.replace("{col}", &col) } else { col };
            s.replace_range(start..=end, &rep);
        }
    }
    if !pg {
        s = s.replace("::uuid", "").replace("::date", "");
    }
    sqlx::AssertSqlSafe(s)
}

/// A day as the text both backends take and give.
pub fn day_text(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// A place (a day, or `None` the shelf) as bound: the day's text or NULL.
pub fn place_text(d: Option<NaiveDate>) -> Option<String> {
    d.map(day_text)
}

/// The first day the plan takes from a caller (a request, a tool or an import).
pub const FIRST_DAY: NaiveDate = NaiveDate::from_ymd_opt(1900, 1, 1).expect("a date");
/// The last day the plan takes from a caller. Postgres stores years 1 to 9999 as `YYYY-MM-DD`
/// text only, and SQLite compares days as text, so a day past this would sort wrong there.
pub const LAST_DAY: NaiveDate = NaiveDate::from_ymd_opt(9999, 12, 31).expect("a date");

/// Is this a day the plan takes ([`FIRST_DAY`] to [`LAST_DAY`])?
pub fn day_in_range(d: NaiveDate) -> bool {
    (FIRST_DAY..=LAST_DAY).contains(&d)
}

/// A day as a caller sends it (`YYYY-MM-DD`, spaces around it ignored), only within
/// [`FIRST_DAY`] to [`LAST_DAY`]: `None` otherwise. chrono alone takes a signed year of any
/// width (`+262142-12-31`), and date arithmetic on such a day panics.
pub fn parse_caller_day(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok().filter(|d| day_in_range(*d))
}

fn parse_day(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").unwrap_or_default()
}

fn opt_time<R: RowX>(r: &R, col: &str) -> Option<DateTime<Utc>> {
    r.opt_str(col).and_then(|s| DateTime::parse_from_rfc3339(&s).ok()).map(|t| t.with_timezone(&Utc))
}

// ----- the change counter ------------------------------------------------------------------

/// Raise the plan's change counter by one; the new value. The first statement of every write:
/// on Postgres it takes the lock of the one row, so the plan's writes wait for one another
/// (SQLite's write transaction holds the file already).
pub async fn bump_change(conn: &mut Conn) -> AppResult<i64> {
    let q = sql(conn.backend(), "UPDATE {state} SET change = change + 1, updated_at = {NOW} WHERE id = 1 RETURNING change");
    if let Some(n) = on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(q).fetch_optional(&mut *c).await?) {
        return Ok(n);
    }
    // the migration made the row; this is only reached when it was deleted by hand
    let q = sql(conn.backend(), "INSERT INTO {state} (id, change, updated_at) VALUES (1, 1, {NOW})");
    on_conn!(conn, |c| sqlx::query(q).execute(&mut *c).await.map(|_| ())?);
    Ok(1)
}

/// The plan's change counter (0 before the first write).
pub async fn change(conn: &mut Conn) -> AppResult<i64> {
    let q = sql(conn.backend(), "SELECT coalesce(max(change), 0) AS change FROM {state}");
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(q).fetch_one(&mut *c).await?))
}

/// [`change`] on a pooled connection: one statement, for polling.
pub async fn change_on_pool(pool: &Pool) -> AppResult<i64> {
    let q = sql(pool.backend(), "SELECT coalesce(max(change), 0) AS change FROM {state}");
    Ok(on_pool!(pool, |p| sqlx::query_scalar::<_, i64>(q).fetch_one(p).await?))
}

/// Make the open transaction read one snapshot (Postgres: repeatable read, read only).
pub async fn snapshot(conn: &mut Conn) -> AppResult<()> {
    if conn.backend() == Backend::Postgres {
        on_conn!(conn, |c| sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *c).await.map(|_| ())?);
    }
    Ok(())
}

// ----- entries -----------------------------------------------------------------------------

/// One entry of the plan (`meal_plan_entry`).
#[derive(Debug, Clone, PartialEq)]
pub struct EntryRow {
    pub id: Uuid,
    /// The day; `None` on the shelf (only a recipe entry, never ticked).
    pub day: Option<NaiveDate>,
    pub position: f64,
    /// `recipe`, `leftover` or `note`.
    pub kind: String,
    /// A soft reference; empty for a note.
    pub recipe_id: String,
    pub recipe_title: String,
    pub servings: Option<f64>,
    pub base_servings: Option<f64>,
    pub scale_factor: f64,
    pub leftover_of: Option<Uuid>,
    pub note: String,
    pub added_by: String,
    /// Ignored by [`insert_entry`] (the database sets it).
    pub added_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub revision: i64,
    pub removed_at: Option<DateTime<Utc>>,
    /// The tick: when the recipe was marked cooked or the leftovers eaten. Only an entry with a
    /// day, of kind recipe or leftover. [`insert_entry`] stores none; [`update_entry`] keeps
    /// the stored time while it stays set.
    pub done_at: Option<DateTime<Utc>>,
}

const ENTRY_COLS: &str = "id, {DAY:day} AS day, position, kind, recipe_id, recipe_title, servings, base_servings, scale_factor, leftover_of, note, \
                          added_by, added_at, updated_at, revision, {TS:removed_at} AS removed_at, {TS:done_at} AS done_at";

fn entry_row<R: RowX>(r: &R) -> EntryRow {
    EntryRow {
        id: r.uuid("id"),
        day: r.opt_str("day").map(|d| parse_day(&d)),
        position: r.opt_f64("position").unwrap_or(0.0),
        kind: r.str("kind"),
        recipe_id: r.str("recipe_id"),
        recipe_title: r.str("recipe_title"),
        servings: r.opt_f64("servings"),
        base_servings: r.opt_f64("base_servings"),
        scale_factor: r.opt_f64("scale_factor").unwrap_or(1.0),
        leftover_of: r.opt_uuid("leftover_of"),
        note: r.str("note"),
        added_by: r.str("added_by"),
        added_at: r.time("added_at"),
        updated_at: r.time("updated_at"),
        revision: r.i64("revision"),
        removed_at: opt_time(r, "removed_at"),
        done_at: opt_time(r, "done_at"),
    }
}

/// The entries of the days `from` to `to` (both included) that are not removed, by day,
/// position, the time they were added and id.
pub async fn entries_between(conn: &mut Conn, from: NaiveDate, to: NaiveDate) -> AppResult<Vec<EntryRow>> {
    let text = format!(
        "SELECT {ENTRY_COLS} FROM {{entry}} WHERE removed_at IS NULL AND day >= $1::date AND day <= $2::date ORDER BY day, position, added_at, id"
    );
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(day_text(from)).bind(day_text(to)).fetch_all(&mut *c).await?.iter().map(entry_row).collect()))
}

/// The entries of one place (a day, or `None` the shelf) that are not removed, in their order.
pub async fn entries_of_day(conn: &mut Conn, day: Option<NaiveDate>) -> AppResult<Vec<EntryRow>> {
    let text = format!("SELECT {ENTRY_COLS} FROM {{entry}} WHERE removed_at IS NULL AND day {{DAY_IS}} $1::date ORDER BY position, added_at, id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(place_text(day)).fetch_all(&mut *c).await?.iter().map(entry_row).collect()))
}

/// The shelf: the entries without a day that are not removed, in their order.
pub async fn shelf(conn: &mut Conn) -> AppResult<Vec<EntryRow>> {
    entries_of_day(conn, None).await
}

/// The entries that are not removed on `from` and every later day, by day and order (a shift).
pub async fn entries_from(conn: &mut Conn, from: NaiveDate) -> AppResult<Vec<EntryRow>> {
    let text = format!("SELECT {ENTRY_COLS} FROM {{entry}} WHERE removed_at IS NULL AND day >= $1::date ORDER BY day, position, added_at, id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(day_text(from)).fetch_all(&mut *c).await?.iter().map(entry_row).collect()))
}

/// One entry, removed or not; `lock` holds its row to the end of the transaction (Postgres).
pub async fn entry_get(conn: &mut Conn, id: Uuid, lock: bool) -> AppResult<Option<EntryRow>> {
    let text = format!("SELECT {ENTRY_COLS} FROM {{entry}} WHERE id = $1::uuid {}", if lock { "{FOR_UPDATE}" } else { "" });
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).fetch_optional(&mut *c).await?.as_ref().map(entry_row)))
}

/// The leftovers of a meal that are not removed, earliest day first.
pub async fn leftovers_of(conn: &mut Conn, meal: Uuid) -> AppResult<Vec<EntryRow>> {
    let text = format!("SELECT {ENTRY_COLS} FROM {{entry}} WHERE leftover_of = $1::uuid AND removed_at IS NULL ORDER BY day, position, added_at, id");
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(meal.to_string()).fetch_all(&mut *c).await?.iter().map(entry_row).collect()))
}

/// The day of each of these entries that is not removed and has a day.
pub async fn days_of(conn: &mut Conn, ids: &[Uuid]) -> AppResult<HashMap<Uuid, NaiveDate>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let list: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    let json = serde_json::to_string(&list).unwrap_or_else(|_| "[]".into());
    let q = sql(
        conn.backend(),
        if conn.backend() == Backend::Postgres {
            "SELECT id, {DAY:day} AS day FROM {entry} WHERE removed_at IS NULL AND day IS NOT NULL AND id IN (SELECT (jsonb_array_elements_text($1::jsonb))::uuid)"
        } else {
            "SELECT id, day FROM {entry} WHERE removed_at IS NULL AND day IS NOT NULL AND id IN (SELECT value FROM json_each($1))"
        },
    );
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(&json).fetch_all(&mut *c).await?.iter().map(|r| (r.uuid("id"), parse_day(&r.str("day")))).collect()))
}

/// These entries, removed ones too, by id. An id that names no entry is left out.
pub async fn entries_by_ids(conn: &mut Conn, ids: &[Uuid]) -> AppResult<HashMap<Uuid, EntryRow>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let list: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    let json = serde_json::to_string(&list).unwrap_or_else(|_| "[]".into());
    let text = if conn.backend() == Backend::Postgres {
        format!("SELECT {ENTRY_COLS} FROM {{entry}} WHERE id IN (SELECT (jsonb_array_elements_text($1::jsonb))::uuid)")
    } else {
        format!("SELECT {ENTRY_COLS} FROM {{entry}} WHERE id IN (SELECT value FROM json_each($1))")
    };
    let q = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(&json).fetch_all(&mut *c).await?.iter().map(entry_row).map(|e| (e.id, e)).collect()))
}

/// The largest position of a place's entries that are not removed (0 for an empty one).
pub async fn last_position(conn: &mut Conn, day: Option<NaiveDate>) -> AppResult<f64> {
    let q = sql(conn.backend(), "SELECT max(position) AS p FROM {entry} WHERE removed_at IS NULL AND day {DAY_IS} $1::date");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(place_text(day)).fetch_one(&mut *c).await?.opt_f64("p")).unwrap_or(0.0))
}

pub async fn insert_entry(conn: &mut Conn, e: &EntryRow) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "INSERT INTO {entry} (id, day, position, kind, recipe_id, recipe_title, servings, base_servings, scale_factor, leftover_of, note, added_by, added_at, updated_at, revision) \
         VALUES ($1::uuid, $2::date, $3, $4, $5, $6, $7, $8, $9, $10::uuid, $11, $12, {NOW}, {NOW}, 1)",
    );
    on_conn!(conn, |c| sqlx::query(q)
        .bind(e.id.to_string())
        .bind(place_text(e.day))
        .bind(e.position)
        .bind(&e.kind)
        .bind(&e.recipe_id)
        .bind(&e.recipe_title)
        .bind(e.servings)
        .bind(e.base_servings)
        .bind(e.scale_factor)
        .bind(e.leftover_of.map(|u| u.to_string()))
        .bind(&e.note)
        .bind(&e.added_by)
        .execute(&mut *c)
        .await
        .map(|_| ())?);
    Ok(())
}

/// Store an entry's day (or the shelf), position, servings, factor, note and tick, and raise
/// its revision. The tick keeps its stored time while it stays set, and is now when it is set.
pub async fn update_entry(conn: &mut Conn, e: &EntryRow) -> AppResult<bool> {
    let q = sql(
        conn.backend(),
        "UPDATE {entry} SET day = $2::date, position = $3, servings = $4, scale_factor = $5, note = $6, \
         done_at = CASE WHEN $7 THEN coalesce(done_at, {NOW}) ELSE NULL END, revision = revision + 1, updated_at = {NOW} WHERE id = $1::uuid",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .bind(e.id.to_string())
        .bind(place_text(e.day))
        .bind(e.position)
        .bind(e.servings)
        .bind(e.scale_factor)
        .bind(&e.note)
        .bind(e.done_at.is_some())
        .execute(&mut *c)
        .await?
        .rows_affected())
        == 1)
}

/// Put an entry back on a day (or the shelf) at a position, as a shift's Undo does; raises its
/// revision.
pub async fn set_place(conn: &mut Conn, id: Uuid, day: Option<NaiveDate>, position: f64) -> AppResult<bool> {
    let q = sql(conn.backend(), "UPDATE {entry} SET day = $2::date, position = $3, revision = revision + 1, updated_at = {NOW} WHERE id = $1::uuid");
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(place_text(day)).bind(position).execute(&mut *c).await?.rows_affected()) == 1)
}

/// The number of a place's entries (a day, or `None` the shelf) that are not removed.
pub async fn count_of_day(conn: &mut Conn, day: Option<NaiveDate>) -> AppResult<i64> {
    let q = sql(conn.backend(), "SELECT count(*) AS n FROM {entry} WHERE removed_at IS NULL AND day {DAY_IS} $1::date");
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(q).bind(place_text(day)).fetch_one(&mut *c).await?))
}

/// Number a day's entries that are not removed 1, 2, 3, ... in their order (position, the
/// time they were added, id), leaving out `except` (the entry being moved), in one statement
/// and without raising their revisions (the order is kept, so nothing a person sees changes).
pub async fn renumber_day(conn: &mut Conn, day: Option<NaiveDate>, except: Uuid) -> AppResult<()> {
    let q = sql(
        conn.backend(),
        "UPDATE {entry} SET position = r.rn FROM (SELECT id, row_number() OVER (ORDER BY position, added_at, id) AS rn FROM {entry} \
         WHERE removed_at IS NULL AND day {DAY_IS} $1::date AND id <> $2::uuid) AS r WHERE {entry}.id = r.id AND {entry}.position <> r.rn",
    );
    on_conn!(conn, |c| sqlx::query(q).bind(place_text(day)).bind(except.to_string()).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Mark an entry removed (now), or clear the mark; raises its revision.
pub async fn set_removed(conn: &mut Conn, id: Uuid, removed: bool) -> AppResult<bool> {
    let q = sql(
        conn.backend(),
        "UPDATE {entry} SET removed_at = CASE WHEN $2 THEN {NOW} ELSE NULL END, revision = revision + 1, updated_at = {NOW} WHERE id = $1::uuid",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q).bind(id.to_string()).bind(removed).execute(&mut *c).await?.rows_affected()) == 1)
}

/// The recipes planned most recently, each once, as `(recipe_id, stored title, latest day)`,
/// newest day first; at most `limit`. Removed entries and notes do not count; leftovers do
/// not either (they are not a choice of what to cook), and nor do entries on the shelf.
pub async fn recent_recipes(conn: &mut Conn, limit: i64) -> AppResult<Vec<(String, String, NaiveDate)>> {
    let q = sql(
        conn.backend(),
        "SELECT recipe_id, max(recipe_title) AS title, {DAY:max(day)} AS day, max(added_at) AS at FROM {entry} \
         WHERE kind = 'recipe' AND removed_at IS NULL AND day IS NOT NULL AND recipe_id <> '' GROUP BY recipe_id ORDER BY 3 DESC, 4 DESC, recipe_id LIMIT $1",
    );
    Ok(on_conn!(conn, |c| sqlx::query(q)
        .bind(limit)
        .fetch_all(&mut *c)
        .await?
        .iter()
        .map(|r| (r.str("recipe_id"), r.str("title"), parse_day(&r.str("day"))))
        .collect()))
}

/// Delete the entries removed more than a day ago, with the rows of
/// `shopping_list_plan_declined` that name them; their leftovers lose `leftover_of` (ON DELETE
/// SET NULL). The number of entries deleted.
pub async fn purge_removed(conn: &mut Conn) -> AppResult<u64> {
    let q = sql(
        conn.backend(),
        "DELETE FROM {declined} WHERE plan_entry_id IN (SELECT CAST(id AS text) FROM {entry} WHERE removed_at IS NOT NULL AND removed_at < {DAY_AGO})",
    );
    on_conn!(conn, |c| sqlx::query(q).execute(&mut *c).await.map(|_| ())?);
    let q = sql(conn.backend(), "DELETE FROM {entry} WHERE removed_at IS NOT NULL AND removed_at < {DAY_AGO}");
    Ok(on_conn!(conn, |c| sqlx::query(q).execute(&mut *c).await?.rows_affected()))
}

// ----- the recipe index (read only) --------------------------------------------------------

/// What a card shows of a recipe that still exists.
#[derive(Debug, Clone)]
pub struct RecipeInfo {
    pub title: String,
    pub image: Option<crate::images::ImageRef>,
}

fn recipe_info_row<R: RowX>(r: &R) -> (String, RecipeInfo) {
    let image = r.opt_str("image_path").map(|p| {
        let mut i = crate::images::ImageRef::bare(&p);
        i.generated = r.opt_bool("image_generated").unwrap_or(false);
        let num = |k: &str| r.opt_i32(k).and_then(|v| u32::try_from(v).ok());
        crate::images::PictureInfo { width: num("width"), height: num("height"), thumb: r.opt_str("thumb"), thumb_sha: r.opt_str("thumb_sha") }.apply(&mut i);
        i
    });
    (r.str("id"), RecipeInfo { title: r.str("title"), image })
}

/// The recipes in the index with one of these ids (a unique id or the winner of a shared one):
/// id → title and main picture.
pub async fn recipe_info(conn: &mut Conn, ids: &[String]) -> AppResult<HashMap<String, RecipeInfo>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    const COLS: &str = "r.title, r.image_path, r.image_generated, f.width, f.height, \
        (SELECT t.path FROM image_files t WHERE t.hash = f.hash AND t.is_thumb ORDER BY t.path LIMIT 1) AS thumb, \
        (SELECT t.blob_sha FROM image_files t WHERE t.hash = f.hash AND t.is_thumb ORDER BY t.path LIMIT 1) AS thumb_sha";
    Ok(match conn.kind() {
        ConnRef::Pg(c) => {
            // bound as uuid[] so the index on recipes.id is used; a string that is no uuid
            // names no recipe
            let uuids: Vec<Uuid> = ids.iter().filter_map(|s| Uuid::parse_str(s).ok()).collect();
            if uuids.is_empty() {
                return Ok(HashMap::new());
            }
            let text = format!(
                "SELECT r.id::text AS id, {COLS} FROM recipes r LEFT JOIN image_files f ON f.path = r.image_path WHERE r.id = ANY($1) AND r.id_state IN ('unique', 'winner')"
            );
            sqlx::query(sqlx::AssertSqlSafe(text)).bind(&uuids).fetch_all(&mut *c).await?.iter().map(recipe_info_row).collect()
        }
        ConnRef::Sqlite(c) => {
            let json = serde_json::to_string(ids).unwrap_or_else(|_| "[]".into());
            let text = format!(
                "SELECT r.id AS id, {COLS} FROM recipes r LEFT JOIN image_files f ON f.path = r.image_path \
                 WHERE r.id IN (SELECT value FROM json_each($1)) AND r.id_state IN ('unique', 'winner')"
            );
            sqlx::query(sqlx::AssertSqlSafe(text)).bind(&json).fetch_all(&mut *c).await?.iter().map(recipe_info_row).collect()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_filled_for_each_backend() {
        let t = "SELECT {DAY:day} AS d, {TS:removed_at} AS r FROM {entry} WHERE id = $1::uuid AND day >= $2::date AND day {DAY_IS} $3::date AND removed_at < {DAY_AGO} {FOR_UPDATE}";
        let pg = sql(Backend::Postgres, t).0;
        assert!(pg.contains("to_char(day, 'YYYY-MM-DD') AS d") && pg.contains("user_state.meal_plan_entry") && pg.contains("$2::date"), "{pg}");
        assert!(pg.contains("interval '1 day'") && pg.ends_with("FOR UPDATE") && pg.contains("day IS NOT DISTINCT FROM $3::date"), "{pg}");
        let lite = sql(Backend::Sqlite, t).0;
        assert!(lite.starts_with("SELECT day AS d, removed_at AS r FROM user_state_meal_plan_entry"), "{lite}");
        assert!(!lite.contains("::") && lite.contains("'-1 days'") && !lite.contains("FOR UPDATE") && lite.contains("day IS $3"), "{lite}");
    }
}
