//! The shopping lists in the backup (docs/BACKUP.md, "The shopping part"; docs/OPERATIONS.md,
//! section 10): `export-user-state` / `import-user-state` and the shopping part of the archive,
//! on both backends. A round trip carries every table (removed and ticked lines, the per-line
//! settings); an import merges by key with the default-list and aisle rules; rows without a
//! parent are skipped and counted; older documents and archives still import and newer ones are
//! refused; the tables of one installation never leave it; over HTTP the part follows
//! `shopping_read` and `shopping_write`; an import raises the revision of every list it touched
//! and adds an `imported` outbox row.
//!
//! Needs TEST_DATABASE_URL (skips without it). The tests share the database, so each holds
//! `DB_LOCK` and starts by emptying the shopping tables.

mod common;

use std::io::Write;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{session, Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Map, Value};
use simmer::access::{Group, Level};
use simmer::backup::Source;
use simmer::db::shopping_export as sx;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::{AppService, BackupImportRequest};
use simmer::user_state;
use tower::ServiceExt;

const SOUP: &str = "---\ntitle: Soup\n---\n\nBoil @water{1%l}.\n";

macro_rules! fixture {
    ($tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("soup.cook", SOUP)], $tweak).await {
            Some(f) => {
                wipe(&f.svc.pool).await;
                (f, guard)
            }
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
    () => {
        fixture!(|_| {})
    };
}

/// Every shopping table emptied, children first (SQLite enforces the foreign keys), and the
/// meal plan's entries (a plan makes every export a version 5 document).
async fn wipe(pool: &Pool) {
    let names = [
        "list_plan_declined",
        "outbox",
        "outbox_cursor",
        "list_write",
        "item_history",
        "sync_link",
        "list_destination",
        "item_source",
        "item",
        "list_recipe",
        "list",
        "aisle",
        "store",
        "staple",
        "food_aisle",
        "food_conversion",
        "density_confirmed",
        "setting",
    ];
    let mut tables: Vec<String> = names.iter().map(|n| t(pool, n)).collect();
    tables.push(pool.pick("user_state.meal_plan_entry", "user_state_meal_plan_entry").to_string());
    let refs: Vec<&str> = tables.iter().map(String::as_str).collect();
    testing::truncate(pool, &refs, "CASCADE").await;
}

fn t(pool: &Pool, name: &str) -> String {
    pool.pick(&format!("user_state.shopping_{name}"), &format!("user_state_shopping_{name}")).to_string()
}

async fn count(pool: &Pool, table: &str, cond: &str) -> i64 {
    let w = if cond.is_empty() { String::new() } else { format!(" WHERE {cond}") };
    testing::int(pool, &format!("SELECT count(*) FROM {}{w}", t(pool, table)), &[]).await
}

/// `(list_id, kind)` of every outbox row, oldest first.
async fn outbox(pool: &Pool) -> Vec<(String, String)> {
    testing::strings(pool, &format!("SELECT change FROM {} ORDER BY id", t(pool, "outbox")), &[])
        .await
        .iter()
        .map(|c| {
            let v: Value = serde_json::from_str(c).unwrap();
            assert_eq!((v["by"].as_str(), v["item_ids"].as_array().map(Vec::len)), (Some("import"), Some(0)), "{v}");
            (v["list_id"].as_str().unwrap().to_string(), v["kind"].as_str().unwrap().to_string())
        })
        .collect()
}

// ----- a document with every table ------------------------------------------------------------

const STORE: &str = "5a000000-0000-4000-8000-000000000001";
const VEG: &str = "5a000000-0000-4000-8000-000000000002";
const DAIRY: &str = "5a000000-0000-4000-8000-000000000003";
const GROCERIES: &str = "5b000000-0000-4000-8000-000000000001";
const PARTY: &str = "5b000000-0000-4000-8000-000000000002";
const ENTRY: &str = "5c000000-0000-4000-8000-000000000001";
const SUB_ENTRY: &str = "5c000000-0000-4000-8000-000000000002";
const LEEKS: &str = "5d000000-0000-4000-8000-000000000001";
const BUTTER: &str = "5d000000-0000-4000-8000-000000000002";
const MORE_LEEKS: &str = "5d000000-0000-4000-8000-000000000003";
const WATER: &str = "5d000000-0000-4000-8000-000000000004";
/// A recipe id that is not in the collection: its lines keep their title.
const GONE_RECIPE: &str = "99999999-9999-4999-8999-999999999999";
const T1: &str = "2026-03-04T05:06:07.123456+00:00";
const T2: &str = "2026-03-05T08:09:10.000001+00:00";

/// A row of `t` with every column: the ones not given are null (false for a boolean). The
/// columns of user-state version 5 (`plan_day`, `plan_factor`) only when given: a document
/// without plan data is written as version 4, without them.
fn row(t: &sx::Table, given: Value) -> Value {
    let mut m = given.as_object().cloned().unwrap_or_default();
    for (c, k) in t.cols {
        if sx::PLAN_COLUMNS.contains(c) {
            continue;
        }
        m.entry(c.to_string()).or_insert(if *k == sx::Kind::Bool { Value::Bool(false) } else { Value::Null });
    }
    for k in m.keys() {
        assert!(t.cols.iter().any(|(c, _)| c == k), "table {} has no column {k}", t.table);
    }
    Value::Object(m)
}

