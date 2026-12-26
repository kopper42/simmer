//! The state that is NOT a projection of the recipes repository, as one JSON document: the
//! local accounts ([`crate::accounts`]), the shopping lists (docs/SHOPPING_LISTS.md) and the
//! meal plan (docs/MEAL_PLAN.md). It cannot be rebuilt from Git and must be backed up. `simmer
//! export-user-state` prints the document and `import-user-state <file>` takes it in
//! (docs/OPERATIONS.md, section 10); a backup archive carries the same document in three
//! parts, the accounts, the shopping lists and the meal plan (docs/BACKUP.md).
//!
//! Both live in their own Postgres schema, `user_state` (on SQLite: tables with the prefix
//! `user_state_`), so that dropping and recreating `public` (scripts/rebuild-index.sh, a
//! rollback, the restore drill's `--reset`) leaves them alone.
//!
//! The web UI's colour theme is a choice of the browser (`localStorage`); the table that once
//! held it was dropped (migration 0015), and the `user_preferences` of an older export file
//! are ignored.
//!
//! # The document
//!
//! ```text
//! {"format": "recipe-server-user-state", "version": 6, "exported_at": "...",
//!  "accounts": [{"name", "password_hash", "role", "created_at", "updated_at"}, ...],
//!  "shopping": {"stores": [...], "aisles": [...], "lists": [...], "list_recipes": [...],
//!               "items": [...], "item_sources": [...], "staples": [...], "food_aisles": [...],
//!               "food_conversions": [...], "densities_confirmed": [...], "settings": [...],
//!               "item_history": [...], "plan_declined": [...]},
//!  "meal_plan": {"entries": [...]}}
//! ```
//!
//! # Versions
//!
//! Version 5 added the meal plan: the `meal_plan` object, and in `shopping` the columns
//! `plan_day` and `plan_factor` of `list_recipes` and the table `plan_declined`. A document is
//! written as version 5 only when it holds one of these ([`EXPORT_VERSION`]); otherwise it is
//! written as version 4, without those keys ([`EXPORT_VERSION_WITHOUT_PLAN`]), so the release
//! before the meal plan reads it. A document older than version 5 is read as before: its
//! `meal_plan`, `plan_day`, `plan_factor` and `plan_declined` are not looked at, so the plan
//! and those columns stay as they are.
//!
//! Version 6 added the second version of the plan (docs/MEAL_PLAN.md section 14.9): entries
//! without a day (the shelf) and the tick (`done_at` of an entry). A document is written as
//! version 6 only when it holds one of these ([`has_shelf_data`]); otherwise as version 5
//! without the entries' `done_at`, or as version 4, as above. A recipe on a list built from the
//! shelf (a `plan_entry_id` and no `plan_day`) does not raise the version: version 5 says it
//! already (its `plan_factor` is set, so it is plan data), and a release that reads version 5
//! takes it in as it is. An entry of a version 5 document is read
//! with a day and without a tick ([`mx::ENTRIES_V5`]); one that replaces a stored entry
//! therefore takes its tick off (the file's row wins).
//!
//! Each array of `shopping` holds the rows of one table, with the table's column names as keys
//! (the tables and the form of a value: [`crate::db::shopping_export`]). Removed and ticked
//! lines are there with every column; the settings include the per-line marks
//! (`keep_apart:<item id>`, `skipped_staples:<list_recipe id>`). Left out, because they belong to
//! one installation: the link to a destination (another list app) and its secrets, the
//! idempotency records of list writes and the outbox.
//!
//! A backup archive writes each part with only its own object ([`export_with`]);
//! [`import_parts_with`] takes them in one transaction.
//!
//! `meal_plan.entries` holds the entries that are not removed, with every column but
//! `removed_at` (the table and the form of a value: [`crate::db::meal_plan_export`]); the
//! object is left out when there is no entry.
//!
//! # Import: all or nothing, merged by key
//!
//! The whole document is checked before anything is written; then accounts and shopping lists
//! are written in ONE transaction. A row of the file replaces the stored row of the same key
//! (an account by name, a list, line, source, aisle, store or history entry by id, a staple,
//! learned aisle or confirmed density by food, a conversion by food and units, a setting by
//! key). Stored rows that are not in the file are left alone. So a list that exists on both
//! sides gets the file's name and settings, the file's lines replace the stored lines of the
//! same id, and lines that only the database has stay on it.
//!
//! Rules beyond "the file's row wins" (each is counted in [`ShoppingReport`]):
//!
//! * **One default list.** When the database has a default list, it stays the default; a
//!   different default in the file is imported as an ordinary list (`default_list_kept`). With
//!   no stored default, the file's default becomes it.
//! * **Aisles.** An aisle of the file whose name (case aside) is the name of another stored
//!   aisle of the same store is not added: the file's lines in it go to the stored aisle
//!   (`aisles_merged`). The aisles of every store the file touched are numbered again 1, 2, 3,
//!   ... in their order (position, then the file's aisle before a stored one, then name), so no
//!   two aisles of a store share a place (`aisle_orders_renumbered`).
//! * **Missing parents.** A row whose parent is neither in the file nor in the database is
//!   skipped and counted (`skipped`): an aisle without its store, a recipe entry, line or history
//!   entry without its list, a sub-recipe without its parent entry, a source without its line or
//!   recipe entry, a `keep_apart:` or `skipped_staples:` setting without its line or entry. A
//!   reference that may be empty is emptied instead (`references_cleared`): a list's store, a
//!   line's aisle, a line's `extra_of`.
//! * **Revisions.** Every list the import touched (its row, or a line, source or recipe entry of
//!   it) gets a revision above both the stored and the file's one, and an outbox row of kind
//!   `imported`, so open pages read it again and the sync notices. A line that replaces a
//!   stored line gets a revision above both too.
//!
//! A recipe on a list is a soft reference (its id and title): a line whose recipe is not in the
//! collection keeps its stored title.
//!
//! The meal plan merges the same way ([`MealPlanReport`]): an entry of the file replaces the
//! stored entry of the same id (a removed one is there again), others stay, and ids are kept,
//! because a list's `plan_entry_id` names them. `leftover_of` is set in a second pass, after
//! every entry is written; one whose meal is in neither the file nor the database is emptied
//! (`references_cleared`, as the hourly clean-up leaves the leftovers of a meal deleted for
//! good). A replaced entry gets a revision above both the stored and the file's one, and the
//! import raises the plan's change counter, so open pages read again. The counter's row is
//! locked first, before the accounts and the lists.
//!
//! The plan's rows meet the rules of the web API before anything is written (security wave 3):
//! ordinary users may import at most [`crate::service::meal_plan::MAX_IMPORT_ENTRIES`] entries.
//! Restores by administrators and local operators keep the original authors. All imports allow at most
//! [`crate::service::meal_plan::MAX_DAY_ENTRIES`] on one day of the file and
//! [`crate::service::meal_plan::MAX_SHELF_ENTRIES`] on its shelf;
//! [`crate::service::meal_plan::check_entry`] on each row (days 1900-01-01 to 9999-12-31,
//! factor 0.05 to 20, servings above 0, notes of 1 to 500 characters; what a kind does not use
//! is emptied; the states of an entry: no day only for a recipe without a tick, a tick only
//! with a day). After the merge, in the transaction: leftovers of a meal that is not removed
//! must name a recipe entry on the same day or before, never a meal on the shelf, a meal of the
//! file must not be after its leftovers nor on the shelf with leftovers, and no day the file
//! puts an entry on (nor the shelf) may hold more than its limit. Any
//! row that fails refuses the whole plan (the message names the first such row and why): a
//! plan is never half imported. `added_by` is kept only when the import keeps names
//! ([`import_parts_by`] with `plan_by` `None`: the command line and an administrator's
//! restore); otherwise every imported entry is attributed to the importing user.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::db::meal_plan_export as mx;
use crate::db::shopping_export::{self as sx, Table, Val};
use crate::db::{self, Conn, Pool};
use crate::error::{AppError, AppResult};

