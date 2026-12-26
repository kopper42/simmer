//! The meal plan as a whole table, for `simmer export-user-state`, `import-user-state` and the
//! plan part of a backup archive (docs/BACKUP.md, "The meal plan part"). The merge rules live in
//! [`crate::user_state`]; the row reader and writer are those of the shopping tables
//! ([`super::shopping_export`]), and this file has the table and the statements only the plan
//! needs.
//!
//! What is carried: the entries that are not removed ([`ENTRIES`]), every column but
//! `removed_at`. Since user-state version 6 `day` may be empty (the shelf) and `done_at` (the
//! tick) is carried; a document of version 5 has [`ENTRIES_V5`]. What is not: `meal_plan_state` (the change counter belongs to one
//! installation; an import raises it), and the entries a person removed (they are kept for
//! Undo for a day only).

use uuid::Uuid;

use super::shopping_export::{sql, Kind::*, Table};
use super::Conn;
use crate::error::AppResult;

/// `meal_plan_entry`: the `entries` of the document's `meal_plan` object (user-state version 6:
/// `day` may be null, and `done_at` is the last column).
pub const ENTRIES: Table = Table {
    part: "meal_plan",
    key: "entries",
    table: "meal_plan_entry",
    cols: &[
        ("id", Id),
        ("day", OptDay),
        ("position", Real),
        ("kind", Text),
        ("recipe_id", Text),
        ("recipe_title", Text),
        ("servings", OptReal),
        ("base_servings", OptReal),
        ("scale_factor", Real),
        ("leftover_of", OptId),
        ("meal", OptText),
        ("note", Text),
        ("added_by", Text),
        ("added_at", Time),
        ("updated_at", Time),
        ("revision", Int),
        ("done_at", OptTime),
    ],
    pk: &["id"],
    only: "removed_at IS NULL",
};

/// [`ENTRIES`] as a document of user-state version 5 has it: every entry has a day, and there
/// is no `done_at`. Its rows are read with this table and written as [`ENTRIES`] rows without a
/// tick ([`v5_row`]).
pub const ENTRIES_V5: Table = Table {
    cols: &[
        ("id", Id),
        ("day", Day),
        ("position", Real),
        ("kind", Text),
        ("recipe_id", Text),
        ("recipe_title", Text),
        ("servings", OptReal),
        ("base_servings", OptReal),
        ("scale_factor", Real),
        ("leftover_of", OptId),
        ("meal", OptText),
        ("note", Text),
        ("added_by", Text),
        ("added_at", Time),
        ("updated_at", Time),
        ("revision", Int),
    ],
    ..ENTRIES
};

/// The columns of [`ENTRIES`] that user-state version 6 added.
pub const SHELF_COLUMNS: &[&str] = &["done_at"];

/// A row read with [`ENTRIES_V5`] as a row of [`ENTRIES`]: the same columns, and no tick.
pub fn v5_row(mut r: Vec<super::shopping_export::Val>) -> Vec<super::shopping_export::Val> {
    r.push(super::shopping_export::Val::Time(None));
    r
}

/// The values `kind` may have.
pub const KINDS: &[&str] = &["recipe", "leftover", "note"];
/// The values `meal` may have (or none).
pub const MEALS: &[&str] = &["breakfast", "lunch", "dinner", "other"];

/// Clear the removed mark of an entry (an imported entry replaces a stored one that a person
/// had removed: the file's entry is there).
pub async fn clear_removed(conn: &mut Conn, id: Uuid) -> AppResult<()> {
    let stmt = sql(conn.backend(), "UPDATE {meal_plan_entry} SET removed_at = NULL WHERE id = $1::uuid AND removed_at IS NOT NULL");
    on_conn!(conn, |c| sqlx::query(stmt).bind(id.to_string()).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

/// Set an entry's `leftover_of` (the second pass of an import: the meal may come later in the
/// file).
pub async fn set_leftover_of(conn: &mut Conn, id: Uuid, of: Option<Uuid>) -> AppResult<()> {
    let stmt = sql(conn.backend(), "UPDATE {meal_plan_entry} SET leftover_of = $2::uuid WHERE id = $1::uuid");
    on_conn!(conn, |c| sqlx::query(stmt).bind(id.to_string()).bind(of.map(|u| u.to_string())).execute(&mut *c).await.map(|_| ())?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::backend::Backend;
    use super::super::shopping_export::parse_row;
    use super::*;
    use serde_json::json;

    #[test]
    fn statements_and_rows() {
        let pg = sql(Backend::Postgres, "UPDATE {meal_plan_entry} SET leftover_of = $2::uuid WHERE day = $1::date").0;
        assert_eq!(pg, "UPDATE user_state.meal_plan_entry SET leftover_of = $2::uuid WHERE day = $1::date");
        let lite = sql(Backend::Sqlite, "UPDATE {meal_plan_entry} SET leftover_of = $2::uuid WHERE day = $1::date").0;
        assert_eq!(lite, "UPDATE user_state_meal_plan_entry SET leftover_of = $2 WHERE day = $1");
        let id = Uuid::new_v4().to_string();
        // the defaults of the migration fill what a row leaves out
        let r = parse_row(&ENTRIES, 0, &json!({"id": id, "day": "2026-12-21", "kind": "note", "note": "Out", "added_by": "a"})).unwrap();
        assert_eq!(r[ENTRIES.col("recipe_id")].text(), Some(""));
        assert_eq!(r[ENTRIES.col("revision")], super::super::shopping_export::Val::Int(1));
        let e = parse_row(&ENTRIES, 4, &json!({"id": id, "day": "Monday", "kind": "note", "added_by": "a"})).unwrap_err();
        assert_eq!(e, "meal_plan.entries[4].day must be a day (YYYY-MM-DD)");
        let e = parse_row(&ENTRIES_V5, 0, &json!({"id": id, "kind": "note", "added_by": "a"})).unwrap_err();
        assert_eq!(e, "meal_plan.entries[0].day is missing");
        // version 6: no day is the shelf, and a row of version 5 gets no tick
        let r = parse_row(&ENTRIES, 0, &json!({"id": id, "day": null, "kind": "recipe", "recipe_id": "r", "added_by": "a"})).unwrap();
        assert_eq!(r[ENTRIES.col("day")].text(), None);
        let r = v5_row(parse_row(&ENTRIES_V5, 0, &json!({"id": id, "day": "2026-12-21", "kind": "note", "note": "Out", "added_by": "a"})).unwrap());
        assert_eq!((r.len(), &r[ENTRIES.col("done_at")]), (ENTRIES.cols.len(), &super::super::shopping_export::Val::Time(None)));
        assert_eq!(ENTRIES_V5.cols.len() + SHELF_COLUMNS.len(), ENTRIES.cols.len());
    }
}