fn shopping() -> Value {
    json!({
        "stores": [row(&sx::STORES, json!({"id": STORE, "name": "My store", "position": 0}))],
        "aisles": [
            row(&sx::AISLES, json!({"id": VEG, "store_id": STORE, "name": "Vegetables", "position": 1})),
            row(&sx::AISLES, json!({"id": DAIRY, "store_id": STORE, "name": "Dairy", "position": 2})),
        ],
        "lists": [
            row(&sx::LISTS, json!({"id": GROCERIES, "name": "Groceries", "is_default": true, "store_id": STORE, "created_at": T1, "updated_at": T2, "created_by": "alice", "revision": 4})),
            row(&sx::LISTS, json!({"id": PARTY, "name": "Party", "archived_at": T2, "created_at": T1, "updated_at": T1, "created_by": "bob", "revision": 2})),
        ],
        "list_recipes": [
            row(&sx::LIST_RECIPES, json!({"id": ENTRY, "list_id": GROCERIES, "recipe_id": GONE_RECIPE, "recipe_title": "Leek soup", "recipe_revision": "abc123", "servings": 4.0, "base_servings": 2.0, "scale_factor": 2.0, "added_by": "alice", "added_at": T1})),
            row(&sx::LIST_RECIPES, json!({"id": SUB_ENTRY, "list_id": GROCERIES, "recipe_id": "stock", "recipe_title": "Stock", "recipe_revision": "def456", "scale_factor": 1.5, "parent_id": ENTRY, "plan_entry_id": "plan-1", "added_by": "alice", "added_at": T2})),
        ],
        "items": [
            // ticked, with what it said when it was bought
            row(&sx::ITEMS, json!({"id": LEEKS, "list_id": GROCERIES, "food_key": "leek", "name": "leeks", "display_text": "3 leeks", "aisle_id": VEG, "total_min": 3.0, "total_max": 3.0,
                "checked_at": T2, "checked_by": "bob", "bought_text": "3 leeks", "bought_min": 3.0, "bought_max": 3.0, "position": 1.0, "added_by": "alice", "added_at": T1, "updated_at": T2, "revision": 3})),
            // removed, changed by hand
            row(&sx::ITEMS, json!({"id": BUTTER, "list_id": GROCERIES, "food_key": "butter", "name": "butter", "display_text": "60 g butter", "note": "salted", "aisle_id": DAIRY, "total_min": 60.0, "total_max": 60.0, "total_unit": "g",
                "estimate": true, "to_taste": true, "override_text": "a block of butter", "removed_at": T2, "removed_by": "bob", "changed_remote": true, "position": 2.5, "added_by": "alice", "added_at": T1, "updated_at": T2, "revision": 2})),
            // the extra line of a ticked one
            row(&sx::ITEMS, json!({"id": MORE_LEEKS, "list_id": GROCERIES, "food_key": "leek", "name": "leeks", "display_text": "1 leek", "aisle_id": VEG, "extra_of": LEEKS, "position": 3.0, "added_by": "alice", "added_at": T2, "updated_at": T2, "revision": 1})),
            row(&sx::ITEMS, json!({"id": WATER, "list_id": PARTY, "food_key": "water", "name": "water", "display_text": "2 bottles of water", "position": 1.0, "added_by": "bob", "added_at": T1, "updated_at": T1, "revision": 1})),
        ],
        "item_sources": [
            row(&sx::ITEM_SOURCES, json!({"id": "5e000000-0000-4000-8000-000000000001", "item_id": LEEKS, "kind": "recipe", "list_recipe_id": ENTRY, "base_min": 1.5, "base_max": 1.5, "name": "leeks", "position": 0})),
            row(&sx::ITEM_SOURCES, json!({"id": "5e000000-0000-4000-8000-000000000002", "item_id": BUTTER, "kind": "recipe", "list_recipe_id": SUB_ENTRY, "base_min": 30.0, "base_max": 40.0, "unit": "g", "fixed": true, "optional": true, "note": "soft", "name": "butter", "position": 1})),
            row(&sx::ITEM_SOURCES, json!({"id": "5e000000-0000-4000-8000-000000000003", "item_id": WATER, "kind": "hand", "raw_text": "2 bottles of water", "name": "water", "position": 0})),
        ],
        "staples": [
            row(&sx::STAPLES, json!({"food_key": "pepper", "name": "Pepper", "synonyms": [], "state": "dismissed", "updated_at": T1})),
            row(&sx::STAPLES, json!({"food_key": "salt", "name": "Salt", "synonyms": ["sea salt", "table salt"], "running_low": true, "state": "staple", "updated_at": T2})),
        ],
        "food_aisles": [row(&sx::FOOD_AISLES, json!({"food_key": "leek", "aisle_name": "Vegetables", "source": "user", "updated_at": T1}))],
        "food_conversions": [row(&sx::FOOD_CONVERSIONS, json!({"food_key": "garlic", "from_unit": "clove", "to_unit": "g", "factor": 5.0, "source": "user", "updated_at": T1}))],
        "densities_confirmed": [row(&sx::DENSITIES_CONFIRMED, json!({"food_key": "flour", "confirmed_by": "alice", "confirmed_at": T1}))],
        "settings": [
            row(&sx::SETTINGS, json!({"key": "defaults_made", "value": "1"})),
            row(&sx::SETTINGS, json!({"key": format!("keep_apart:{LEEKS}"), "value": "1"})),
            row(&sx::SETTINGS, json!({"key": "skip_staples", "value": "false"})),
            row(&sx::SETTINGS, json!({"key": format!("skipped_staples:{ENTRY}"), "value": "[{\"food_key\":\"salt\",\"name\":\"Salt\"}]"})),
        ],
        "item_history": [
            row(&sx::ITEM_HISTORY, json!({"id": "5f000000-0000-4000-8000-000000000001", "item_id": LEEKS, "list_id": GROCERIES, "at": T2, "by": "bob", "origin": "local", "field": "checked", "new": "true"})),
            // the history of a line that is gone
            row(&sx::ITEM_HISTORY, json!({"id": "5f000000-0000-4000-8000-000000000002", "item_id": "5d000000-0000-4000-8000-0000000000ff", "list_id": GROCERIES, "at": T1, "by": "alice", "origin": "remote", "field": "name", "old": "onion", "new": "onions"})),
        ],
    })
}