/// `format` field of the export file.
pub const EXPORT_FORMAT: &str = "recipe-server-user-state";
/// `version` field of the export file, and the newest this build reads. Version 2 added
/// `accounts` (the local accounts, with password hashes, never passwords). Version 3 has no
/// `user_preferences` (the colour themes once saved on the server). Version 4 added `shopping`
/// (the shopping lists). Version 5 added the meal plan (`meal_plan`, and `plan_day`,
/// `plan_factor` and `plan_declined` in `shopping`). Version 6 added the shelf and the tick
/// (an entry without a day, `done_at`; a list recipe built from the shelf is version 5). Older files still
/// import: their `user_preferences` are ignored, without `shopping` the lists are left as they
/// are, and before version 5 the plan is.
pub const EXPORT_VERSION: u64 = 6;
/// The version of a document that holds the plan but no shelf entry and no tick: written as
/// before the shelf, so the release before reads it.
pub const EXPORT_VERSION_WITHOUT_SHELF: u64 = 5;
/// The version of a document that holds nothing of the meal plan: written as before it, so the
/// release before reads it.
pub const EXPORT_VERSION_WITHOUT_PLAN: u64 = 4;
/// The oldest export version this build imports.
pub const OLDEST_IMPORT_VERSION: u64 = 1;

/// Which parts a document holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Parts {
    pub accounts: bool,
    pub shopping: bool,
    /// The meal plan: left out of the document when it has no entry.
    pub meal_plan: bool,
}

/// The JSON document `export-user-state` prints: the accounts (ordered by name), the shopping
/// lists and the meal plan. The file holds password hashes: keep it as private as a password
/// file.
pub async fn export(pool: &Pool) -> AppResult<Value> {
    export_with(pool, Parts { accounts: true, shopping: true, meal_plan: true }).await
}

/// The document with the accounts, the shopping lists or both, and no meal plan.
pub async fn export_parts(pool: &Pool, accounts: bool, shopping: bool) -> AppResult<Value> {
    export_with(pool, Parts { accounts, shopping, meal_plan: false }).await
}

/// The document with these parts (a backup archive writes each as a part of its own). Its
/// `version` is 5 when it holds anything of the meal plan, else 4 (see the module
/// documentation; 6 with a shelf entry or a tick).
pub async fn export_with(pool: &Pool, parts: Parts) -> AppResult<Value> {
    let at = sx::time_text(chrono::Utc::now());
    let mut doc = json!({ "format": EXPORT_FORMAT, "version": EXPORT_VERSION, "exported_at": at });
    if parts.accounts {
        doc["accounts"] = crate::accounts::export_rows(pool).await?;
    }
    if parts.shopping {
        doc["shopping"] = export_shopping(pool).await?;
    }
    if parts.meal_plan {
        let plan = export_meal_plan(pool).await?;
        if !meal_plan_is_empty(&plan) {
            doc["meal_plan"] = plan;
        }
    }
    set_version(&mut doc);
    Ok(doc)
}

/// Does this document hold anything that only version 5 has: a `meal_plan`, or in `shopping` a
/// `plan_day` or `plan_factor` of a recipe entry or a declined entry?
pub fn has_plan_data(doc: &Value) -> bool {
    if doc.get("meal_plan").is_some_and(|p| !p.is_null()) {
        return true;
    }
    let shopping = &doc["shopping"];
    let declined = shopping[sx::PLAN_DECLINED.key].as_array().is_some_and(|a| !a.is_empty());
    let values = shopping[sx::LIST_RECIPES.key].as_array().is_some_and(|rows| rows.iter().any(|r| sx::PLAN_COLUMNS.iter().any(|c| r.get(*c).is_some_and(|v| !v.is_null()))));
    declined || values
}

/// Does this document hold anything that only version 6 has: an entry without a day (on the
/// shelf) or with a tick? A recipe on a list built from a shelf meal has no `plan_day`, which
/// version 5 can say as well.
pub fn has_shelf_data(doc: &Value) -> bool {
    doc["meal_plan"][mx::ENTRIES.key]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|r| r.get("day").is_some_and(Value::is_null) || r.get("done_at").is_some_and(|v| !v.is_null())))
}

/// Write the document's version: 6 with shelf data; 5 with plan data, with the entries'
/// `done_at` taken out (it is empty then); else 4, with the keys of version 5 taken out of
/// `shopping` (they are all empty then), so the document is what the release before wrote.
fn set_version(doc: &mut Value) {
    if has_shelf_data(doc) {
        doc["version"] = json!(EXPORT_VERSION);
        return;
    }
    for r in doc.get_mut("meal_plan").and_then(|p| p.get_mut(mx::ENTRIES.key)).and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(r) = r.as_object_mut() {
            for c in mx::SHELF_COLUMNS {
                r.remove(*c);
            }
        }
    }
    if has_plan_data(doc) {
        doc["version"] = json!(EXPORT_VERSION_WITHOUT_SHELF);
        return;
    }
    doc["version"] = json!(EXPORT_VERSION_WITHOUT_PLAN);
    if let Some(shopping) = doc.get_mut("shopping").and_then(Value::as_object_mut) {
        shopping.remove(sx::PLAN_DECLINED.key);
        for r in shopping.get_mut(sx::LIST_RECIPES.key).and_then(Value::as_array_mut).into_iter().flatten() {
            if let Some(r) = r.as_object_mut() {
                for c in sx::PLAN_COLUMNS {
                    r.remove(*c);
                }
            }
        }
    }
}

/// The `meal_plan` object: the entries that are not removed, in the order of their id.
pub async fn export_meal_plan(pool: &Pool) -> AppResult<Value> {
    let mut tx = db::begin(pool).await?;
    sx::snapshot(&mut tx).await?;
    let entries = sx::read_table(&mut tx, &mx::ENTRIES).await?;
    db::commit(tx).await?;
    Ok(json!({ mx::ENTRIES.key: entries }))
}

/// Does this `meal_plan` object hold no entry?
pub fn meal_plan_is_empty(plan: &Value) -> bool {
    plan[mx::ENTRIES.key].as_array().is_none_or(Vec::is_empty)
}

