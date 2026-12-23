//! The shopping tables as whole tables, for `simmer export-user-state`, `import-user-state` and
//! the shopping part of a backup archive (docs/BACKUP.md, "The shopping part"). The merge rules
//! live in [`crate::user_state`]; this file has only the statements, for both backends. The
//! same machinery carries the meal plan's entries ([`super::meal_plan_export`]).
//!
//! # Which tables
//!
//! [`TABLES`] lists the tables that are carried, in the order an import writes them (parents
//! first), each with its JSON key in the `shopping` object, its columns and their kinds, and its
//! key. The tables that belong to one installation are not listed and are never read here:
//! `list_destination`, `sync_link` (the link to another list app and its secrets live there or
//! in the settings file), `list_write` (idempotency records), `outbox` and `outbox_cursor` (the
//! record of writes and how far `simmer serve` read it). The one statement on the outbox here,
//! [`outbox_imported`], adds the row that tells open pages and the sync that a list was
//! imported.
//!
//! # How a row looks in the document
//!
//! One JSON object per row, with the table's column names as keys:
//!
//! * ids (uuid columns) are strings, lower case with hyphens;
//! * times are RFC 3339 strings in UTC with microseconds, like `exported_at`;
//! * booleans are JSON booleans on both backends (SQLite stores 0 and 1);
//! * numbers are JSON numbers (integers for the integer columns);
//! * `staple.synonyms`, stored as JSON text, is a JSON array;
//! * days (date columns: `meal_plan_entry.day`, `list_recipe.plan_day`) are `YYYY-MM-DD`;
//! * an empty column is `null`.
//!
//! Rows are written in the order of their key (byte order), so two exports of the same state
//! are equal on either backend.
//!
//! # Statements
//!
//! Every statement is written once and filled in for the backend by [`sql`]: the placeholders
//! of [`super::shopping::sql`] (`{table}`, `$n::uuid`), `{list_plan_declined}`,
//! `{meal_plan_entry}` and `$n::date`. Column names are quoted
//! (`"by"`, `"key"`, `"old"` and `"new"` are words of SQL). Reading casts per backend so that
//! one row reader serves both: on Postgres a uuid is read as text, an integer as `bigint` and a
//! time through `to_char`; on SQLite a real column is read through `CAST(... AS REAL)` (a value
//! stored as an integer would not decode as a float otherwise).

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::backend::{sqlite_ts, Backend, RowX};
use super::Conn;
use crate::error::AppResult;

/// What a column holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A uuid, never empty.
    Id,
    /// A uuid or empty.
    OptId,
    Text,
    OptText,
    /// Text that holds JSON (written to the document as JSON).
    JsonText,
    Bool,
    Real,
    OptReal,
    Int,
    Time,
    OptTime,
    /// A calendar day, `YYYY-MM-DD` (a `date` on Postgres, text on SQLite).
    Day,
    OptDay,
}

impl Kind {
    pub fn optional(self) -> bool {
        matches!(self, Kind::OptId | Kind::OptText | Kind::OptReal | Kind::OptTime | Kind::OptDay)
    }
}

/// One carried table.
#[derive(Debug)]
pub struct Table {
    /// The object of the document that holds it: `shopping` or `meal_plan`.
    pub part: &'static str,
    /// Its key in that object.
    pub key: &'static str,
    /// The table's name without `shopping_` (a `{name}` placeholder of [`sql`]); the plan's
    /// table is `meal_plan_entry`.
    pub table: &'static str,
    pub cols: &'static [(&'static str, Kind)],
    /// The columns of its primary key.
    pub pk: &'static [&'static str],
    /// A condition the exported rows meet (empty: every row).
    pub only: &'static str,
}

impl Table {
    /// The position of a column.
    pub fn col(&self, name: &str) -> usize {
        self.cols.iter().position(|(c, _)| *c == name).unwrap_or_else(|| panic!("table {} has no column {name}", self.table))
    }
}

use Kind::*;