fn doc_of(shopping: Value) -> Value {
    json!({ "format": user_state::EXPORT_FORMAT, "version": user_state::EXPORT_VERSION, "exported_at": T1, "shopping": shopping })
}

/// `shopping` with the revision of each list raised by `by` (what an import does).
fn bumped(shopping: &Value, by: i64) -> Value {
    let mut s = shopping.clone();
    for l in s["lists"].as_array_mut().unwrap() {
        l["revision"] = json!(l["revision"].as_i64().unwrap() + by);
    }
    s
}

async fn exported(pool: &Pool) -> Value {
    user_state::export(pool).await.unwrap()["shopping"].clone()
}

/// Compare two `shopping` objects table by table, so a failure names the table.
fn assert_same(got: &Value, want: &Value) {
    for t in sx::TABLES {
        assert_eq!(got[t.key], want[t.key], "table {}", t.key);
    }
    assert_eq!(got, want);
}

fn table<'a>(r: &'a user_state::ImportReport, key: &str) -> &'a user_state::TableReport {
    &r.shopping.as_ref().unwrap().tables[key]
}

// ----- export-user-state and import-user-state ------------------------------------------------

#[tokio::test]
async fn a_round_trip_carries_every_table() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let file = shopping();
    let r = user_state::import(pool, &doc_of(file.clone())).await.unwrap();
    let s = r.shopping.as_ref().unwrap();
    assert_eq!((s.skipped, s.references_cleared, s.aisles_merged, s.default_list_kept.as_deref(), s.lists_touched), (0, 0, 0, None, 2), "{s:?}");
    for t in sx::TABLES {
        let n = file[t.key].as_array().map_or(0, Vec::len);
        assert_eq!((table(&r, t.key).in_file, table(&r, t.key).inserted, table(&r, t.key).replaced), (n, n, 0), "{}", t.key);
    }
    // every column of every table, removed and ticked lines and the per-line settings included;
    // the lists got a revision above the file's and an outbox row each
    let a = exported(pool).await;
    assert_same(&a, &bumped(&file, 1));
    let mut out = outbox(pool).await;
    out.sort();
    assert_eq!(out, [(GROCERIES.to_string(), "imported".to_string()), (PARTY.to_string(), "imported".to_string())]);
    assert_eq!(count(pool, "item", "removed_at IS NOT NULL").await, 1);
    assert_eq!(count(pool, "item", "checked_at IS NOT NULL").await, 1);

    // what the database wrote goes into an empty database and comes out the same
    wipe(pool).await;
    user_state::import(pool, &doc_of(a.clone())).await.unwrap();
    assert_same(&exported(pool).await, &bumped(&a, 1));

    // the defaults the service makes, with the database's own times and ids
    wipe(pool).await;
    let on = fx.service_with({
        let mut c = fx.cfg.clone();
        c.shopping.enabled = true;
        c
    });
    on.shopping_defaults().await.unwrap();
    let made = exported(pool).await;
    assert!(made["aisles"].as_array().unwrap().len() > 3 && made["staples"].as_array().unwrap().len() > 3, "{made}");
    wipe(pool).await;
    user_state::import(pool, &doc_of(made.clone())).await.unwrap();
    assert_same(&exported(pool).await, &bumped(&made, 1));
}