/// The `shopping` object: every carried table, rows in the order of their key. One read
/// transaction, so the tables agree with one another.
pub async fn export_shopping(pool: &Pool) -> AppResult<Value> {
    let mut tx = db::begin(pool).await?;
    sx::snapshot(&mut tx).await?;
    let mut out = Map::new();
    for t in sx::TABLES {
        out.insert(t.key.to_string(), Value::Array(sx::read_table(&mut tx, t).await?));
    }
    db::commit(tx).await?;
    Ok(Value::Object(out))
}

/// Does this `shopping` object hold no row at all?
pub fn shopping_is_empty(shopping: &Value) -> bool {
    shopping.as_object().is_none_or(|o| o.values().all(|v| v.as_array().is_none_or(Vec::is_empty)))
}

/// What `import-user-state` did.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ImportReport {
    /// Local accounts in the file (none in a version 1 file).
    pub accounts: usize,
    /// Accounts that did not exist before.
    pub accounts_inserted: usize,
    /// Accounts that existed and were replaced by the file's (hash, role and times).
    pub accounts_updated: usize,
    /// Saved colour themes in an older file (`user_preferences`). They are not taken in: the
    /// colour theme is kept by each browser.
    pub preferences_ignored: usize,
    /// What happened to the shopping lists; `null` when the file has none (older than version
    /// 4, or an accounts part).
    pub shopping: Option<ShoppingReport>,
    /// What happened to the meal plan; left out when the file has none (older than version 5,
    /// or another part).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub meal_plan: Option<MealPlanReport>,
}

/// What the import did to the meal plan.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct MealPlanReport {
    /// The entries: in the file, added, replaced (`skipped` is always 0: an entry has no
    /// parent).
    pub entries: TableReport,
    /// `leftover_of` emptied because the meal is in neither the file nor the database.
    pub references_cleared: usize,
    /// The plan's change counter after the import.
    pub change: i64,
}

/// What the import did to the shopping tables.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ShoppingReport {
    /// Per table (the keys of the `shopping` object): rows in the file, added, replaced and
    /// skipped (a parent in neither place). An aisle joined to a stored one is in none of the
    /// last three.
    pub tables: BTreeMap<String, TableReport>,
    /// Rows left out because their parent is neither in the file nor in the database.
    pub skipped: usize,
    /// References that could be emptied and were, because what they named is in neither place.
    pub references_cleared: usize,
    /// Aisles of the file that were joined to a stored aisle of the same name and store.
    pub aisles_merged: usize,
    /// Stores whose aisles were numbered again.
    pub aisle_orders_renumbered: usize,
    /// The stored default list, when the file had another default (which became an ordinary
    /// list).
    pub default_list_kept: Option<String>,
    /// Lists that got a new revision and an `imported` outbox row.
    pub lists_touched: usize,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct TableReport {
    pub in_file: usize,
    pub inserted: usize,
    pub replaced: usize,
    pub skipped: usize,
}

fn bad(m: String) -> AppError {
    AppError::BadRequest(format!("not a usable user-state export: {m}"))
}

/// The version of a document [`check_import`] accepted.
fn version_of(doc: &Value) -> u64 {
    doc["version"].as_u64().unwrap_or(EXPORT_VERSION)
}

/// Check the envelope; returns how many `user_preferences` rows an older file has.
fn check_import(doc: &Value) -> AppResult<usize> {
    let obj = doc.as_object().ok_or_else(|| bad("expected a JSON object".into()))?;
    if obj.get("format").and_then(Value::as_str) != Some(EXPORT_FORMAT) {
        return Err(bad(format!("\"format\" must be \"{EXPORT_FORMAT}\"")));
    }
    match obj.get("version").and_then(Value::as_u64) {
        Some(v) if (OLDEST_IMPORT_VERSION..=EXPORT_VERSION).contains(&v) => {}
        _ => return Err(bad(format!("\"version\" must be {OLDEST_IMPORT_VERSION} to {EXPORT_VERSION} (this binary reads no other version)"))),
    }
    match obj.get("user_preferences") {
        None | Some(Value::Null) => Ok(0),
        Some(Value::Array(rows)) => Ok(rows.len()),
        Some(_) => Err(bad("\"user_preferences\" must be an array".into())),
    }
}

/// Take in the accounts, the shopping lists and the meal plan of an export (all or nothing, in
/// one transaction): see the module documentation for the rules. The whole file is checked
/// before anything is written.
pub async fn import(pool: &Pool, doc: &Value) -> AppResult<ImportReport> {
    import_parts_with(pool, Some(doc), Some(doc), Some(doc)).await
}

/// [`import`] with the accounts taken from one document and the shopping lists from another;
/// either may be absent. No meal plan. One transaction.
pub async fn import_parts(pool: &Pool, accounts_doc: Option<&Value>, shopping_doc: Option<&Value>) -> AppResult<ImportReport> {
    import_parts_with(pool, accounts_doc, shopping_doc, None).await
}

/// [`import`] with the accounts, the shopping lists and the meal plan each taken from its own
/// document (the parts of a backup archive); any may be absent. One transaction. The plan's
/// `added_by` names are kept.
pub async fn import_parts_with(pool: &Pool, accounts_doc: Option<&Value>, shopping_doc: Option<&Value>, plan_doc: Option<&Value>) -> AppResult<ImportReport> {
    import_parts_by(pool, accounts_doc, shopping_doc, plan_doc, None).await
}

/// [`import_parts_with`], with `plan_by`: `Some(name)` attributes every imported plan entry to
/// `name` (an import by someone who is not an administrator, who must not be able to put
/// entries under another person's name); `None` keeps the names of the file (a restore).
pub async fn import_parts_by(pool: &Pool, accounts_doc: Option<&Value>, shopping_doc: Option<&Value>, plan_doc: Option<&Value>, plan_by: Option<&str>) -> AppResult<ImportReport> {
    let mut preferences_ignored = None;
    let mut accounts = vec![];
    if let Some(doc) = accounts_doc {
        preferences_ignored = Some(check_import(doc)?);
        accounts = check_import_accounts(doc)?;
    }
    let mut shopping = None;
    if let Some(doc) = shopping_doc {
        let p = check_import(doc)?;
        preferences_ignored.get_or_insert(p);
        shopping = check_import_shopping(doc)?;
    }
    let mut plan = None;
    if let Some(doc) = plan_doc {
        let p = check_import(doc)?;
        preferences_ignored.get_or_insert(p);
        plan = check_import_meal_plan(doc, plan_by.is_none())?;
    }
    let preferences_ignored = preferences_ignored.unwrap_or(0);
    let (mut accounts_inserted, mut accounts_updated) = (0, 0);
    let mut shopping_report = None;
    let mut plan_report = None;
    if accounts.is_empty() && shopping.is_none() && plan.is_none() {
        return Ok(ImportReport { accounts: 0, accounts_inserted, accounts_updated, preferences_ignored, shopping: None, meal_plan: None });
    }
    let mut tx = db::begin(pool).await?;
    // the plan first: its counter's row is the lock every write of the plan takes first
    if let Some(rows) = &plan {
        plan_report = Some(merge_meal_plan(&mut tx, rows, plan_by).await?);
    }
    if !accounts.is_empty() {
        db::accounts::lock(&mut tx).await?;
        for r in &accounts {
            let k = crate::accounts::key(&r.name);
            if db::accounts::upsert(&mut tx, &k, r).await? {
                accounts_inserted += 1;
            } else {
                accounts_updated += 1;
            }
            // the password or role may have changed: the sessions of the name end
            db::accounts::bump_epoch(&mut tx, &k).await?;
        }
    }
    if let Some(rows) = &shopping {
        shopping_report = Some(merge_shopping(&mut tx, rows).await?);
    }
    db::commit(tx).await?;
    Ok(ImportReport { accounts: accounts.len(), accounts_inserted, accounts_updated, preferences_ignored, shopping: shopping_report, meal_plan: plan_report })
}