pub const STORES: Table = Table { part: "shopping", only: "", key: "stores", table: "store", cols: &[("id", Id), ("name", Text), ("position", Int)], pk: &["id"] };
pub const AISLES: Table = Table { part: "shopping", only: "", key: "aisles", table: "aisle", cols: &[("id", Id), ("store_id", Id), ("name", Text), ("position", Int)], pk: &["id"] };
pub const LISTS: Table = Table {
    part: "shopping",
    only: "",
    key: "lists",
    table: "list",
    cols: &[
        ("id", Id),
        ("name", Text),
        ("is_default", Bool),
        ("store_id", OptId),
        ("archived_at", OptTime),
        ("created_at", Time),
        ("updated_at", Time),
        ("created_by", Text),
        ("revision", Int),
    ],
    pk: &["id"],
};
pub const LIST_RECIPES: Table = Table {
    part: "shopping",
    only: "",
    key: "list_recipes",
    table: "list_recipe",
    cols: &[
        ("id", Id),
        ("list_id", Id),
        ("recipe_id", Text),
        ("recipe_title", Text),
        ("recipe_revision", Text),
        ("servings", OptReal),
        ("base_servings", OptReal),
        ("scale_factor", Real),
        ("parent_id", OptId),
        ("plan_entry_id", OptText),
        ("added_by", Text),
        ("added_at", Time),
        ("plan_day", OptDay),
        ("plan_factor", OptReal),
    ],
    pk: &["id"],
};
/// [`LIST_RECIPES`] as a document older than user-state version 5 has it: without
/// `plan_day` and `plan_factor` (the last two columns), so its rows leave them as stored.
pub const LIST_RECIPES_V4: Table = Table { cols: LIST_RECIPES.cols.split_at(LIST_RECIPES.cols.len() - 2).0, ..LIST_RECIPES };
/// The columns of [`LIST_RECIPES`] that user-state version 5 added.
pub const PLAN_COLUMNS: &[&str] = &["plan_day", "plan_factor"];
pub const ITEMS: Table = Table {
    part: "shopping",
    only: "",
    key: "items",
    table: "item",
    cols: &[
        ("id", Id),
        ("list_id", Id),
        ("food_key", Text),
        ("name", Text),
        ("display_text", Text),
        ("note", OptText),
        ("aisle_id", OptId),
        ("total_min", OptReal),
        ("total_max", OptReal),
        ("total_unit", OptText),
        ("estimate", Bool),
        ("to_taste", Bool),
        ("override_text", OptText),
        ("checked_at", OptTime),
        ("checked_by", OptText),
        ("bought_text", OptText),
        ("bought_min", OptReal),
        ("bought_max", OptReal),
        ("bought_unit", OptText),
        ("extra_of", OptId),
        ("removed_at", OptTime),
        ("removed_by", OptText),
        ("changed_remote", Bool),
        ("position", Real),
        ("added_by", Text),
        ("added_at", Time),
        ("updated_at", Time),
        ("revision", Int),
    ],
    pk: &["id"],
};
pub const ITEM_SOURCES: Table = Table {
    part: "shopping",
    only: "",
    key: "item_sources",
    table: "item_source",
    cols: &[
        ("id", Id),
        ("item_id", Id),
        ("kind", Text),
        ("list_recipe_id", OptId),
        ("base_min", OptReal),
        ("base_max", OptReal),
        ("unit", OptText),
        ("fixed", Bool),
        ("optional", Bool),
        ("note", OptText),
        ("raw_text", OptText),
        ("name", Text),
        ("position", Int),
    ],
    pk: &["id"],
};
pub const STAPLES: Table = Table {
    part: "shopping",
    only: "",
    key: "staples",
    table: "staple",
    cols: &[("food_key", Text), ("name", Text), ("synonyms", JsonText), ("running_low", Bool), ("state", Text), ("updated_at", Time)],
    pk: &["food_key"],
};
pub const FOOD_AISLES: Table =
    Table { part: "shopping", only: "", key: "food_aisles", table: "food_aisle", cols: &[("food_key", Text), ("aisle_name", Text), ("source", Text), ("updated_at", Time)], pk: &["food_key"] };
