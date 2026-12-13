//! The state that is NOT a projection of the recipes repository, as one JSON document: the
//! local accounts ([`crate::accounts`]) and the shopping lists (docs/SHOPPING_LISTS.md). It
//! cannot be rebuilt from Git and must be backed up. `simmer export-user-state` prints the
//! document and `import-user-state <file>` takes it in (docs/OPERATIONS.md, section 10); a
//! backup archive carries the same document in two parts, the accounts and the shopping lists
//! (docs/BACKUP.md).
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
//! {"format": "recipe-server-user-state", "version": 4, "exported_at": "...",
//!  "accounts": [{"name", "password_hash", "role", "created_at", "updated_at"}, ...],
//!  "shopping": {"stores": [...], "aisles": [...], "lists": [...], "list_recipes": [...],
//!               "items": [...], "item_sources": [...], "staples": [...], "food_aisles": [...],
//!               "food_conversions": [...], "densities_confirmed": [...], "settings": [...],
//!               "item_history": [...]}}
//! ```
//!
//! Each array of `shopping` holds the rows of one table, with the table's column names as keys
//! (the tables and the form of a value: [`crate::db::shopping_export`]). Removed and ticked
//! lines are there with every column; the settings include the per-line marks
//! (`keep_apart:<item id>`, `skipped_staples:<list_recipe id>`). Left out, because they belong to
//! one installation: the link to a destination (another list app) and its secrets, the
//! idempotency records of list writes and the outbox.
//!
//! A backup archive writes the accounts part without `shopping` and the shopping part without
//! `accounts` ([`export_parts`]); [`import_parts`] takes the two in one transaction.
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

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::db::shopping_export::{self as sx, Table, Val};
use crate::db::{self, Conn, Pool};
use crate::error::{AppError, AppResult};

/// `format` field of the export file.
pub const EXPORT_FORMAT: &str = "recipe-server-user-state";
/// `version` field of the export file. Version 2 added `accounts` (the local accounts, with
/// password hashes, never passwords). Version 3 has no `user_preferences` (the colour themes
/// once saved on the server). Version 4 added `shopping` (the shopping lists). Older files
/// still import: their `user_preferences` are ignored, and without `shopping` the lists are
/// left as they are.
pub const EXPORT_VERSION: u64 = 4;
/// The oldest export version this build imports.
pub const OLDEST_IMPORT_VERSION: u64 = 1;

/// The JSON document `export-user-state` prints: the accounts (ordered by name) and the
/// shopping lists. The file holds password hashes: keep it as private as a password file.
pub async fn export(pool: &Pool) -> AppResult<Value> {
    export_parts(pool, true, true).await
}