/// The `accounts` of an export: absent in a version 1 file, an array otherwise.
fn check_import_accounts(doc: &Value) -> AppResult<Vec<db::accounts::AccountRow>> {
    match doc.get("accounts") {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(rows)) => crate::accounts::check_import(rows).map_err(bad),
        Some(_) => Err(bad("\"accounts\" must be an array".into())),
    }
}

// ----- shopping lists ---------------------------------------------------------------------------

/// The shopping rows of a file.
#[derive(Debug)]
struct ShoppingRows {
    /// Per table, in the order of [`sx::TABLES`].
    rows: Vec<Vec<Vec<Val>>>,
    /// The columns its recipe entries have: [`sx::LIST_RECIPES`], or before version 5
    /// [`sx::LIST_RECIPES_V4`] (their `plan_day` and `plan_factor` stay as stored).
    list_recipes: &'static Table,
}

/// The rows of one table of a part, checked: each a row of `t`, no key twice.
fn check_rows(t: &Table, v: Option<&Value>) -> AppResult<Vec<Vec<Val>>> {
    let rows = match v {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(rows)) => rows.iter().enumerate().map(|(i, r)| sx::parse_row(t, i, r)).collect::<Result<Vec<_>, _>>().map_err(bad)?,
        Some(_) => return Err(bad(format!("\"{}.{}\" must be an array", t.part, t.key))),
    };
    let mut seen = HashSet::new();
    for (i, r) in rows.iter().enumerate() {
        if !seen.insert(sx::key_of(t, r)) {
            return Err(bad(format!("{}.{}[{i}]: the same key occurs more than once", t.part, t.key)));
        }
    }
    Ok(rows)
}

/// A text column of every row has one of these values (`None` allowed when `empty`).
fn check_values(t: &Table, rows: &[Vec<Val>], col: &str, values: &[&str], empty: bool) -> AppResult<()> {
    let c = t.col(col);
    for (i, r) in rows.iter().enumerate() {
        match r[c].text() {
            None if empty => {}
            Some(v) if values.contains(&v) => {}
            _ => return Err(bad(format!("{}.{}[{i}].{col} must be one of {}", t.part, t.key, values.join(", ")))),
        }
    }
    Ok(())
}

/// The `shopping` of an export, checked: `None` without one.
fn check_import_shopping(doc: &Value) -> AppResult<Option<ShoppingRows>> {
    let obj = match doc.get("shopping") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(o)) => o,
        Some(_) => return Err(bad("\"shopping\" must be an object".into())),
    };
    let plan = version_of(doc) >= 5;
    let list_recipes: &'static Table = if plan { &sx::LIST_RECIPES } else { &sx::LIST_RECIPES_V4 };
    let mut out = Vec::with_capacity(sx::TABLES.len());
    for t in sx::TABLES {
        let rows = match t.key {
            // before version 5 there are no declined entries
            k if k == sx::PLAN_DECLINED.key && !plan => vec![],
            k if k == sx::LIST_RECIPES.key => check_rows(list_recipes, obj.get(k))?,
            k => check_rows(t, obj.get(k))?,
        };
        out.push(rows);
    }
    let lists = &out[index_of(&sx::LISTS)];
    let flag = sx::LISTS.col("is_default");
    if lists.iter().filter(|r| r[flag] == Val::Bool(true)).count() > 1 {
        return Err(bad("more than one list in \"shopping.lists\" is the default".into()));
    }
    check_values(&sx::PLAN_DECLINED, &out[index_of(&sx::PLAN_DECLINED)], "why", &["removed", "emptied"], false)?;
    Ok(Some(ShoppingRows { rows: out, list_recipes }))
}

/// The `meal_plan` of an export, checked: `None` without one, and in a document older than
/// version 5 (which has none).
fn check_import_meal_plan(doc: &Value, restore: bool) -> AppResult<Option<Vec<Vec<Val>>>> {
    if version_of(doc) < 5 {
        return Ok(None);
    }
    let obj = match doc.get("meal_plan") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(o)) => o,
        Some(_) => return Err(bad("\"meal_plan\" must be an object".into())),
    };
    let t = &mx::ENTRIES;
    let max = crate::service::meal_plan::MAX_IMPORT_ENTRIES;
    if !restore && let Some(Value::Array(a)) = obj.get(t.key) && a.len() > max {
        return Err(bad(format!("meal_plan.entries holds {} entries; one import takes at most {max}. Ask an administrator to restore this backup", a.len())));
    }
    // before version 6 every entry has a day and none has a tick
    let mut rows = if version_of(doc) < 6 {
        check_rows(&mx::ENTRIES_V5, obj.get(t.key))?.into_iter().map(mx::v5_row).collect()
    } else {
        check_rows(t, obj.get(t.key))?
    };
    check_values(t, &rows, "kind", mx::KINDS, false)?;
    check_values(t, &rows, "meal", mx::MEALS, true)?;
    let (factor, rev) = (t.col("scale_factor"), t.col("revision"));
    let mut per_day: HashMap<Option<chrono::NaiveDate>, (usize, i64)> = HashMap::new();
    for (i, r) in rows.iter_mut().enumerate() {
        if !matches!(r[factor], Val::Real(Some(x)) if x > 0.0) {
            return Err(bad(format!("meal_plan.entries[{i}].scale_factor must be above 0")));
        }
        if !matches!(r[rev], Val::Int(n) if n >= 1) {
            return Err(bad(format!("meal_plan.entries[{i}].revision must be 1 or more")));
        }
        // the rules of the web API, the same function
        let mut e = plan_entry(r);
        crate::service::meal_plan::check_entry(&mut e).map_err(|m| bad(format!("meal_plan.entries[{i}]: {m}")))?;
        put_plan_entry(r, &e);
        let d = per_day.entry(e.day).or_insert((i, 0));
        d.1 += 1;
    }
    let limit = |d: &Option<chrono::NaiveDate>| if d.is_some() { crate::service::meal_plan::MAX_DAY_ENTRIES } else { crate::service::meal_plan::MAX_SHELF_ENTRIES };
    if let Some((day, (i, n))) = per_day.iter().filter(|(d, (_, n))| *n > limit(d)).min_by_key(|(_, (i, _))| *i) {
        let lim = limit(day);
        return Err(bad(match day {
            Some(d) => format!("meal_plan.entries[{i}]: the file puts {n} entries on {}; a day of the plan holds at most {lim}", db::meal_plan::day_text(*d)),
            None => format!("meal_plan.entries[{i}]: the file puts {n} entries on the shelf; the shelf holds at most {lim}"),
        }));
    }
    Ok(Some(rows))
}