pub const FOOD_CONVERSIONS: Table = Table {
    part: "shopping",
    only: "",
    key: "food_conversions",
    table: "food_conversion",
    cols: &[("food_key", Text), ("from_unit", Text), ("to_unit", Text), ("factor", Real), ("source", Text), ("updated_at", Time)],
    pk: &["food_key", "from_unit", "to_unit"],
};
pub const DENSITIES_CONFIRMED: Table = Table {
    part: "shopping",
    only: "",
    key: "densities_confirmed",
    table: "density_confirmed",
    cols: &[("food_key", Text), ("confirmed_by", Text), ("confirmed_at", Time)],
    pk: &["food_key"],
};
pub const SETTINGS: Table = Table { part: "shopping", only: "", key: "settings", table: "setting", cols: &[("key", Text), ("value", Text)], pk: &["key"] };
pub const ITEM_HISTORY: Table = Table {
    part: "shopping",
    only: "",
    key: "item_history",
    table: "item_history",
    cols: &[("id", Id), ("item_id", Id), ("list_id", Id), ("at", Time), ("by", Text), ("origin", Text), ("field", Text), ("old", OptText), ("new", OptText)],
    pk: &["id"],
};

/// The plan entries a list declined (user-state version 5 on): `why` is `removed` or `emptied`.
pub const PLAN_DECLINED: Table = Table {
    part: "shopping",
    only: "",
    key: "plan_declined",
    table: "list_plan_declined",
    cols: &[("list_id", Id), ("plan_entry_id", Text), ("why", Text), ("at", Time)],
    pk: &["list_id", "plan_entry_id"],
};

/// Every carried table, parents first: the order an import writes them in.
pub const TABLES: &[&Table] =
    &[&STORES, &AISLES, &LISTS, &LIST_RECIPES, &ITEMS, &ITEM_SOURCES, &STAPLES, &FOOD_AISLES, &FOOD_CONVERSIONS, &DENSITIES_CONFIRMED, &SETTINGS, &ITEM_HISTORY, &PLAN_DECLINED];

/// The tables that are never carried (without `shopping_`).
pub const LEFT_OUT: &[&str] = &["list_destination", "sync_link", "list_write", "outbox", "outbox_cursor"];

// ----- values -----------------------------------------------------------------------------------

/// One column's value of a row being imported.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    /// Ids, texts and JSON text (empty: `None`).
    Text(Option<String>),
    Bool(bool),
    Real(Option<f64>),
    Int(i64),
    Time(Option<DateTime<Utc>>),
}

impl Val {
    pub fn text(&self) -> Option<&str> {
        match self {
            Val::Text(s) => s.as_deref(),
            _ => None,
        }
    }

    /// An id column's value (`None` when empty or not an id).
    pub fn id(&self) -> Option<Uuid> {
        self.text().and_then(|s| Uuid::parse_str(s).ok())
    }
}

/// `text` with the placeholders of the module documentation filled in for the backend.
pub(crate) fn sql(backend: Backend, text: &str) -> sqlx::AssertSqlSafe<String> {
    let pg = backend == Backend::Postgres;
    let mut s = text.to_string();
    for (name, table) in [("{list_plan_declined}", "shopping_list_plan_declined"), ("{meal_plan_entry}", "meal_plan_entry")] {
        s = s.replace(name, &if pg { format!("user_state.{table}") } else { format!("user_state_{table}") });
    }
    if !pg {
        s = s.replace("::date", "");
    }
    super::shopping::sql(backend, &s)
}

/// A time as the document writes it.
pub fn time_text(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Micros, false)
}