#[tokio::test]
async fn an_import_merges_into_lists_that_exist() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    user_state::import(pool, &doc_of(shopping())).await.unwrap();
    let outbox_before = outbox(pool).await.len();
    let new_list = "5b000000-0000-4000-8000-000000000003";
    let frozen = "5a000000-0000-4000-8000-000000000004";
    let veg_again = "5a000000-0000-4000-8000-000000000005";
    let eggs = "5d000000-0000-4000-8000-000000000005";
    let file = json!({
        // a new aisle at the top, and one whose name the store has already
        "aisles": [
            row(&sx::AISLES, json!({"id": frozen, "store_id": STORE, "name": "Frozen", "position": 1})),
            row(&sx::AISLES, json!({"id": veg_again, "store_id": STORE, "name": "vegetables", "position": 7})),
        ],
        // the stored default list renamed, and a new list that was the default where it came from
        "lists": [
            row(&sx::LISTS, json!({"id": GROCERIES, "name": "Weekly", "is_default": false, "store_id": STORE, "created_at": T1, "updated_at": T1, "created_by": "carol", "revision": 1})),
            row(&sx::LISTS, json!({"id": new_list, "name": "Cabin", "is_default": true, "created_at": T1, "updated_at": T1, "created_by": "carol", "revision": 9})),
        ],
        // one stored line changed, one new line in the aisle of the same name
        "items": [
            row(&sx::ITEMS, json!({"id": LEEKS, "list_id": GROCERIES, "food_key": "leek", "name": "leeks", "display_text": "6 leeks", "aisle_id": VEG, "position": 1.0, "added_by": "carol", "added_at": T1, "updated_at": T1, "revision": 1})),
            row(&sx::ITEMS, json!({"id": eggs, "list_id": GROCERIES, "food_key": "egg", "name": "eggs", "display_text": "6 eggs", "aisle_id": veg_again, "position": 9.0, "added_by": "carol", "added_at": T1, "updated_at": T1, "revision": 1})),
        ],
        "settings": [row(&sx::SETTINGS, json!({"key": "skip_staples", "value": "true"}))],
    });
    let r = user_state::import(pool, &doc_of(file)).await.unwrap();
    let s = r.shopping.clone().unwrap();
    assert_eq!(s.default_list_kept.as_deref(), Some(GROCERIES), "{s:?}");
    assert_eq!((s.aisles_merged, s.aisle_orders_renumbered, s.skipped, s.lists_touched), (1, 1, 0, 2), "{s:?}");
    assert_eq!((table(&r, "lists").inserted, table(&r, "lists").replaced), (1, 1));
    assert_eq!((table(&r, "items").inserted, table(&r, "items").replaced), (1, 1));
    assert_eq!((table(&r, "aisles").inserted, table(&r, "aisles").skipped), (1, 0));

    let now = exported(pool).await;
    let find = |key: &str, id: &str| now[key].as_array().unwrap().iter().find(|r| r["id"] == id).cloned().unwrap_or_else(|| panic!("no {key} {id}"));
    // the stored default stays the default; the file's other fields win
    let g = find("lists", GROCERIES);
    assert_eq!((g["name"].as_str(), g["is_default"].as_bool(), g["created_by"].as_str()), (Some("Weekly"), Some(true), Some("carol")));
    assert_eq!(g["revision"], 6, "above the stored 5 and the file's 1");
    let n = find("lists", new_list);
    assert_eq!((n["is_default"].as_bool(), n["revision"].as_i64()), (Some(false), Some(10)));
    assert_eq!(count(pool, "list", "is_default").await, 1);
    // lines: the file's replace the stored ones of the same id; the others stay
    let l = find("items", LEEKS);
    assert_eq!((l["display_text"].as_str(), l["checked_at"].as_str(), l["revision"].as_i64()), (Some("6 leeks"), None, Some(4)), "{l}");
    for id in [BUTTER, MORE_LEEKS, WATER] {
        find("items", id);
    }
    assert_eq!(find("items", MORE_LEEKS)["extra_of"], LEEKS);
    assert_eq!(find("items", eggs)["aisle_id"], VEG, "the line goes to the stored aisle of that name");
    // one place per aisle: the file's first on a tie
    let order: Vec<(String, i64)> = now["aisles"].as_array().unwrap().iter().map(|a| (a["name"].as_str().unwrap().to_string(), a["position"].as_i64().unwrap())).collect::<Vec<_>>();
    let mut order = order;
    order.sort_by_key(|a| a.1);
    assert_eq!(order, [("Frozen".to_string(), 1), ("Vegetables".to_string(), 2), ("Dairy".to_string(), 3)]);
    // what only the database had is still there
    assert_eq!(now["staples"].as_array().unwrap().len(), 2);
    assert_eq!(now["list_recipes"].as_array().unwrap().len(), 2);
    let setting = |k: &str| now["settings"].as_array().unwrap().iter().find(|r| r["key"] == k).map(|r| r["value"].clone());
    assert_eq!(setting("skip_staples"), Some(json!("true")));
    assert_eq!(setting(&format!("keep_apart:{LEEKS}")), Some(json!("1")));
    // one outbox row per touched list
    let out = outbox(pool).await;
    let mut added: Vec<String> = out[outbox_before..].iter().map(|(l, k)| format!("{l} {k}")).collect();
    added.sort();
    assert_eq!(added, [format!("{GROCERIES} imported"), format!("{new_list} imported")]);

    // a file default into a database with none becomes the default
    wipe(pool).await;
    let r = user_state::import(pool, &doc_of(json!({"lists": [row(&sx::LISTS, json!({"id": new_list, "name": "Cabin", "is_default": true, "created_by": "c", "revision": 1}))]}))).await.unwrap();
    assert_eq!(r.shopping.unwrap().default_list_kept, None);
    assert_eq!(count(pool, "list", "is_default").await, 1);
}