/// A row of [`mx::ENTRIES`] as an entry of the plan (what [`crate::service::meal_plan::check_entry`]
/// reads). A day the parser took but that is no date of the plan's range reads as `0000-01-01`,
/// which the check refuses.
fn plan_entry(r: &[Val]) -> db::meal_plan::EntryRow {
    let t = &mx::ENTRIES;
    let text = |c: &str| r[t.col(c)].text().unwrap_or("").to_string();
    let real = |c: &str| match r[t.col(c)] {
        Val::Real(x) => x,
        _ => None,
    };
    let day = r[t.col("day")].text().map(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap_or(chrono::NaiveDate::MIN));
    let done_at = match r[t.col("done_at")] {
        Val::Time(x) => x,
        _ => None,
    };
    let now = chrono::Utc::now();
    db::meal_plan::EntryRow {
        id: r[t.col("id")].id().unwrap_or_default(),
        day,
        position: real("position").unwrap_or(0.0),
        kind: text("kind"),
        recipe_id: text("recipe_id"),
        recipe_title: text("recipe_title"),
        servings: real("servings"),
        base_servings: real("base_servings"),
        scale_factor: real("scale_factor").unwrap_or(1.0),
        leftover_of: r[t.col("leftover_of")].id(),
        note: text("note"),
        added_by: text("added_by"),
        added_at: now,
        updated_at: now,
        revision: 1,
        removed_at: None,
        done_at,
    }
}

/// Write back what [`crate::service::meal_plan::check_entry`] may have changed.
fn put_plan_entry(r: &mut [Val], e: &db::meal_plan::EntryRow) {
    let t = &mx::ENTRIES;
    r[t.col("recipe_id")] = Val::Text(Some(e.recipe_id.clone()));
    r[t.col("recipe_title")] = Val::Text(Some(e.recipe_title.clone()));
    r[t.col("servings")] = Val::Real(e.servings);
    r[t.col("base_servings")] = Val::Real(e.base_servings);
    r[t.col("scale_factor")] = Val::Real(Some(e.scale_factor));
    r[t.col("note")] = Val::Text(Some(e.note.clone()));
    set_id(t, r, "leftover_of", e.leftover_of);
}

/// The meal plan part of a document checked as an import checks it before writing anything
/// (the envelope, the row count, each row's values and the days of the file), without the
/// database: the preview of a backup import. The rules against the stored plan run when it is
/// applied.
pub fn check_meal_plan_file(doc: &Value, restore: bool) -> AppResult<()> {
    check_import(doc)?;
    check_import_meal_plan(doc, restore)?;
    Ok(())
}

/// The meal plan part of a document checked fully, against the stored plan, by merging it in
/// a transaction that is then rolled back (nothing is written): what a backup import runs
/// before it writes the accounts, the lists and the plan together, so a plan it refuses does
/// not take the other parts down with it.
pub async fn check_meal_plan_part(pool: &Pool, doc: &Value, plan_by: Option<&str>) -> AppResult<()> {
    check_import(doc)?;
    let Some(rows) = check_import_meal_plan(doc, plan_by.is_none())? else { return Ok(()) };
    let mut tx = db::begin(pool).await?;
    merge_meal_plan(&mut tx, &rows, plan_by).await?;
    drop(tx);
    Ok(())
}

fn index_of(t: &Table) -> usize {
    sx::TABLES.iter().position(|x| std::ptr::eq(*x, t) || x.table == t.table).expect("a carried table")
}

/// The id in column `col` of a row of `t`.
fn id_at(t: &Table, row: &[Val], col: &str) -> Option<Uuid> {
    row[t.col(col)].id()
}

fn set_id(t: &Table, row: &mut [Val], col: &str, id: Option<Uuid>) {
    row[t.col(col)] = Val::Text(id.map(|u| u.to_string()));
}

/// Write one table's rows that passed the checks, counting what was added and replaced.
async fn write_rows(tx: &mut Conn, t: &Table, rows: &[Vec<Val>], rep: &mut TableReport) -> AppResult<()> {
    let stored = sx::keys(tx, t).await?;
    for r in rows {
        if stored.contains(&sx::key_of(t, r)) {
            rep.replaced += 1;
        } else {
            rep.inserted += 1;
        }
        sx::upsert(tx, t, r).await?;
    }
    Ok(())
}

/// The ids of the stored rows of `t` (a table keyed by `id`).
async fn stored_ids(tx: &mut Conn, t: &Table) -> AppResult<HashSet<Uuid>> {
    Ok(sx::keys(tx, t).await?.iter().filter_map(|k| Uuid::parse_str(k).ok()).collect())
}