/// A row of the document as the values of `t`'s columns. A missing column that has a default
/// in the migration gets it (booleans false, times now, `revision` 1, `position` 0,
/// `scale_factor` 1); every other column that may not be empty must be there.
pub fn parse_row(t: &Table, i: usize, row: &Value) -> Result<Vec<Val>, String> {
    let obj = row.as_object().ok_or_else(|| format!("{}.{}[{i}] is not an object", t.part, t.key))?;
    let mut out = Vec::with_capacity(t.cols.len());
    for (col, kind) in t.cols {
        let at = || format!("{}.{}[{i}].{col}", t.part, t.key);
        let v = obj.get(*col).filter(|v| !v.is_null());
        let val = match (kind, v) {
            (Id | OptId, Some(Value::String(s))) => Val::Text(Some(Uuid::parse_str(s.trim()).map_err(|_| format!("{} must be an id", at()))?.to_string())),
            (Text | OptText, Some(Value::String(s))) => Val::Text(Some(s.clone())),
            (JsonText, Some(v)) => Val::Text(Some(v.to_string())),
            (Bool, Some(Value::Bool(b))) => Val::Bool(*b),
            (Bool, None) => Val::Bool(false),
            // the columns with a default in the migration
            (Int, None) if *col == "revision" => Val::Int(1),
            (Int, None) if *col == "position" => Val::Int(0),
            (Real, None) if *col == "position" => Val::Real(Some(0.0)),
            (Real, None) if *col == "scale_factor" => Val::Real(Some(1.0)),
            (Real | OptReal, Some(Value::Number(n))) => Val::Real(Some(n.as_f64().ok_or_else(|| format!("{} must be a number", at()))?)),
            (Int, Some(Value::Number(n))) => Val::Int(n.as_i64().filter(|x| i32::try_from(*x).is_ok() || *col == "revision").ok_or_else(|| format!("{} must be a whole number", at()))?),
            (Time | OptTime, Some(Value::String(s))) => {
                Val::Time(Some(DateTime::parse_from_rfc3339(s).map(|t| t.with_timezone(&Utc)).map_err(|_| format!("{} must be an RFC 3339 timestamp", at()))?))
            }
            (Day | OptDay, Some(Value::String(s))) => {
                Val::Text(Some(NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").map_err(|_| format!("{} must be a day (YYYY-MM-DD)", at()))?.format("%Y-%m-%d").to_string()))
            }
            (Time, None) => Val::Time(Some(Utc::now())),
            // the texts of a plan entry that are empty by default
            (Text, None) if t.table == "meal_plan_entry" && matches!(*col, "recipe_id" | "recipe_title" | "note") => Val::Text(Some(String::new())),
            (OptId | OptText | OptDay, None) => Val::Text(None),
            (OptReal, None) => Val::Real(None),
            (OptTime, None) => Val::Time(None),
            (JsonText, None) if *col == "synonyms" => Val::Text(Some("[]".into())),
            (_, None) => return Err(format!("{} is missing", at())),
            (k, Some(_)) => return Err(format!("{} must be {}", at(), kind_words(*k))),
        };
        out.push(val);
    }
    Ok(out)
}

fn kind_words(k: Kind) -> &'static str {
    match k {
        Id | OptId => "an id",
        Text | OptText => "a string",
        JsonText => "JSON",
        Bool => "true or false",
        Real | OptReal => "a number",
        Int => "a whole number",
        Time | OptTime => "an RFC 3339 timestamp",
        Day | OptDay => "a day (YYYY-MM-DD)",
    }
}

// ----- reading ----------------------------------------------------------------------------------

fn q(c: &str) -> String {
    format!("\"{c}\"")
}

/// The select list of `t` for the backend.
fn select_list(backend: Backend, t: &Table) -> String {
    let pg = backend == Backend::Postgres;
    t.cols
        .iter()
        .map(|(c, k)| {
            let col = q(c);
            match (k, pg) {
                (Id | OptId, true) => format!("{col}::text AS {col}"),
                (Int, true) => format!("{col}::bigint AS {col}"),
                (Time | OptTime, true) => format!("to_char({col} AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS {col}"),
                (Day | OptDay, true) => format!("to_char({col}, 'YYYY-MM-DD') AS {col}"),
                (Real | OptReal, false) => format!("CAST({col} AS REAL) AS {col}"),
                _ => col,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn row_json<R: RowX>(t: &Table, r: &R) -> Map<String, Value> {
    let mut m = Map::new();
    for (c, k) in t.cols {
        let v = match k {
            Id | OptId | Text | OptText | Day | OptDay => r.opt_str(c).map(Value::String).unwrap_or(Value::Null),
            JsonText => r.opt_str(c).map(|s| serde_json::from_str(&s).unwrap_or(Value::String(s))).unwrap_or(Value::Null),
            Bool => Value::Bool(r.bool(c)),
            Real | OptReal => r.opt_f64(c).map(Value::from).unwrap_or(Value::Null),
            Int => Value::from(r.i64(c)),
            Time | OptTime => r
                .opt_str(c)
                .map(|s| match DateTime::parse_from_rfc3339(&s) {
                    Ok(t) => Value::String(time_text(t.with_timezone(&Utc))),
                    Err(_) => Value::String(s),
                })
                .unwrap_or(Value::Null),
        };
        m.insert(c.to_string(), v);
    }
    m
}

/// Every row of `t`, as the document writes them, in the order of the key.
pub async fn read_table(conn: &mut Conn, t: &Table) -> AppResult<Vec<Value>> {
    // byte order on both backends (a Postgres collation would sort `skip_staples` and
    // `skipped_staples:` the other way round)
    let pg = conn.backend() == Backend::Postgres;
    let order: Vec<String> = t.pk.iter().map(|c| if pg && t.cols[t.col(c)].1 == Text { format!("{} COLLATE \"C\"", q(c)) } else { q(c) }).collect();
    let only = if t.only.is_empty() { String::new() } else { format!(" WHERE {}", t.only) };
    let text = format!("SELECT {} FROM {{{}}}{only} ORDER BY {}", select_list(conn.backend(), t), t.table, order.join(", "));
    let stmt = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(stmt).fetch_all(&mut *c).await?.iter().map(|r| Value::Object(row_json(t, r))).collect()))
}

/// The keys of every stored row of `t`, each as its key columns joined by the character 31
/// (ids as text; Postgres text cannot hold a NUL).
pub async fn keys(conn: &mut Conn, t: &Table) -> AppResult<std::collections::HashSet<String>> {
    let pg = conn.backend() == Backend::Postgres;
    let cols: Vec<String> = t.pk.iter().map(|c| if pg { format!("{}::text", q(c)) } else { q(c) }).collect();
    let text = format!("SELECT {} AS k FROM {{{}}}", cols.join(if pg { " || chr(31) || " } else { " || char(31) || " }), t.table);
    let stmt = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(stmt).fetch_all(&mut *c).await?.iter().map(|r| r.str("k")).collect()))
}

/// The key of a row being imported, as [`keys`] writes it.
pub fn key_of(t: &Table, row: &[Val]) -> String {
    t.pk.iter().map(|c| row[t.col(c)].text().unwrap_or_default().to_string()).collect::<Vec<_>>().join("\u{1f}")
}

/// `(id, revision)` of every stored list, item or plan entry (`t` is [`LISTS`], [`ITEMS`] or
/// the plan's entries).
pub async fn revisions(conn: &mut Conn, t: &Table) -> AppResult<std::collections::HashMap<Uuid, i64>> {
    let text = format!("SELECT id, revision FROM {{{}}}", t.table);
    let stmt = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query(stmt).fetch_all(&mut *c).await?.iter().map(|r| (r.uuid("id"), r.i64("revision"))).collect()))
}