#[tokio::test]
async fn rows_without_parents_are_skipped_and_counted() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    user_state::import(pool, &doc_of(shopping())).await.unwrap();
    let nowhere = "00000000-0000-4000-8000-0000000000aa";
    let lonely = "5b000000-0000-4000-8000-0000000000bb";
    let line = "5d000000-0000-4000-8000-0000000000cc";
    let file = json!({
        "aisles": [row(&sx::AISLES, json!({"id": "5a000000-0000-4000-8000-0000000000dd", "store_id": nowhere, "name": "Lost", "position": 1}))],
        // a list whose store is nowhere: kept, without a store
        "lists": [row(&sx::LISTS, json!({"id": lonely, "name": "Lonely", "store_id": nowhere, "created_by": "a", "revision": 1}))],
        "list_recipes": [
            row(&sx::LIST_RECIPES, json!({"id": "5c000000-0000-4000-8000-0000000000e1", "list_id": nowhere, "recipe_id": "r", "recipe_title": "R", "recipe_revision": "x", "scale_factor": 1.0, "added_by": "a"})),
            row(&sx::LIST_RECIPES, json!({"id": "5c000000-0000-4000-8000-0000000000e2", "list_id": GROCERIES, "recipe_id": "r", "recipe_title": "R", "recipe_revision": "x", "scale_factor": 1.0, "parent_id": nowhere, "added_by": "a"})),
        ],
        "items": [
            row(&sx::ITEMS, json!({"id": "5d000000-0000-4000-8000-0000000000e3", "list_id": nowhere, "food_key": "x", "name": "x", "display_text": "x", "added_by": "a", "revision": 1})),
            // an aisle and an extra line that exist nowhere: emptied
            row(&sx::ITEMS, json!({"id": line, "list_id": lonely, "food_key": "y", "name": "y", "display_text": "y", "aisle_id": nowhere, "extra_of": nowhere, "added_by": "a", "revision": 1})),
        ],
        "item_sources": [
            row(&sx::ITEM_SOURCES, json!({"id": "5e000000-0000-4000-8000-0000000000e4", "item_id": nowhere, "kind": "hand", "name": "x"})),
            row(&sx::ITEM_SOURCES, json!({"id": "5e000000-0000-4000-8000-0000000000e5", "item_id": line, "kind": "recipe", "list_recipe_id": nowhere, "name": "y"})),
            row(&sx::ITEM_SOURCES, json!({"id": "5e000000-0000-4000-8000-0000000000e6", "item_id": line, "kind": "hand", "name": "y", "position": 1})),
        ],
        "settings": [
            row(&sx::SETTINGS, json!({"key": format!("keep_apart:{nowhere}"), "value": "1"})),
            row(&sx::SETTINGS, json!({"key": format!("skipped_staples:{nowhere}"), "value": "[]"})),
            row(&sx::SETTINGS, json!({"key": format!("keep_apart:{line}"), "value": "1"})),
        ],
        "item_history": [row(&sx::ITEM_HISTORY, json!({"id": "5f000000-0000-4000-8000-0000000000e7", "item_id": line, "list_id": nowhere, "by": "a", "origin": "local", "field": "x"}))],
    });
    let r = user_state::import(pool, &doc_of(file)).await.unwrap();
    let s = r.shopping.clone().unwrap();
    assert_eq!((s.skipped, s.references_cleared), (9, 3), "{s:?}");
    let skipped: Vec<(&str, usize)> = s.tables.iter().filter(|(_, t)| t.skipped > 0).map(|(k, t)| (k.as_str(), t.skipped)).collect();
    assert_eq!(skipped, [("aisles", 1), ("item_history", 1), ("item_sources", 2), ("items", 1), ("list_recipes", 2), ("settings", 2)]);
    assert_eq!(count(pool, "list", &format!("id = '{lonely}' AND store_id IS NULL")).await, 1);
    let line_row = testing::strings(pool, &format!("SELECT display_text FROM {} WHERE aisle_id IS NULL AND extra_of IS NULL AND id = '{line}'", t(pool, "item")), &[]).await;
    assert_eq!(line_row, ["y"]);
    assert_eq!(count(pool, "item_source", &format!("item_id = '{line}'")).await, 1);
    assert_eq!(count(pool, "setting", &format!("key = 'keep_apart:{line}'")).await, 1);
}

#[tokio::test]
async fn older_documents_import_newer_are_refused_and_a_failure_changes_nothing() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    user_state::import(pool, &doc_of(shopping())).await.unwrap();
    let before = exported(pool).await;
    let outbox_before = outbox(pool).await.len();

    // a version 3 file: accounts only; the lists stay as they are
    let r = user_state::import(pool, &json!({ "format": user_state::EXPORT_FORMAT, "version": 3, "accounts": [] })).await.unwrap();
    assert_eq!(r.shopping, None);
    let r = user_state::import(pool, &json!({ "format": user_state::EXPORT_FORMAT, "version": 1, "user_preferences": [{"uid": "x", "prefs": {}}] })).await.unwrap();
    assert_eq!((r.shopping.is_none(), r.preferences_ignored), (true, 1));
    assert_eq!(exported(pool).await, before);

    // a newer version is refused
    let mut newer = doc_of(json!({ "lists": [] }));
    newer["version"] = json!(user_state::EXPORT_VERSION + 1);
    assert_eq!(user_state::import(pool, &newer).await.unwrap_err().code(), "bad_request");

    // all or nothing: a row the database refuses takes the accounts of the same file with it
    let name = format!("shop{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
    let hash = simmer::accounts::hash_blocking("password-one").unwrap();
    let mut bad = doc_of(json!({
        "lists": [row(&sx::LISTS, json!({"id": PARTY, "name": "Renamed", "created_by": "a", "revision": 1}))],
        "item_sources": [row(&sx::ITEM_SOURCES, json!({"id": "5e000000-0000-4000-8000-0000000000f1", "item_id": LEEKS, "kind": "telepathy", "name": "x"}))],
    }));
    bad["accounts"] = json!([{ "name": name, "password_hash": hash, "role": "user" }]);
    assert!(user_state::import(pool, &bad).await.is_err());
    assert!(simmer::accounts::find(pool, &name).await.unwrap().is_none(), "the account was not written");
    assert_eq!(exported(pool).await, before, "nothing of the lists was written");
    assert_eq!(outbox(pool).await.len(), outbox_before);
    // a document that does not read is refused before anything is written
    let e = user_state::import(pool, &doc_of(json!({ "items": [{ "id": "nope" }] }))).await.unwrap_err();
    assert!(e.to_string().contains("shopping.items[0].id"), "{e}");
}