/// The shopping rows of a file merged into the database (the rules of the module
/// documentation), inside the caller's transaction.
async fn merge_shopping(tx: &mut Conn, shopping: &ShoppingRows) -> AppResult<ShoppingReport> {
    let file = &shopping.rows;
    let mut rep = ShoppingReport::default();
    let mut tables: Vec<TableReport> = file.iter().map(|rows| TableReport { in_file: rows.len(), ..Default::default() }).collect();
    let rows_of = |t: &Table| file[index_of(t)].clone();
    // lists touched by the import: they get a new revision and an outbox row at the end
    let mut touched: HashSet<Uuid> = HashSet::new();

    // stores: no parent
    let stores = rows_of(&sx::STORES);
    write_rows(tx, &sx::STORES, &stores, &mut tables[index_of(&sx::STORES)]).await?;
    let store_ids = stored_ids(tx, &sx::STORES).await?;

    // aisles: in a store that exists; a name the store has already joins that aisle
    let stored_aisles = sx::aisles(tx).await?;
    let file_aisle_ids: HashSet<Uuid> = rows_of(&sx::AISLES).iter().filter_map(|r| id_at(&sx::AISLES, r, "id")).collect();
    // (store, lowercased name) -> aisle, for the stored aisles the file does not replace
    let mut by_name: HashMap<(Uuid, String), Uuid> =
        stored_aisles.iter().filter(|a| !file_aisle_ids.contains(&a.0)).map(|a| ((a.1, a.2.to_lowercase()), a.0)).collect();
    let mut aisle_map: HashMap<Uuid, Uuid> = HashMap::new();
    let mut aisles = vec![];
    let mut touched_stores: HashSet<Uuid> = HashSet::new();
    let a_rep = index_of(&sx::AISLES);
    for r in rows_of(&sx::AISLES) {
        let (id, store) = (id_at(&sx::AISLES, &r, "id"), id_at(&sx::AISLES, &r, "store_id"));
        let (Some(id), Some(store)) = (id, store) else { continue };
        if !store_ids.contains(&store) {
            tables[a_rep].skipped += 1;
            continue;
        }
        let name = r[sx::AISLES.col("name")].text().unwrap_or_default().to_lowercase();
        if let Some(other) = by_name.get(&(store, name.clone())) {
            aisle_map.insert(id, *other);
            rep.aisles_merged += 1;
            continue;
        }
        by_name.insert((store, name), id);
        touched_stores.insert(store);
        aisles.push(r);
    }
    write_rows(tx, &sx::AISLES, &aisles, &mut tables[a_rep]).await?;
    // one place per aisle in each store the file touched
    let from_file: HashSet<Uuid> = aisles.iter().filter_map(|r| id_at(&sx::AISLES, r, "id")).collect();
    let all_aisles = sx::aisles(tx).await?;
    let mut stores_sorted: Vec<&Uuid> = touched_stores.iter().collect();
    stores_sorted.sort();
    for store in stores_sorted {
        let mut of_store: Vec<&sx::AisleKey> = all_aisles.iter().filter(|a| a.1 == *store).collect();
        of_store.sort_by(|a, b| a.3.cmp(&b.3).then(from_file.contains(&b.0).cmp(&from_file.contains(&a.0))).then(a.2.to_lowercase().cmp(&b.2.to_lowercase())));
        let mut changed = false;
        for (i, a) in of_store.iter().enumerate() {
            let want = i as i64 + 1;
            if a.3 != want {
                sx::set_aisle_position(tx, a.0, want).await?;
                changed = true;
            }
        }
        if changed {
            rep.aisle_orders_renumbered += 1;
        }
    }
    let aisle_ids: HashSet<Uuid> = all_aisles.iter().map(|a| a.0).collect();

    // lists: one default; a store that is in neither place is emptied
    let stored_default = sx::default_list(tx).await?;
    let list_revisions = sx::revisions(tx, &sx::LISTS).await?;
    let mut lists = rows_of(&sx::LISTS);
    let flag = sx::LISTS.col("is_default");
    let file_default = lists.iter().find(|r| r[flag] == Val::Bool(true)).and_then(|r| id_at(&sx::LISTS, r, "id"));
    let default = stored_default.or(file_default);
    if let (Some(s), Some(f)) = (stored_default, file_default)
        && s != f
    {
        rep.default_list_kept = Some(s.to_string());
    }
    for r in lists.iter_mut() {
        let id = id_at(&sx::LISTS, r, "id");
        r[flag] = Val::Bool(id.is_some() && id == default);
        if let Some(store) = id_at(&sx::LISTS, r, "store_id")
            && !store_ids.contains(&store)
        {
            set_id(&sx::LISTS, r, "store_id", None);
            rep.references_cleared += 1;
        }
        if let Some(id) = id {
            touched.insert(id);
        }
    }
    write_rows(tx, &sx::LISTS, &lists, &mut tables[index_of(&sx::LISTS)]).await?;
    let list_ids = stored_ids(tx, &sx::LISTS).await?;

    // recipe entries: on a list that exists, parents before their sub-recipes
    let mut entry_ids = stored_ids(tx, &sx::LIST_RECIPES).await?;
    let lr = index_of(&sx::LIST_RECIPES);
    let mut waiting: Vec<Vec<Val>> = vec![];
    for r in rows_of(&sx::LIST_RECIPES) {
        match id_at(&sx::LIST_RECIPES, &r, "list_id") {
            Some(l) if list_ids.contains(&l) => waiting.push(r),
            _ => tables[lr].skipped += 1,
        }
    }
    // a parent is ready when it is stored or was written by this import; what never becomes
    // ready (a parent in neither place, or a loop) is skipped
    loop {
        let (ready, rest): (Vec<_>, Vec<_>) =
            waiting.into_iter().partition(|r| id_at(&sx::LIST_RECIPES, r, "parent_id").is_none_or(|p| entry_ids.contains(&p)));
        if ready.is_empty() {
            tables[lr].skipped += rest.len();
            break;
        }
        let mut part = TableReport::default();
        write_rows(tx, shopping.list_recipes, &ready, &mut part).await?;
        tables[lr].inserted += part.inserted;
        tables[lr].replaced += part.replaced;
        for r in &ready {
            if let Some(id) = id_at(&sx::LIST_RECIPES, r, "id") {
                entry_ids.insert(id);
            }
            if let Some(l) = id_at(&sx::LIST_RECIPES, r, "list_id") {
                touched.insert(l);
            }
        }
        waiting = rest;
        if waiting.is_empty() {
            break;
        }
    }
    let entry_ids = stored_ids(tx, &sx::LIST_RECIPES).await?;

    // lines: on a list that exists; the aisle and the line they are an extra of are emptied when
    // they exist nowhere; `extra_of` is set in a second pass (it may name a later line)
    let item_revisions = sx::revisions(tx, &sx::ITEMS).await?;
    let it = index_of(&sx::ITEMS);
    let rev = sx::ITEMS.col("revision");
    let mut items = vec![];
    let mut extras: Vec<(Uuid, Uuid)> = vec![];
    for mut r in rows_of(&sx::ITEMS) {
        let Some(id) = id_at(&sx::ITEMS, &r, "id") else { continue };
        match id_at(&sx::ITEMS, &r, "list_id") {
            Some(l) if list_ids.contains(&l) => {
                touched.insert(l);
            }
            _ => {
                tables[it].skipped += 1;
                continue;
            }
        }
        if let Some(a) = id_at(&sx::ITEMS, &r, "aisle_id") {
            let a = aisle_map.get(&a).copied().unwrap_or(a);
            if aisle_ids.contains(&a) {
                set_id(&sx::ITEMS, &mut r, "aisle_id", Some(a));
            } else {
                set_id(&sx::ITEMS, &mut r, "aisle_id", None);
                rep.references_cleared += 1;
            }
        }
        if let Some(of) = id_at(&sx::ITEMS, &r, "extra_of") {
            extras.push((id, of));
            set_id(&sx::ITEMS, &mut r, "extra_of", None);
        }
        if let (Some(stored), Val::Int(n)) = (item_revisions.get(&id), &r[rev]) {
            r[rev] = Val::Int((*stored).max(*n) + 1);
        }
        items.push(r);
    }
    write_rows(tx, &sx::ITEMS, &items, &mut tables[it]).await?;
    let item_ids = stored_ids(tx, &sx::ITEMS).await?;
    for (id, of) in extras {
        if item_ids.contains(&of) {
            sx::set_extra_of(tx, id, Some(of)).await?;
        } else {
            rep.references_cleared += 1;
        }
    }
    let list_of_item: HashMap<Uuid, Uuid> = items.iter().filter_map(|r| Some((id_at(&sx::ITEMS, r, "id")?, id_at(&sx::ITEMS, r, "list_id")?))).collect();

    // sources: of a line that exists; a recipe entry named must exist (a source goes with it)
    let src = index_of(&sx::ITEM_SOURCES);
    let mut sources = vec![];
    for r in rows_of(&sx::ITEM_SOURCES) {
        let item_ok = id_at(&sx::ITEM_SOURCES, &r, "item_id").is_some_and(|i| item_ids.contains(&i));
        let entry_ok = id_at(&sx::ITEM_SOURCES, &r, "list_recipe_id").is_none_or(|e| entry_ids.contains(&e));
        if item_ok && entry_ok {
            if let Some(l) = id_at(&sx::ITEM_SOURCES, &r, "item_id").and_then(|i| list_of_item.get(&i)) {
                touched.insert(*l);
            }
            sources.push(r);
        } else {
            tables[src].skipped += 1;
        }
    }
    write_rows(tx, &sx::ITEM_SOURCES, &sources, &mut tables[src]).await?;

    // what the household learned: no parent
    for t in [&sx::STAPLES, &sx::FOOD_AISLES, &sx::FOOD_CONVERSIONS, &sx::DENSITIES_CONFIRMED] {
        let i = index_of(t);
        write_rows(tx, t, &file[i], &mut tables[i]).await?;
    }

    // settings: the per-line marks need their line or recipe entry
    let st = index_of(&sx::SETTINGS);
    let key_col = sx::SETTINGS.col("key");
    let mut settings = vec![];
    for r in rows_of(&sx::SETTINGS) {
        let key = r[key_col].text().unwrap_or_default();
        let parent_ok = if let Some(id) = key.strip_prefix(db::shopping::KEEP_APART_PREFIX) {
            Uuid::parse_str(id).is_ok_and(|u| item_ids.contains(&u))
        } else if let Some(id) = key.strip_prefix(db::shopping::SKIPPED_PREFIX) {
            Uuid::parse_str(id).is_ok_and(|u| entry_ids.contains(&u))
        } else {
            true
        };
        if parent_ok {
            settings.push(r);
        } else {
            tables[st].skipped += 1;
        }
    }
    write_rows(tx, &sx::SETTINGS, &settings, &mut tables[st]).await?;

    // history: of a list that exists (the line itself may be gone)
    let h = index_of(&sx::ITEM_HISTORY);
    let mut history = vec![];
    for r in rows_of(&sx::ITEM_HISTORY) {
        if id_at(&sx::ITEM_HISTORY, &r, "list_id").is_some_and(|l| list_ids.contains(&l)) {
            history.push(r);
        } else {
            tables[h].skipped += 1;
        }
    }
    write_rows(tx, &sx::ITEM_HISTORY, &history, &mut tables[h]).await?;

    // the plan entries a list declined: of a list that exists (the entry is a soft reference)
    let d = index_of(&sx::PLAN_DECLINED);
    let mut declined = vec![];
    for r in rows_of(&sx::PLAN_DECLINED) {
        match id_at(&sx::PLAN_DECLINED, &r, "list_id") {
            Some(l) if list_ids.contains(&l) => {
                touched.insert(l);
                declined.push(r);
            }
            _ => tables[d].skipped += 1,
        }
    }
    write_rows(tx, &sx::PLAN_DECLINED, &declined, &mut tables[d]).await?;

    // every touched list: a revision above both sides and an outbox row
    let mut touched: Vec<Uuid> = touched.into_iter().filter(|l| list_ids.contains(l)).collect();
    touched.sort();
    let file_revisions: HashMap<Uuid, i64> = lists
        .iter()
        .filter_map(|r| match (id_at(&sx::LISTS, r, "id"), &r[sx::LISTS.col("revision")]) {
            (Some(id), Val::Int(n)) => Some((id, *n)),
            _ => None,
        })
        .collect();
    for l in &touched {
        let at_least = list_revisions.get(l).copied().unwrap_or(0).max(file_revisions.get(l).copied().unwrap_or(0));
        sx::raise_list_revision(tx, *l, at_least).await?;
        sx::outbox_imported(tx, *l).await?;
    }
    rep.lists_touched = touched.len();

    for (t, r) in sx::TABLES.iter().zip(tables) {
        rep.skipped += r.skipped;
        rep.tables.insert(t.key.to_string(), r);
    }
    Ok(rep)
}