/// Make the open transaction read one snapshot of the database (Postgres: repeatable read,
/// read only; a SQLite transaction holds the file already). The first statement of the
/// transaction.
pub async fn snapshot(conn: &mut Conn) -> AppResult<()> {
    if conn.backend() == Backend::Postgres {
        on_conn!(conn, |c| sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *c).await.map(|_| ())?);
    }
    Ok(())
}

/// The stored default list.
pub async fn default_list(conn: &mut Conn) -> AppResult<Option<Uuid>> {
    let stmt = sql(conn.backend(), "SELECT id FROM {list} WHERE is_default");
    Ok(on_conn!(conn, |c| sqlx::query(stmt).fetch_optional(&mut *c).await?.as_ref().map(|r| r.uuid("id"))))
}

/// A stored aisle: `(id, store_id, name, position)`.
pub type AisleKey = (Uuid, Uuid, String, i64);

/// Every stored aisle.
pub async fn aisles(conn: &mut Conn) -> AppResult<Vec<AisleKey>> {
    let stmt = sql(conn.backend(), "SELECT id, store_id, name, position FROM {aisle} ORDER BY store_id, position, name");
    Ok(on_conn!(conn, |c| sqlx::query(stmt)
        .fetch_all(&mut *c)
        .await?
        .iter()
        .map(|r| (r.uuid("id"), r.uuid("store_id"), r.str("name"), r.opt_i32("position").map(i64::from).unwrap_or(0)))
        .collect()))
}

/// The number of stored rows of `t`.
pub async fn count(conn: &mut Conn, t: &Table) -> AppResult<i64> {
    let text = format!("SELECT count(*) AS n FROM {{{}}}", t.table);
    let stmt = sql(conn.backend(), &text);
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(stmt).fetch_one(&mut *c).await?))
}

// ----- writing ----------------------------------------------------------------------------------