#[tokio::test]
async fn tables_of_one_installation_are_never_exported() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    user_state::import(pool, &doc_of(shopping())).await.unwrap();
    let u = |n: u32| pool.pick(&format!("${n}::uuid"), &format!("${n}")).to_string();
    testing::execute(pool, &format!("INSERT INTO {} (list_id, remote_list, remote_name, sync_cursor, last_error) VALUES ({}, 'remote-secret-list', 'remote-secret-name', 'remote-secret-cursor', 'remote-secret-error')", t(pool, "list_destination"), u(1)), &[GROCERIES]).await;
    testing::execute(pool, &format!("INSERT INTO {} (item_id, remote_list, remote_id, remote_etag, pushed_title) VALUES ({}, 'remote-secret-list', 'remote-secret-id', 'remote-secret-etag', 'remote-secret-title')", t(pool, "sync_link"), u(1)), &[LEEKS]).await;
    testing::execute(pool, &format!("INSERT INTO {} (key, caller, request_hash, result) VALUES ('remote-secret-key', 'user:a', 'h', '{{\"remote-secret\": 1}}')", t(pool, "list_write")), &[]).await;
    testing::execute(pool, &format!("INSERT INTO {} (consumer, last_id) VALUES ('remote-secret-consumer', 4)", t(pool, "outbox_cursor")), &[]).await;
    let doc = user_state::export(pool).await.unwrap();
    let mut keys: Vec<&str> = doc["shopping"].as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    // without plan data a version 4 document: no `plan_declined`
    let mut want: Vec<&str> = sx::TABLES.iter().map(|t| t.key).filter(|k| *k != sx::PLAN_DECLINED.key).collect();
    want.sort();
    assert_eq!(keys, want);
    assert_eq!((keys.len(), doc["version"].as_u64()), (12, Some(user_state::EXPORT_VERSION_WITHOUT_PLAN)));
    let text = doc.to_string();
    assert!(!text.contains("remote-secret") && !text.contains("outbox") && !text.contains("sync_link") && !text.contains("destination"), "{text}");
    let top: Vec<&str> = doc.as_object().unwrap().keys().map(String::as_str).collect();
    let mut top = top;
    top.sort();
    assert_eq!(top, ["accounts", "exported_at", "format", "shopping", "version"]);
    // and a file that has them anyway does not bring them in
    let mut with_extra = doc.clone();
    with_extra["shopping"]["sync_link"] = json!([{ "item_id": WATER, "remote_id": "smuggled" }]);
    with_extra["shopping"]["list_destination"] = json!([{ "list_id": PARTY, "remote_list": "smuggled" }]);
    user_state::import(pool, &with_extra).await.unwrap();
    assert_eq!((count(pool, "sync_link", "").await, count(pool, "list_destination", "").await), (1, 1));
}

// ----- the archive --------------------------------------------------------------------------

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut v: Vec<String> = z.file_names().map(|n| n.unwrap().to_string()).collect();
    v.sort();
    v
}

fn zip_entry(bytes: &[u8], name: &str) -> Vec<u8> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut e = z.by_name(name).unwrap();
    let mut out = vec![];
    std::io::Read::read_to_end(&mut e, &mut out).unwrap();
    out
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    for (n, b) in entries {
        w.start_file(*n, o).unwrap();
        w.write_all(b).unwrap();
    }
    w.finish().unwrap().into_inner()
}

struct Web {
    app: axum::Router,
    login: session::Login,
}

fn web(svc: &AppService, uid: &str, admin: bool) -> Web {
    let (svc, login) = session::offline(svc, uid, admin);
    Web { app: simmer::routes::app(svc), login }
}