// ----- the meal plan ------------------------------------------------------------------------------

/// The plan's entries of a file merged into the database (the rules of the module
/// documentation), inside the caller's transaction.
async fn merge_meal_plan(tx: &mut Conn, file: &[Vec<Val>], plan_by: Option<&str>) -> AppResult<MealPlanReport> {
    let t = &mx::ENTRIES;
    let mut rep = MealPlanReport { entries: TableReport { in_file: file.len(), ..Default::default() }, ..Default::default() };
    if file.is_empty() {
        rep.change = db::meal_plan::change(tx).await?;
        return Ok(rep);
    }
    // the plan's lock, and the number open pages compare with
    rep.change = db::meal_plan::bump_change(tx).await?;
    let stored = sx::revisions(tx, t).await?;
    let rev = t.col("revision");
    let mut rows = file.to_vec();
    let mut leftovers: Vec<(Uuid, Uuid)> = vec![];
    let mut replaced = vec![];
    let by = t.col("added_by");
    for r in rows.iter_mut() {
        if let Some(name) = plan_by {
            r[by] = Val::Text(Some(name.to_string()));
        }
        let Some(id) = id_at(t, r, "id") else { continue };
        // the meal may come later in the file: set in a second pass
        if let Some(of) = id_at(t, r, "leftover_of") {
            leftovers.push((id, of));
            set_id(t, r, "leftover_of", None);
        }
        if let (Some(s), Val::Int(n)) = (stored.get(&id), &r[rev]) {
            r[rev] = Val::Int((*s).max(*n) + 1);
            replaced.push(id);
        }
    }
    write_rows(tx, t, &rows, &mut rep.entries).await?;
    for id in replaced {
        mx::clear_removed(tx, id).await?;
    }
    let ids = stored_ids(tx, t).await?;
    let row_of: HashMap<Uuid, usize> = file.iter().enumerate().filter_map(|(i, r)| id_at(t, r, "id").map(|id| (id, i))).collect();
    let at = |id: Uuid, e: AppError| bad(format!("meal_plan.entries[{}]: {e}", row_of.get(&id).copied().unwrap_or(0)));
    for (id, of) in leftovers {
        if of == id {
            return Err(at(id, AppError::BadRequest("leftovers cannot be of themselves".into())));
        }
        if ids.contains(&of) {
            mx::set_leftover_of(tx, id, Some(of)).await?;
        } else {
            rep.references_cleared += 1;
        }
    }
    // the rules of the web API against the plan as it is after the merge (only entries that
    // are not removed count, as there)
    use crate::service::meal_plan as mp;
    let mut days: HashSet<Option<chrono::NaiveDate>> = HashSet::new();
    for r in file {
        let Some(id) = id_at(t, r, "id") else { continue };
        let Some(e) = db::meal_plan::entry_get(tx, id, false).await? else { continue };
        if let Some(m) = e.leftover_of {
            let meal = db::meal_plan::entry_get(tx, m, false).await?;
            if meal.as_ref().is_some_and(|x| x.removed_at.is_none()) {
                mp::leftover_meal(meal, &m.to_string()).map_err(|err| at(id, err))?;
                mp::check_leftover_day(tx, &e, e.day).await.map_err(|err| at(id, err))?;
            }
        }
        mp::check_meal_day(tx, &e, e.day).await.map_err(|err| at(id, err))?;
        if days.insert(e.day) {
            mp::check_day_room(tx, e.day).await.map_err(|err| at(id, err))?;
        }
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_is_checked_and_old_preferences_are_counted() {
        let doc = |v: u64| json!({ "format": EXPORT_FORMAT, "version": v });
        assert_eq!(check_import(&doc(3)).unwrap(), 0);
        assert_eq!(check_import(&doc(4)).unwrap(), 0);
        assert_eq!(check_import(&doc(5)).unwrap(), 0);
        let mut old = doc(1);
        old["user_preferences"] = json!([{ "uid": "a", "prefs": { "palette": "plum" } }, { "uid": "b", "prefs": {} }]);
        assert_eq!(check_import(&old).unwrap(), 2);
        old["user_preferences"] = json!("x");
        assert_eq!(check_import(&old).unwrap_err().code(), "bad_request");
        assert_eq!(check_import(&doc(6)).unwrap(), 0);
        assert_eq!(check_import(&doc(7)).unwrap_err().code(), "bad_request");
        assert_eq!(check_import(&json!({ "format": "other", "version": 3 })).unwrap_err().code(), "bad_request");
        assert_eq!(check_import(&json!([])).unwrap_err().code(), "bad_request");
    }

    #[test]
    fn the_shopping_object_is_checked() {
        let doc = |s: Value| json!({ "format": EXPORT_FORMAT, "version": 4, "shopping": s });
        assert!(check_import_shopping(&json!({ "format": EXPORT_FORMAT, "version": 3 })).unwrap().is_none());
        let rows = check_import_shopping(&doc(json!({}))).unwrap().unwrap();
        assert_eq!(rows.rows.len(), sx::TABLES.len());
        assert!(check_import_shopping(&doc(json!([]))).is_err());
        assert!(check_import_shopping(&doc(json!({ "lists": {} }))).is_err());
        let list = |id: &str, default: bool| json!({ "id": id, "name": "L", "is_default": default, "created_by": "a", "revision": 1 });
        let (a, b) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        assert!(check_import_shopping(&doc(json!({ "lists": [list(&a, true), list(&b, false)] }))).is_ok());
        let e = check_import_shopping(&doc(json!({ "lists": [list(&a, true), list(&b, true)] }))).unwrap_err().to_string();
        assert!(e.contains("more than one list"), "{e}");
        let e = check_import_shopping(&doc(json!({ "lists": [list(&a, false), list(&a, false)] }))).unwrap_err().to_string();
        assert!(e.contains("shopping.lists[1]"), "{e}");
        // the tables of one installation are not read even when a file has them
        assert!(check_import_shopping(&doc(json!({ "outbox": "anything", "sync_link": 4 }))).is_ok());
        assert!(shopping_is_empty(&json!({ "lists": [], "items": [] })));
        assert!(!shopping_is_empty(&json!({ "lists": [], "settings": [{ "key": "k", "value": "v" }] })));
    }

    #[test]
    fn version_5_values_are_read_only_from_version_5() {
        let (l, e) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        let entry = json!({ "id": e, "list_id": l, "recipe_id": "r", "recipe_title": "R", "recipe_revision": "x", "added_by": "a", "plan_day": "2026-12-21", "plan_factor": 2.0 });
        let shopping = json!({ "list_recipes": [entry], "plan_declined": [{ "list_id": l, "plan_entry_id": e, "why": "emptied", "at": "2026-12-20T10:00:00Z" }] });
        let plan = json!({ "entries": [{ "id": e, "day": "2026-12-21", "kind": "recipe", "recipe_id": "r", "added_by": "a" }] });
        let doc = |v: u64| json!({ "format": EXPORT_FORMAT, "version": v, "shopping": shopping, "meal_plan": plan });
        let old = check_import_shopping(&doc(4)).unwrap().unwrap();
        assert_eq!((old.list_recipes.cols.len(), old.rows[index_of(&sx::LIST_RECIPES)][0].len()), (sx::LIST_RECIPES_V4.cols.len(), sx::LIST_RECIPES_V4.cols.len()));
        assert!(old.rows[index_of(&sx::PLAN_DECLINED)].is_empty());
        assert!(check_import_meal_plan(&doc(4), false).unwrap().is_none());
        let new = check_import_shopping(&doc(5)).unwrap().unwrap();
        assert_eq!(new.rows[index_of(&sx::LIST_RECIPES)][0][sx::LIST_RECIPES.col("plan_factor")], Val::Real(Some(2.0)));
        assert_eq!(new.rows[index_of(&sx::PLAN_DECLINED)].len(), 1);
        assert_eq!(check_import_meal_plan(&doc(5), false).unwrap().unwrap().len(), 1);
        // values the tables refuse are refused before anything is written
        let mut wrong = doc(5);
        wrong["shopping"]["plan_declined"][0]["why"] = json!("bored");
        assert!(check_import_shopping(&wrong).unwrap_err().to_string().contains("shopping.plan_declined[0].why"));
        for (k, v, says) in [("kind", json!("snack"), "kind"), ("meal", json!("brunch"), "meal"), ("scale_factor", json!(0), "scale_factor"), ("revision", json!(0), "revision")] {
            let mut wrong = doc(5);
            wrong["meal_plan"]["entries"][0][k] = v;
            let e = check_import_meal_plan(&wrong, false).unwrap_err().to_string();
            assert!(e.contains(&format!("meal_plan.entries[0].{says}")), "{e}");
        }
        assert!(check_import_meal_plan(&json!({ "format": EXPORT_FORMAT, "version": 5, "meal_plan": [] }), false).is_err());
    }

    #[test]
    fn the_version_follows_the_plan_data() {
        let lr = |day: Value| json!({ "id": "x", "plan_entry_id": null, "plan_day": day, "plan_factor": null });
        let mut doc = json!({ "version": 0, "shopping": { "list_recipes": [lr(Value::Null)], "plan_declined": [] } });
        set_version(&mut doc);
        assert_eq!(doc, json!({ "version": 4, "shopping": { "list_recipes": [{ "id": "x", "plan_entry_id": null }] } }), "version 4, without the keys of version 5");
        let mut doc = json!({ "version": 0, "shopping": { "list_recipes": [lr(json!("2026-12-21"))], "plan_declined": [] } });
        set_version(&mut doc);
        assert_eq!((doc["version"].as_u64(), doc["shopping"]["plan_declined"].is_array()), (Some(5), true));
        let mut doc = json!({ "version": 0, "shopping": { "plan_declined": [{ "why": "removed" }] } });
        set_version(&mut doc);
        assert_eq!(doc["version"], 5);
        let mut doc = json!({ "version": 0, "accounts": [], "meal_plan": { "entries": [{ "day": "2026-12-21", "done_at": null }] } });
        set_version(&mut doc);
        assert_eq!(doc, json!({ "version": 5, "accounts": [], "meal_plan": { "entries": [{ "day": "2026-12-21" }] } }), "version 5, without done_at");
        // the shelf and the tick make version 6; a list recipe built from the shelf does not
        for entry in [json!({ "day": null, "done_at": null }), json!({ "day": "2026-12-21", "done_at": "2026-12-21T19:00:00Z" })] {
            let mut doc = json!({ "version": 0, "meal_plan": { "entries": [entry.clone()] } });
            set_version(&mut doc);
            assert_eq!(doc, json!({ "version": 6, "meal_plan": { "entries": [entry] } }));
        }
        let mut doc = json!({ "version": 0, "shopping": { "list_recipes": [{ "id": "x", "plan_entry_id": "e", "plan_day": null, "plan_factor": 1.0 }], "plan_declined": [] } });
        set_version(&mut doc);
        assert_eq!(doc["version"], 5, "a list recipe without a plan_day is said by version 5 as well");
        let mut doc = json!({ "version": 0, "accounts": [] });
        set_version(&mut doc);
        assert_eq!(doc["version"], 4);
    }
}