/// The upsert of a row of `t`: the row of the same key is replaced, column by column.
fn upsert_text(t: &Table) -> String {
    let cols: Vec<String> = t.cols.iter().map(|(c, _)| q(c)).collect();
    let vals: Vec<String> = t
        .cols
        .iter()
        .enumerate()
        .map(|(i, (_, k))| match k {
            Id | OptId => format!("${}::uuid", i + 1),
            Day | OptDay => format!("${}::date", i + 1),
            _ => format!("${}", i + 1),
        })
        .collect();
    let pk: Vec<String> = t.pk.iter().map(|c| q(c)).collect();
    let set: Vec<String> = t.cols.iter().filter(|(c, _)| !t.pk.contains(c)).map(|(c, _)| format!("{0} = excluded.{0}", q(c))).collect();
    format!("INSERT INTO {{{}}} ({}) VALUES ({}) ON CONFLICT ({}) DO UPDATE SET {}", t.table, cols.join(", "), vals.join(", "), pk.join(", "), set.join(", "))
}

/// Insert a row of `t`, or replace the stored row of the same key.
pub async fn upsert(conn: &mut Conn, t: &Table, row: &[Val]) -> AppResult<()> {
    let pg = conn.backend() == Backend::Postgres;
    let stmt = sql(conn.backend(), &upsert_text(t));
    on_conn!(conn, |c| {
        let mut query = sqlx::query(stmt);
        for v in row {
            query = match v {
                Val::Text(s) => query.bind(s.clone()),
                Val::Bool(b) => query.bind(*b),
                Val::Real(x) => query.bind(*x),
                Val::Int(n) => query.bind(*n),
                Val::Time(t) if pg => query.bind(*t),
                Val::Time(t) => query.bind(t.map(sqlite_ts)),
            };
        }
        query.execute(&mut *c).await.map(|_| ())?
    });
    Ok(())
}