impl Web {
    async fn send(&self, method: &str, uri: &str, content_type: &str, body: Vec<u8>) -> (StatusCode, Vec<u8>) {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", content_type);
        for (k, v) in self.login.headers() {
            b = b.header(k, v);
        }
        let resp = self.app.clone().oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
        let status = resp.status();
        (status, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    async fn json(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let (s, b) = self.send(method, uri, "application/json", if body.is_null() { vec![] } else { body.to_string().into_bytes() }).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    async fn upload(&self, name: &str, bytes: &[u8]) -> (StatusCode, Value) {
        let boundary = "simmer-test-boundary-5h0p";
        let mut body = vec![];
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let (s, b) = self.send("POST", "/api/backup/import", &format!("multipart/form-data; boundary={boundary}"), body).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    /// Upload and apply with the preview's token; the result.
    async fn import(&self, bytes: &[u8]) -> (Value, Value) {
        let (s, p) = self.upload("backup.zip", bytes).await;
        assert_eq!(s, StatusCode::CREATED, "{p}");
        let (s, r) = self.json("POST", &format!("/api/backup/import/{}", p["upload"]["id"].as_str().unwrap()), json!({ "preview_token": p["preview_token"] })).await;
        assert_eq!(s, StatusCode::OK, "{r}");
        (p, r)
    }
}

#[tokio::test]
async fn the_archive_carries_the_lists_for_those_who_may_see_and_change_them() {
    // the switch is off: the lists are kept, and backed up, all the same
    let (fx, _g) = fixture!(|c: &mut simmer::config::Config| {
        c.shopping.enabled = false;
        c.access = c.access.clone().with(Group::ShoppingRead, Level::Admin).with(Group::ShoppingWrite, Level::Admin);
    });
    let pool = &fx.svc.pool;
    user_state::import(pool, &doc_of(shopping())).await.unwrap();
    let stored = exported(pool).await;
    let user = web(&fx.svc, "tester", false);
    let admin = web(&fx.svc, "boss", true);

    // export: no shopping part for someone who may not see the lists
    let (s, plain) = user.send("GET", "/api/backup/export", "application/json", vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(zip_names(&plain), ["recipes/soup.cook", "simmer-backup.json"]);
    let m: Value = serde_json::from_slice(&zip_entry(&plain, "simmer-backup.json")).unwrap();
    assert_eq!((m["version"].as_u64(), m["shopping"].as_bool()), (Some(2), Some(false)));
    let (s, all) = admin.send("GET", "/api/backup/export", "application/json", vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(zip_names(&all), ["recipes/soup.cook", "shopping/user-state.json", "simmer-backup.json"]);
    let m: Value = serde_json::from_slice(&zip_entry(&all, "simmer-backup.json")).unwrap();
    assert_eq!(m["shopping"], true);
    let part: Value = serde_json::from_slice(&zip_entry(&all, "shopping/user-state.json")).unwrap();
    assert_eq!((part["format"].as_str(), part["version"].as_u64(), part.get("accounts")), (Some(user_state::EXPORT_FORMAT), Some(user_state::EXPORT_VERSION_WITHOUT_PLAN), None));
    assert_same(&part["shopping"], &stored);
    // with accounts: the accounts part holds no lists, the shopping part no accounts
    let (_, full) = admin.send("GET", "/api/backup/export/full", "application/json", vec![]).await;
    assert!(zip_names(&full).contains(&"shopping/user-state.json".to_string()));
    let acc: Value = serde_json::from_slice(&zip_entry(&full, "accounts/user-state.json")).unwrap();
    assert!(acc.get("shopping").is_none() && acc["accounts"].is_array(), "{acc}");
    // a selection never has the lists
    let (_, sel) = admin.send("POST", "/api/backup/export", "application/json", json!({ "recipes": ["soup"] }).to_string().into_bytes()).await;
    assert!(!zip_names(&sel).iter().any(|n| n.starts_with("shopping")), "{:?}", zip_names(&sel));

    // import without shopping_write: the recipes go in, the lists are skipped and the report says so
    wipe(pool).await;
    let (p, r) = user.import(&all).await;
    assert_eq!((p["shopping"]["present"].as_bool(), p["shopping"]["status"].as_str(), p["can"]["shopping"].as_bool()), (Some(true), Some("not_allowed"), Some(false)), "{p}");
    assert_eq!(r["shopping"]["status"], "not_allowed", "{r}");
    assert_eq!(count(pool, "list", "").await, 0);
    // with it: taken when applied (the preview says available and changes nothing)
    let (s, p) = admin.upload("backup.zip", &all).await;
    assert_eq!((s, p["shopping"]["status"].as_str(), p["can"]["shopping"].as_bool()), (StatusCode::CREATED, Some("available"), Some(true)), "{p}");
    assert_eq!(count(pool, "list", "").await, 0);
    let (_, r) = admin.import(&all).await;
    assert_eq!(r["shopping"]["status"], "imported", "{r}");
    assert_eq!((r["shopping"]["report"]["tables"]["lists"]["inserted"].as_u64(), r["shopping"]["report"]["lists_touched"].as_u64()), (Some(2), Some(2)), "{r}");
    assert_same(&exported(pool).await, &bumped(&stored, 1));
    assert_eq!(outbox(pool).await.len(), 2);
    // the recipe on the list is not in the collection: the line keeps its stored title
    let titles = testing::strings(pool, &format!("SELECT recipe_title FROM {} WHERE recipe_id = '{GONE_RECIPE}'", t(pool, "list_recipe")), &[]).await;
    assert_eq!(titles, ["Leek soup"]);
    assert_eq!(r["accounts"]["status"], "absent");
}

/// Put files into the staging area as an upload of `svc`'s caller.
async fn stage(svc: &AppService, name: &str, bytes: &[u8]) -> Result<simmer::backup::Staged, simmer::error::AppError> {
    let pending = svc.import_staging().begin().unwrap();
    let path = pending.raw_path(0);
    std::fs::write(&path, bytes).unwrap();
    svc.stage_import(pending, vec![Source { name: name.to_string(), path }]).await
}

#[tokio::test]
async fn old_archives_still_import_and_newer_ones_are_refused() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    user_state::import(pool, &doc_of(shopping())).await.unwrap();
    let before = exported(pool).await;
    let manifest = |v: u64| {
        let mut m = json!({ "format": "simmer-backup", "version": v, "created_at": "2026-01-01T00:00:00Z", "simmer_version": "0.1.0", "counts": { "recipes": 1, "pictures": 0, "definitions": 0 }, "accounts": false });
        if v >= 2 {
            m["shopping"] = json!(false);
        }
        m.to_string()
    };
    let cake = b"---\ntitle: Cake\n---\n\nBake @eggs{3}.\n";
    // version 1: no shopping part, no `shopping` in the manifest
    let v1 = zip_of(&[("simmer-backup.json", manifest(1).as_bytes()), ("recipes/cake.cook", cake)]);
    let staged = stage(&fx.svc, "old.zip", &v1).await.unwrap();
    assert!(staged.manifest.as_ref().is_some_and(|m| m.version == 1 && !m.shopping));
    fx.svc.discard_import(&staged.id).unwrap();
    let file = fx.tmp.path().join("old.zip");
    std::fs::write(&file, &v1).unwrap();
    let r = fx.svc.import_file(&file, BackupImportRequest::default(), false).await.unwrap();
    assert_eq!((r.summary.added, r.shopping.status), (1, "absent"));
    assert_eq!(exported(pool).await, before, "the lists are left alone");
    // newer than this server knows
    let newer = zip_of(&[("simmer-backup.json", manifest(simmer::backup::VERSION + 1).as_bytes()), ("recipes/cake.cook", cake)]);
    let e = stage(&fx.svc, "new.zip", &newer).await.unwrap_err();
    assert!(e.to_string().contains("Update this server first"), "{e}");

    // a version 2 archive through `simmer import` (an operator): the part is taken
    let part = user_state::export_parts(pool, false, true).await.unwrap();
    wipe(pool).await;
    let v2 = zip_of(&[("simmer-backup.json", manifest(2).as_bytes()), ("recipes/cake.cook", cake), ("shopping/user-state.json", part.to_string().as_bytes())]);
    std::fs::write(&file, &v2).unwrap();
    let dry = fx.svc.import_file(&file, BackupImportRequest::default(), true).await.unwrap();
    assert_eq!(dry.shopping.status, "available");
    assert_eq!(count(pool, "list", "").await, 0, "a dry run changes nothing");
    let r = fx.svc.import_file(&file, BackupImportRequest::default(), false).await.unwrap();
    assert_eq!(r.shopping.status, "imported", "{:?}", r.shopping);
    assert_same(&exported(pool).await, &bumped(&before, 1));
    // a shopping part that does not read fails the part and says why; the recipes stay
    let broken = zip_of(&[("simmer-backup.json", manifest(2).as_bytes()), ("recipes/pie.cook", b"---\ntitle: Pie\n---\n\nBake.\n"), ("shopping/user-state.json", br#"{"format": "recipe-server-user-state", "version": 4, "shopping": {"items": [{"id": "nope"}]}}"#)]);
    std::fs::write(&file, &broken).unwrap();
    let r = fx.svc.import_file(&file, BackupImportRequest::default(), false).await.unwrap();
    assert_eq!((r.summary.added, r.shopping.status), (1, "failed"));
    assert!(r.shopping.error.as_deref().unwrap_or_default().contains("shopping.items[0].id"), "{:?}", r.shopping);
}

// ----- the commands -----------------------------------------------------------------------------

fn cli(fx: &Fx, args: &[&str]) -> std::process::Output {
    let url = std::env::var("TEST_DATABASE_URL").unwrap();
    std::process::Command::new(env!("CARGO_BIN_EXE_simmer"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", fx.tmp.path())
        .env("SIMMER_DATA_DIR", fx.tmp.path().join("data"))
        .env("SIMMER_DATABASE_URL", url)
        .env("SIMMER_REPO_URL", format!("file://{}", fx.bare.display()))
        .env("SIMMER_REPO_DIR", &fx.clone)
        .env("RUST_LOG", "warn")
        .output()
        .unwrap()
}

#[tokio::test]
async fn the_commands_carry_the_shopping_lists() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    user_state::import(pool, &doc_of(shopping())).await.unwrap();
    let before = exported(pool).await;
    let out = cli(&fx, &["export-user-state"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["version"], user_state::EXPORT_VERSION_WITHOUT_PLAN);
    assert_same(&doc["shopping"], &before);
    let file = fx.tmp.path().join("user-state.json");
    std::fs::write(&file, &out.stdout).unwrap();
    wipe(pool).await;
    let out = cli(&fx, &["import-user-state", file.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((r["shopping"]["tables"]["items"]["inserted"].as_u64(), r["shopping"]["skipped"].as_u64()), (Some(4), Some(0)), "{r}");
    assert_same(&exported(pool).await, &bumped(&before, 1));
    // the archive of `export-backup` has the part when there are lists
    let archive = fx.tmp.path().join("b.zip");
    let out = cli(&fx, &["export-backup", archive.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let m: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((m["version"].as_u64(), m["shopping"].as_bool()), (Some(2), Some(true)), "{m}");
    let _: Map<String, Value> = serde_json::from_slice(&zip_entry(&std::fs::read(&archive).unwrap(), "shopping/user-state.json")).unwrap();
}