/// The document with the accounts, the shopping lists or both (a backup archive writes them as
/// two parts).
pub async fn export_parts(pool: &Pool, accounts: bool, shopping: bool) -> AppResult<Value> {
    let at = sx::time_text(chrono::Utc::now());
    let mut doc = json!({ "format": EXPORT_FORMAT, "version": EXPORT_VERSION, "exported_at": at });
    if accounts {
        doc["accounts"] = crate::accounts::export_rows(pool).await?;
    }
    if shopping {
        doc["shopping"] = export_shopping(pool).await?;
    }
    Ok(doc)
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

/// Take in the accounts and the shopping lists of an export (all or nothing, in one
/// transaction): see the module documentation for the rules. The whole file is checked before
/// anything is written.
pub async fn import(pool: &Pool, doc: &Value) -> AppResult<ImportReport> {
    import_parts(pool, Some(doc), Some(doc)).await
}

/// [`import`] with the accounts taken from one document and the shopping lists from another
/// (the two parts of a backup archive); either may be absent. One transaction.
pub async fn import_parts(pool: &Pool, accounts_doc: Option<&Value>, shopping_doc: Option<&Value>) -> AppResult<ImportReport> {
    let mut preferences_ignored = 0;
    let mut accounts = vec![];
    if let Some(doc) = accounts_doc {
        preferences_ignored = check_import(doc)?;
        accounts = check_import_accounts(doc)?;
    }
    let mut shopping = None;
    if let Some(doc) = shopping_doc {
        let p = check_import(doc)?;
        if accounts_doc.is_none() {
            preferences_ignored = p;
        }
        shopping = check_import_shopping(doc)?;
    }
    let (mut accounts_inserted, mut accounts_updated) = (0, 0);
    let mut shopping_report = None;
    if accounts.is_empty() && shopping.is_none() {
        return Ok(ImportReport { accounts: 0, accounts_inserted, accounts_updated, preferences_ignored, shopping: None });
    }
    let mut tx = db::begin(pool).await?;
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
    Ok(ImportReport { accounts: accounts.len(), accounts_inserted, accounts_updated, preferences_ignored, shopping: shopping_report })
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

/// The rows of the file, per table (in the order of [`sx::TABLES`]).
type ShoppingRows = Vec<Vec<Vec<Val>>>;

/// The `shopping` of an export, checked: `None` without one.
fn check_import_shopping(doc: &Value) -> AppResult<Option<ShoppingRows>> {
    let obj = match doc.get("shopping") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(o)) => o,
        Some(_) => return Err(bad("\"shopping\" must be an object".into())),
    };
    let mut out = Vec::with_capacity(sx::TABLES.len());
    for t in sx::TABLES {
        let rows = match obj.get(t.key) {
            None | Some(Value::Null) => vec![],
            Some(Value::Array(rows)) => rows.iter().enumerate().map(|(i, r)| sx::parse_row(t, i, r)).collect::<Result<Vec<_>, _>>().map_err(bad)?,
            Some(_) => return Err(bad(format!("\"shopping.{}\" must be an array", t.key))),
        };
        let mut seen = HashSet::new();
        for (i, r) in rows.iter().enumerate() {
            if !seen.insert(sx::key_of(t, r)) {
                return Err(bad(format!("shopping.{}[{i}]: the same key occurs more than once", t.key)));
            }
        }
        out.push(rows);
    }
    let lists = &out[index_of(&sx::LISTS)];
    let flag = sx::LISTS.col("is_default");
    if lists.iter().filter(|r| r[flag] == Val::Bool(true)).count() > 1 {
        return Err(bad("more than one list in \"shopping.lists\" is the default".into()));
    }
    Ok(Some(out))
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
async fn merge_shopping(tx: &mut Conn, file: &ShoppingRows) -> AppResult<ShoppingReport> {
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
        write_rows(tx, &sx::LIST_RECIPES, &ready, &mut part).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_is_checked_and_old_preferences_are_counted() {
        let doc = |v: u64| json!({ "format": EXPORT_FORMAT, "version": v });
        assert_eq!(check_import(&doc(3)).unwrap(), 0);
        assert_eq!(check_import(&doc(4)).unwrap(), 0);
        let mut old = doc(1);
        old["user_preferences"] = json!([{ "uid": "a", "prefs": { "palette": "plum" } }, { "uid": "b", "prefs": {} }]);
        assert_eq!(check_import(&old).unwrap(), 2);
        old["user_preferences"] = json!("x");
        assert_eq!(check_import(&old).unwrap_err().code(), "bad_request");
        assert_eq!(check_import(&doc(5)).unwrap_err().code(), "bad_request");
        assert_eq!(check_import(&json!({ "format": "other", "version": 3 })).unwrap_err().code(), "bad_request");
        assert_eq!(check_import(&json!([])).unwrap_err().code(), "bad_request");
    }

    #[test]
    fn the_shopping_object_is_checked() {
        let doc = |s: Value| json!({ "format": EXPORT_FORMAT, "version": 4, "shopping": s });
        assert!(check_import_shopping(&json!({ "format": EXPORT_FORMAT, "version": 3 })).unwrap().is_none());
        let rows = check_import_shopping(&doc(json!({}))).unwrap().unwrap();
        assert_eq!(rows.len(), sx::TABLES.len());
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
}