/// Set an item's `extra_of` (the second pass of an import: the item it points at may come
/// later in the file).
pub async fn set_extra_of(conn: &mut Conn, id: Uuid, of: Option<Uuid>) -> AppResult<()> {
    let stmt = sql(conn.backend(), "UPDATE {item} SET extra_of = $2::uuid WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(stmt).bind(id.to_string()).bind(of.map(|u| u.to_string())).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Move an aisle within its store.
pub async fn set_aisle_position(conn: &mut Conn, id: Uuid, position: i64) -> AppResult<()> {
    let stmt = sql(conn.backend(), "UPDATE {aisle} SET position = $2 WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(stmt).bind(id.to_string()).bind(position as i32).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Raise a list's revision to at least `at_least` and by one (an imported list: open pages see
/// a revision they do not have).
pub async fn raise_list_revision(conn: &mut Conn, id: Uuid, at_least: i64) -> AppResult<()> {
    let stmt = sql(conn.backend(), "UPDATE {list} SET revision = (CASE WHEN revision > $2 THEN revision ELSE $2 END) + 1 WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(stmt).bind(id.to_string()).bind(at_least).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// The outbox row of an imported list: `{"kind": "imported", "list_id", "item_ids": [], "by":
/// "import"}`. Its id.
pub async fn outbox_imported(conn: &mut Conn, list_id: Uuid) -> AppResult<i64> {
    let change = serde_json::json!({"kind": "imported", "list_id": list_id.to_string(), "item_ids": [], "by": "import"}).to_string();
    let stmt = sql(conn.backend(), "INSERT INTO {outbox} (list_id, at, change) VALUES ($1::uuid, {NOW}, $2) RETURNING id");
    Ok(on_conn!(conn, |c| sqlx::query_scalar::<_, i64>(stmt).bind(list_id.to_string()).bind(&change).fetch_one(&mut *c).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_table_is_carried_or_left_out_once() {
        let mut names: Vec<&str> = TABLES.iter().map(|t| t.table).chain(LEFT_OUT.iter().copied()).collect();
        names.sort();
        let n = names.len();
        names.dedup();
        assert_eq!(n, names.len());
        assert_eq!(n, 18, "the seventeen shopping tables of migration 0017 and the declined entries of 0020");
        for t in TABLES {
            for c in t.pk {
                t.col(c);
            }
        }
    }

    #[test]
    fn statements_are_filled_for_each_backend() {
        let pg = sql(Backend::Postgres, &upsert_text(&ITEM_HISTORY)).0;
        assert!(pg.starts_with("INSERT INTO user_state.shopping_item_history (\"id\", \"item_id\""), "{pg}");
        assert!(pg.contains("$1::uuid") && pg.contains("ON CONFLICT (\"id\") DO UPDATE SET \"item_id\" = excluded.\"item_id\""), "{pg}");
        let lite = sql(Backend::Sqlite, &upsert_text(&FOOD_CONVERSIONS)).0;
        assert!(lite.contains("user_state_shopping_food_conversion") && lite.contains("ON CONFLICT (\"food_key\", \"from_unit\", \"to_unit\")") && !lite.contains("::"), "{lite}");
        assert!(select_list(Backend::Sqlite, &ITEMS).contains("CAST(\"position\" AS REAL)"));
        assert!(select_list(Backend::Postgres, &LISTS).contains("\"revision\"::bigint"));
        // days: a date on Postgres, text on SQLite
        assert!(select_list(Backend::Postgres, &LIST_RECIPES).contains("to_char(\"plan_day\", 'YYYY-MM-DD') AS \"plan_day\""));
        let pg = sql(Backend::Postgres, &upsert_text(&LIST_RECIPES)).0;
        assert!(pg.contains("$13::date"), "{pg}");
        let lite = sql(Backend::Sqlite, &upsert_text(&PLAN_DECLINED)).0;
        assert!(lite.starts_with("INSERT INTO user_state_shopping_list_plan_declined") && !lite.contains("::"), "{lite}");
        assert_eq!(LIST_RECIPES_V4.cols.len() + PLAN_COLUMNS.len(), LIST_RECIPES.cols.len());
    }

    #[test]
    fn rows_are_checked() {
        let ok = parse_row(&STAPLES, 0, &json!({"food_key": "salt", "name": "Salt", "synonyms": ["sea salt"], "running_low": true, "state": "staple"})).unwrap();
        assert_eq!(ok[2], Val::Text(Some("[\"sea salt\"]".into())));
        assert_eq!(ok[3], Val::Bool(true));
        let e = parse_row(&ITEMS, 3, &json!({"id": "nope"})).unwrap_err();
        assert_eq!(e, "shopping.items[3].id must be an id");
        let e = parse_row(&FOOD_CONVERSIONS, 0, &json!({"food_key": "garlic", "from_unit": "clove", "to_unit": "g", "source": "user"})).unwrap_err();
        assert_eq!(e, "shopping.food_conversions[0].factor is missing");
        let r = parse_row(&STORES, 0, &json!({"id": Uuid::new_v4().to_string(), "name": "S"})).unwrap();
        assert_eq!(r[2], Val::Int(0), "a default of the migration");
        let e = parse_row(&STORES, 0, &json!({"id": Uuid::new_v4().to_string(), "name": 4, "position": 1})).unwrap_err();
        assert_eq!(e, "shopping.stores[0].name must be a string");
        let id = Uuid::new_v4();
        let r = parse_row(&ITEM_HISTORY, 0, &json!({"id": id.to_string().to_uppercase(), "item_id": id.to_string(), "list_id": id.to_string(), "at": "2026-01-02T03:04:05Z", "by": "a", "origin": "local", "field": "x"})).unwrap();
        assert_eq!(r[0].id(), Some(id));
        assert_eq!(r[0].text(), Some(id.to_string().as_str()), "ids are stored lower case");
        let r = parse_row(&LIST_RECIPES, 0, &json!({"id": id.to_string(), "list_id": id.to_string(), "recipe_id": "r", "recipe_title": "R", "recipe_revision": "x", "added_by": "a", "plan_day": "2026-12-21"})).unwrap();
        assert_eq!((&r[LIST_RECIPES.col("plan_day")], &r[LIST_RECIPES.col("plan_factor")]), (&Val::Text(Some("2026-12-21".into())), &Val::Real(None)));
        let e = parse_row(&LIST_RECIPES, 2, &json!({"id": id.to_string(), "list_id": id.to_string(), "recipe_id": "r", "recipe_title": "R", "recipe_revision": "x", "added_by": "a", "plan_day": "21.12.2026"})).unwrap_err();
        assert_eq!(e, "shopping.list_recipes[2].plan_day must be a day (YYYY-MM-DD)");
    }
}
