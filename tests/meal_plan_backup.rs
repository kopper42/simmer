//! The meal plan in the backup (docs/BACKUP.md, "The meal plan part"; docs/MEAL_PLAN.md,
//! section 8): the `meal_plan` of `export-user-state` / `import-user-state`, the plan part of
//! the archive and the plan's values of the shopping part (`plan_day`, `plan_factor`, the
//! declined entries), on both backends. A round trip carries the plan with its ids; a file
//! without plan data keeps the version numbers of the release before; older documents and
//! archives leave the plan alone and newer ones are refused; the merge keeps ids, replaces by
//! id, restores a removed entry, sets leftovers in a second pass and empties a leftovers link
//! whose meal is nowhere; over HTTP the part follows `meal_plan_read` and `meal_plan_write`.
//!
//! Needs TEST_DATABASE_URL (skips without it). The tests share the database, so each holds
//! `DB_LOCK` and starts by emptying the plan and the shopping tables.

mod common;

use std::io::Write;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{session, Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::access::{Group, Level};
use simmer::config::Config;
use simmer::db::meal_plan_export as mx;
use simmer::db::shopping_export as sx;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::meal_plan::EntryCreate;
use simmer::service::{AppService, BackupImportRequest};
use simmer::user_state;
use tower::ServiceExt;

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @leeks{3}.\n";
const BREAD: &str = "---\ntitle: Flat bread\n---\n\nMix @flour{500%g} and @water{300%ml}.\n";

macro_rules! fixture {
    ($tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("leek-soup.cook", SOUP), ("flat-bread.cook", BREAD)], $tweak).await {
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
        fixture!(|c: &mut Config| c.meal_plan.enabled = true)
    };
}

fn t(pool: &Pool, name: &str) -> String {
    pool.pick(&format!("user_state.{name}"), &format!("user_state_{name}")).to_string()
}

/// The plan's entries and every shopping table emptied, children first.
async fn wipe(pool: &Pool) {
    let names = [
        "shopping_outbox",
        "shopping_outbox_cursor",
        "shopping_list_write",
        "shopping_item_history",
        "shopping_sync_link",
        "shopping_list_destination",
        "shopping_item_source",
        "shopping_item",
        "shopping_list_recipe",
        "shopping_list_plan_declined",
        "shopping_list",
        "shopping_aisle",
        "shopping_store",
        "shopping_staple",
        "shopping_food_aisle",
        "shopping_food_conversion",
        "shopping_density_confirmed",
        "shopping_setting",
        "meal_plan_entry",
    ];
    let tables: Vec<String> = names.iter().map(|n| t(pool, n)).collect();
    let refs: Vec<&str> = tables.iter().map(String::as_str).collect();
    testing::truncate(pool, &refs, "CASCADE").await;
}

async fn change(pool: &Pool) -> i64 {
    simmer::db::meal_plan::change_on_pool(pool).await.unwrap()
}

/// The entries as the document writes them.
async fn plan(pool: &Pool) -> Value {
    user_state::export_meal_plan(pool).await.unwrap()["entries"].clone()
}

/// The entries as a document of version 5 holds them: without `done_at` (which must be empty).
fn v5(mut entries: Value) -> Value {
    for e in entries.as_array_mut().unwrap() {
        assert!(e.as_object_mut().unwrap().remove("done_at").is_some_and(|v| v.is_null()), "{e}");
    }
    entries
}

fn entry<'a>(entries: &'a Value, id: &str) -> &'a Value {
    entries.as_array().unwrap().iter().find(|e| e["id"] == id).unwrap_or_else(|| panic!("no entry {id} in {entries}"))
}

async fn removed(pool: &Pool, id: &str) -> bool {
    testing::int(pool, &format!("SELECT count(*) FROM {} WHERE id = {} AND removed_at IS NOT NULL", t(pool, "meal_plan_entry"), pool.pick("$1::uuid", "$1")), &[id]).await == 1
}

/// Make an entry through the service; its id.
async fn add(svc: &AppService, req: EntryCreate) -> String {
    let r = svc.meal_plan_create(&req, None).await.unwrap();
    r["entry"]["id"].as_str().unwrap().to_string()
}

const T1: &str = "2026-12-01T10:00:00.000000+00:00";
const T2: &str = "2026-12-02T11:30:00.250000+00:00";
const LIST: &str = "7b000000-0000-4000-8000-000000000001";
const LR: &str = "7c000000-0000-4000-8000-000000000001";

/// A row of `t` with every column: the ones not given are null (false for a boolean).
fn row(t: &sx::Table, given: Value) -> Value {
    let mut m = given.as_object().cloned().unwrap_or_default();
    for (c, k) in t.cols {
        m.entry(c.to_string()).or_insert(if *k == sx::Kind::Bool { Value::Bool(false) } else { Value::Null });
    }
    Value::Object(m)
}

/// A plan entry of a file.
fn plan_row(id: &str, day: &str, kind: &str, extra: Value) -> Value {
    let mut r = json!({ "id": id, "day": day, "position": 1.0, "kind": kind, "recipe_id": "", "recipe_title": "", "scale_factor": 1.0, "note": "", "added_by": "file", "added_at": T1, "updated_at": T2, "revision": 1 });
    for (k, v) in extra.as_object().unwrap() {
        r[k] = v.clone();
    }
    row(&mx::ENTRIES, r)
}

/// A shopping object with one list whose recipe came from the plan entry `entry`, and the
/// entry declined on it (`with_plan`); without `with_plan`, the same recipe as one added by hand.
fn shopping(entry: &str, with_plan: bool) -> Value {
    let mut lr = json!({ "id": LR, "list_id": LIST, "recipe_id": "r", "recipe_title": "Leek soup", "recipe_revision": "abc", "servings": 6.0, "base_servings": 4.0, "scale_factor": 1.5, "added_by": "alice", "added_at": T1 });
    let mut s = json!({
        "lists": [row(&sx::LISTS, json!({ "id": LIST, "name": "Groceries", "is_default": true, "created_at": T1, "updated_at": T1, "created_by": "alice", "revision": 3 }))],
    });
    if with_plan {
        lr["plan_entry_id"] = json!(entry);
        lr["plan_day"] = json!("2026-12-21");
        lr["plan_factor"] = json!(1.5);
        s["plan_declined"] = json!([row(&sx::PLAN_DECLINED, json!({ "list_id": LIST, "plan_entry_id": "7d000000-0000-4000-8000-000000000009", "why": "emptied", "at": T2 }))]);
        s["list_recipes"] = json!([row(&sx::LIST_RECIPES, lr)]);
    } else {
        let mut r = row(&sx::LIST_RECIPES, lr);
        for c in sx::PLAN_COLUMNS {
            r.as_object_mut().unwrap().remove(*c);
        }
        s["list_recipes"] = json!([r]);
    }
    s
}

fn doc(version: u64, parts: Value) -> Value {
    let mut d = json!({ "format": user_state::EXPORT_FORMAT, "version": version, "exported_at": T1 });
    for (k, v) in parts.as_object().unwrap() {
        d[k] = v.clone();
    }
    d
}

/// The `(list_recipes, plan_declined)` of the shopping tables as exported.
async fn plan_values(pool: &Pool) -> (Value, Value) {
    let s = user_state::export(pool).await.unwrap()["shopping"].clone();
    (s["list_recipes"].clone(), s["plan_declined"].clone())
}

// ----- archives ---------------------------------------------------------------------------------

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut v: Vec<String> = z.file_names().map(|n| n.unwrap().to_string()).collect();
    v.sort();
    v
}

fn zip_json(bytes: &[u8], name: &str) -> Value {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut e = z.by_name(name).unwrap();
    let mut out = vec![];
    std::io::Read::read_to_end(&mut e, &mut out).unwrap();
    serde_json::from_slice(&out).unwrap()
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

async fn archive(svc: &AppService, lists: bool, plan: bool) -> Vec<u8> {
    svc.export_backup_with(std::io::Cursor::new(Vec::new()), false, lists, plan).await.unwrap().1.into_inner()
}

/// `simmer import` of these bytes.
async fn import_bytes(fx: &Fx, bytes: &[u8]) -> simmer::service::BackupImportReport {
    let file = fx.tmp.path().join("in.zip");
    std::fs::write(&file, bytes).unwrap();
    fx.svc.import_file(&file, BackupImportRequest::default(), false).await.unwrap()
}

fn manifest(version: u64) -> String {
    json!({ "format": "simmer-backup", "version": version, "created_at": "2026-12-01T00:00:00Z", "simmer_version": "0.1.0", "counts": { "recipes": 1, "pictures": 0, "definitions": 0 }, "accounts": false, "shopping": false }).to_string()
}

// ----- the tests ----------------------------------------------------------------------------------

#[tokio::test]
async fn a_round_trip_carries_the_plan_with_its_ids() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let soup = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-21".into())), recipe: Some("leek-soup".into()), servings: Some(6.0), ..Default::default() }).await;
    let bread = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-22".into())), recipe: Some("flat-bread".into()), factor: Some(2.0), ..Default::default() }).await;
    let left = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-22".into())), leftover_of: Some(soup.clone()), ..Default::default() }).await;
    let note = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-23".into())), note: Some("Eating out".into()), ..Default::default() }).await;
    let gone = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-23".into())), note: Some("Removed".into()), ..Default::default() }).await;
    fx.svc.meal_plan_remove(&gone, None).await.unwrap();
    // a list built from the plan: its recipe's day and factor, and an entry it declined
    user_state::import(pool, &doc(user_state::EXPORT_VERSION, json!({ "shopping": shopping(&soup, true) }))).await.unwrap();

    let d = user_state::export(pool).await.unwrap();
    assert_eq!(d["version"], user_state::EXPORT_VERSION_WITHOUT_SHELF);
    let entries = d["meal_plan"]["entries"].clone();
    assert_eq!(entries.as_array().unwrap().len(), 4, "a removed entry is not exported: {entries}");
    let cols: Vec<&str> = entry(&entries, &soup).as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(cols.len(), mx::ENTRIES_V5.cols.len(), "version 5: no done_at");
    assert!(!cols.contains(&"removed_at"));
    let s = entry(&entries, &soup);
    assert_eq!((s["day"].as_str(), s["kind"].as_str(), s["servings"].as_f64(), s["base_servings"].as_f64(), s["scale_factor"].as_f64()), (Some("2026-12-21"), Some("recipe"), Some(6.0), Some(4.0), Some(1.5)));
    assert_eq!((entry(&entries, &bread)["scale_factor"].as_f64(), entry(&entries, &bread)["servings"].as_f64()), (Some(2.0), None));
    assert_eq!(entry(&entries, &left)["leftover_of"], soup.as_str());
    assert_eq!((entry(&entries, &note)["note"].as_str(), entry(&entries, &note)["recipe_id"].as_str(), entry(&entries, &note)["meal"].as_str()), (Some("Eating out"), Some(""), None));
    let lr = &d["shopping"]["list_recipes"][0];
    assert_eq!((lr["plan_entry_id"].as_str(), lr["plan_day"].as_str(), lr["plan_factor"].as_f64()), (Some(soup.as_str()), Some("2026-12-21"), Some(1.5)));
    assert_eq!((d["shopping"]["plan_declined"][0]["why"].as_str(), d["shopping"]["plan_declined"].as_array().unwrap().len()), (Some("emptied"), 1));

    // into an empty database: the same entries with the same ids, and the plan's values on the list
    let (want_lr, want_declined) = plan_values(pool).await;
    wipe(pool).await;
    let before = change(pool).await;
    let r = user_state::import(pool, &d).await.unwrap();
    let p = r.meal_plan.clone().unwrap();
    assert_eq!((p.entries.in_file, p.entries.inserted, p.entries.replaced, p.references_cleared), (4, 4, 0, 0), "{p:?}");
    assert_eq!(p.change, before + 1);
    assert_eq!(change(pool).await, before + 1, "open pages read again");
    assert_eq!(v5(plan(pool).await), entries);
    assert_eq!(plan_values(pool).await, (want_lr.clone(), want_declined.clone()));
    assert_eq!(r.shopping.unwrap().tables["plan_declined"].inserted, 1);

    // the archive: the plan as a part of its own, version 3
    let bytes = archive(&fx.svc, true, true).await;
    assert_eq!(zip_names(&bytes), ["meal-plan/user-state.json", "recipes/flat-bread.cook", "recipes/leek-soup.cook", "shopping/user-state.json", "simmer-backup.json"]);
    let m = zip_json(&bytes, "simmer-backup.json");
    assert_eq!((m["version"].as_u64(), m["meal_plan"].as_bool(), m["shopping"].as_bool()), (Some(simmer::backup::VERSION_WITHOUT_SHELF), Some(true), Some(true)), "{m}");
    let part = zip_json(&bytes, "meal-plan/user-state.json");
    assert_eq!((part["version"].as_u64(), part.get("shopping"), part.get("accounts")), (Some(user_state::EXPORT_VERSION_WITHOUT_SHELF), None, None));
    assert_eq!(part["meal_plan"]["entries"], entries);
    assert_eq!(zip_json(&bytes, "shopping/user-state.json")["version"], user_state::EXPORT_VERSION_WITHOUT_SHELF, "the shopping part has the plan's values");
    wipe(pool).await;
    let r = import_bytes(&fx, &bytes).await;
    assert_eq!((r.meal_plan.present, r.meal_plan.status, r.can.meal_plan), (true, "imported", true), "{:?}", r.meal_plan);
    assert_eq!(r.meal_plan.report.as_ref().unwrap()["entries"]["inserted"], 4);
    assert_eq!(v5(plan(pool).await), entries);
    assert_eq!(plan_values(pool).await, (want_lr, want_declined));

    // a chosen recipe never carries the plan
    let (m, sel) = fx.svc.export_selection(std::io::Cursor::new(Vec::new()), &["leek-soup".to_string()]).await.unwrap();
    assert_eq!((m.version, m.meal_plan), (simmer::backup::VERSION_WITHOUT_PLAN, false));
    assert_eq!(zip_names(&sel.into_inner()), ["recipes/leek-soup.cook", "simmer-backup.json"]);
}

#[tokio::test]
async fn without_plan_data_the_old_version_numbers_are_written() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    // a list without plan values: a version 4 document without the keys of version 5
    user_state::import(pool, &doc(user_state::EXPORT_VERSION, json!({ "shopping": shopping("", false) }))).await.unwrap();
    let d = user_state::export(pool).await.unwrap();
    assert_eq!((d["version"].as_u64(), d.get("meal_plan")), (Some(user_state::EXPORT_VERSION_WITHOUT_PLAN), None));
    assert!(d["shopping"].get("plan_declined").is_none(), "{}", d["shopping"]);
    assert!(d["shopping"]["list_recipes"][0].get("plan_day").is_none() && d["shopping"]["list_recipes"][0].get("plan_factor").is_none());
    let bytes = archive(&fx.svc, true, true).await;
    let m = zip_json(&bytes, "simmer-backup.json");
    assert_eq!((m["version"].as_u64(), m.get("meal_plan")), (Some(simmer::backup::VERSION_WITHOUT_PLAN), None), "{m}");
    assert!(!zip_names(&bytes).iter().any(|n| n.starts_with("meal-plan")));
    assert_eq!(zip_json(&bytes, "shopping/user-state.json")["version"], user_state::EXPORT_VERSION_WITHOUT_PLAN);

    // a plan the exporter may not see is left out, and the archive keeps the old number
    add(&fx.svc, EntryCreate { day: Some(Some("2026-12-21".into())), note: Some("Out".into()), ..Default::default() }).await;
    let m = zip_json(&archive(&fx.svc, true, false).await, "simmer-backup.json");
    assert_eq!(m["version"], simmer::backup::VERSION_WITHOUT_PLAN);
    // the plan alone makes it version 3; so does a shopping part with plan values alone
    assert_eq!(zip_json(&archive(&fx.svc, false, true).await, "simmer-backup.json")["version"], simmer::backup::VERSION_WITHOUT_SHELF);
    wipe(pool).await;
    user_state::import(pool, &doc(user_state::EXPORT_VERSION, json!({ "shopping": shopping("7d000000-0000-4000-8000-000000000001", true) }))).await.unwrap();
    let bytes = archive(&fx.svc, true, true).await;
    let m = zip_json(&bytes, "simmer-backup.json");
    assert_eq!((m["version"].as_u64(), m.get("meal_plan")), (Some(simmer::backup::VERSION_WITHOUT_SHELF), None), "{m}");
    // switched off, the plan is backed up all the same
    let off = fx.service_with({
        let mut c = fx.cfg.clone();
        c.meal_plan.enabled = false;
        c
    });
    add(&fx.svc, EntryCreate { day: Some(Some("2026-12-21".into())), note: Some("Out".into()), ..Default::default() }).await;
    let (m, _) = off.export_backup(std::io::Cursor::new(Vec::new()), false).await.unwrap();
    assert!(m.meal_plan);
}

#[tokio::test]
async fn older_documents_and_archives_leave_the_plan_alone_and_newer_are_refused() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let soup = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-21".into())), recipe: Some("leek-soup".into()), ..Default::default() }).await;
    user_state::import(pool, &doc(user_state::EXPORT_VERSION, json!({ "shopping": shopping(&soup, true) }))).await.unwrap();
    let (entries, values, at) = (plan(pool).await, plan_values(pool).await, change(pool).await);

    // version 4: its `meal_plan`, `plan_day`, `plan_factor` and `plan_declined` are not read; the
    // recipe entry it replaces keeps the plan's values
    let mut old = shopping(&soup, true);
    old["list_recipes"][0]["recipe_title"] = json!("Leek soup, renamed");
    old["list_recipes"][0]["plan_day"] = json!("2027-01-01");
    old["list_recipes"][0]["plan_factor"] = json!(9.0);
    old["plan_declined"][0]["why"] = json!("removed");
    let other = plan_row("7d000000-0000-4000-8000-0000000000aa", "2026-12-24", "note", json!({ "note": "From an old file" }));
    let r = user_state::import(pool, &doc(4, json!({ "shopping": old, "meal_plan": { "entries": [other] } }))).await.unwrap();
    assert!(r.meal_plan.is_none());
    assert_eq!(r.shopping.as_ref().unwrap().tables["plan_declined"].in_file, 0);
    assert_eq!(plan(pool).await, entries);
    assert_eq!(change(pool).await, at);
    let (lr, declined) = plan_values(pool).await;
    assert_eq!((lr[0]["recipe_title"].as_str(), lr[0]["plan_day"].as_str(), lr[0]["plan_factor"].as_f64()), (Some("Leek soup, renamed"), Some("2026-12-21"), Some(1.5)), "{lr}");
    assert_eq!(declined, values.1);
    // what the report of a version 4 document says has no `meal_plan`
    assert!(serde_json::to_value(&r).unwrap().get("meal_plan").is_none());
    for v in [1, 3] {
        let r = user_state::import(pool, &doc(v, json!({ "accounts": [], "meal_plan": { "entries": [] } }))).await.unwrap();
        assert!(r.meal_plan.is_none());
    }

    // an archive of version 2 with a shopping part of version 4
    let part = doc(4, json!({ "shopping": shopping(&soup, false) }));
    let v2 = zip_of(&[("simmer-backup.json", manifest(2).as_bytes()), ("recipes/cake.cook", b"---\ntitle: Cake\n---\n\nBake @eggs{3}.\n"), ("shopping/user-state.json", part.to_string().as_bytes())]);
    let r = import_bytes(&fx, &v2).await;
    assert_eq!((r.summary.added, r.shopping.status, r.meal_plan.status, r.can.meal_plan), (1, "imported", "absent", false));
    assert_eq!(plan(pool).await, entries);
    assert_eq!(change(pool).await, at);
    assert_eq!(plan_values(pool).await.0[0]["plan_day"], "2026-12-21", "a version 4 shopping part leaves the plan's values as stored");

    // newer than this server knows: refused, nothing written
    let newer = doc(user_state::EXPORT_VERSION + 1, json!({ "meal_plan": { "entries": [plan_row("7d000000-0000-4000-8000-0000000000ab", "2026-12-24", "note", json!({}))] } }));
    assert_eq!(user_state::import(pool, &newer).await.unwrap_err().code(), "bad_request");
    let file = fx.tmp.path().join("new.zip");
    std::fs::write(&file, zip_of(&[("simmer-backup.json", manifest(simmer::backup::VERSION + 1).as_bytes()), ("recipes/pie.cook", b"---\ntitle: Pie\n---\n\nBake.\n")])).unwrap();
    let e = fx.svc.import_file(&file, BackupImportRequest::default(), false).await.unwrap_err();
    assert!(e.to_string().contains("Update this server first"), "{e}");
    assert_eq!(plan(pool).await, entries);
}

#[tokio::test]
async fn the_merge_keeps_ids_replaces_by_id_and_sets_leftovers_last() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let meal = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-21".into())), recipe: Some("leek-soup".into()), servings: Some(4.0), ..Default::default() }).await;
    let stored_left = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-22".into())), leftover_of: Some(meal.clone()), ..Default::default() }).await;
    let only_here = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-23".into())), note: Some("Only in the database".into()), ..Default::default() }).await;
    let was_removed = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-24".into())), note: Some("Removed here".into()), ..Default::default() }).await;
    // three writes raise the meal's revision to 4
    for s in [5.0, 6.0, 8.0] {
        fx.svc.meal_plan_update(&meal, &simmer::service::meal_plan::EntryUpdate { servings: Some(s), ..Default::default() }, None).await.unwrap();
    }
    fx.svc.meal_plan_remove(&was_removed, None).await.unwrap();
    let stored = plan(pool).await;
    let at = change(pool).await;
    let (new_left, later_meal, later_left, lost_left) =
        ("7d000000-0000-4000-8000-000000000001", "7d000000-0000-4000-8000-000000000003", "7d000000-0000-4000-8000-000000000002", "7d000000-0000-4000-8000-000000000004");
    let nowhere = "7d000000-0000-4000-8000-0000000000ff";
    let entries = json!([
        // the meal, changed elsewhere, at revision 2
        plan_row(&meal, "2026-12-21", "recipe", json!({ "recipe_id": "r", "recipe_title": "Leek soup", "servings": 2.0, "base_servings": 4.0, "scale_factor": 0.5, "revision": 2 })),
        // the removed one, with a later revision: it is there again
        plan_row(&was_removed, "2026-12-24", "note", json!({ "note": "Kept there", "revision": 9 })),
        // leftovers of a meal only the database has
        plan_row(new_left, "2026-12-22", "leftover", json!({ "recipe_id": "r", "recipe_title": "Leek soup", "leftover_of": meal })),
        // leftovers whose meal comes later in the file
        plan_row(later_left, "2026-12-26", "leftover", json!({ "recipe_id": "b", "recipe_title": "Flat bread", "leftover_of": later_meal })),
        plan_row(later_meal, "2026-12-25", "recipe", json!({ "recipe_id": "b", "recipe_title": "Flat bread", "scale_factor": 2.0, "meal": "dinner", "revision": 3 })),
        // leftovers whose meal is in neither the file nor the database
        plan_row(lost_left, "2026-12-27", "leftover", json!({ "recipe_id": "x", "recipe_title": "Stew", "leftover_of": nowhere })),
    ]);
    let r = user_state::import(pool, &doc(user_state::EXPORT_VERSION, json!({ "meal_plan": { "entries": entries } }))).await.unwrap();
    let p = r.meal_plan.unwrap();
    assert_eq!((p.entries.in_file, p.entries.inserted, p.entries.replaced, p.entries.skipped, p.references_cleared), (6, 4, 2, 0, 1), "{p:?}");
    assert_eq!((p.change, change(pool).await), (at + 1, at + 1), "one raise of the counter");

    let now = plan(pool).await;
    assert_eq!(now.as_array().unwrap().len(), 8);
    // the file's row wins, with a revision above both
    let m = entry(&now, &meal);
    assert_eq!((m["servings"].as_f64(), m["scale_factor"].as_f64(), m["revision"].as_i64(), m["added_by"].as_str()), (Some(2.0), Some(0.5), Some(5), Some("file")), "{m}");
    assert_eq!(entry(&stored, &meal)["revision"], 4);
    let w = entry(&now, &was_removed);
    assert_eq!((w["note"].as_str(), w["revision"].as_i64()), (Some("Kept there"), Some(10)));
    assert!(!removed(pool, &was_removed).await, "a removed entry the file has is there again");
    // what only the database has stays as it was
    assert_eq!(entry(&now, &only_here), entry(&stored, &only_here));
    assert_eq!(entry(&now, &stored_left), entry(&stored, &stored_left));
    // leftovers: set after every entry is written; a meal in neither place empties the link
    assert_eq!(entry(&now, new_left)["leftover_of"], meal.as_str());
    assert_eq!(entry(&now, later_left)["leftover_of"], later_meal);
    assert_eq!((entry(&now, lost_left)["leftover_of"].as_str(), entry(&now, lost_left)["recipe_title"].as_str()), (None, Some("Stew")));
    assert_eq!((entry(&now, later_meal)["meal"].as_str(), entry(&now, later_meal)["revision"].as_i64()), (Some("dinner"), Some(3)), "a new entry keeps the file's revision");
    // the page's own read sees them
    let range = fx.svc.meal_plan_range(Some("2026-12-21"), Some("2026-12-27")).await.unwrap();
    assert_eq!(range["change"], at + 1);

    // all or nothing: a row the checks refuse writes nothing, of the plan or the lists
    let before = (plan(pool).await, change(pool).await);
    let bad = doc(user_state::EXPORT_VERSION, json!({
        "shopping": shopping(&meal, true),
        "meal_plan": { "entries": [plan_row("7d000000-0000-4000-8000-000000000005", "2026-12-28", "snack", json!({}))] },
    }));
    let e = user_state::import(pool, &bad).await.unwrap_err();
    assert!(e.to_string().contains("meal_plan.entries[0].kind"), "{e}");
    assert_eq!((plan(pool).await, change(pool).await), before);
    assert_eq!(testing::int(pool, &format!("SELECT count(*) FROM {}", t(pool, "shopping_list")), &[]).await, 0);
    // the same id twice
    let twice = doc(user_state::EXPORT_VERSION, json!({ "meal_plan": { "entries": [plan_row(new_left, "2026-12-22", "note", json!({})), plan_row(new_left, "2026-12-23", "note", json!({}))] } }));
    assert!(user_state::import(pool, &twice).await.unwrap_err().to_string().contains("meal_plan.entries[1]"));
}

// ----- over HTTP ----------------------------------------------------------------------------------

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

    async fn upload(&self, bytes: &[u8]) -> (StatusCode, Value) {
        let boundary = "simmer-test-boundary-p1an";
        let mut body = vec![];
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"backup.zip\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let (s, b) = self.send("POST", "/api/backup/import", &format!("multipart/form-data; boundary={boundary}"), body).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    /// Upload and apply with the preview's token: the preview and the result.
    async fn import(&self, bytes: &[u8]) -> (Value, Value) {
        let (s, p) = self.upload(bytes).await;
        assert_eq!(s, StatusCode::CREATED, "{p}");
        let body = json!({ "preview_token": p["preview_token"] }).to_string().into_bytes();
        let (s, r) = self.send("POST", &format!("/api/backup/import/{}", p["upload"]["id"].as_str().unwrap()), "application/json", body).await;
        let r: Value = serde_json::from_slice(&r).unwrap();
        assert_eq!(s, StatusCode::OK, "{r}");
        (p, r)
    }
}

#[tokio::test]
async fn the_part_follows_meal_plan_read_and_meal_plan_write() {
    // the switch is off: the plan is kept, and backed up, all the same
    let (fx, _g) = fixture!(|c: &mut Config| {
        c.meal_plan.enabled = false;
        c.access = c.access.clone().with(Group::MealPlanRead, Level::Admin).with(Group::MealPlanWrite, Level::Admin);
    });
    let pool = &fx.svc.pool;
    let file = doc(user_state::EXPORT_VERSION, json!({ "meal_plan": { "entries": [plan_row("7d000000-0000-4000-8000-000000000001", "2026-12-21", "note", json!({ "note": "Pizza" }))] } }));
    user_state::import(pool, &file).await.unwrap();
    let stored = plan(pool).await;
    let user = web(&fx.svc, "tester", false);
    let admin = web(&fx.svc, "boss", true);

    // export: no plan part for someone who may not see the plan
    let (s, plain) = user.send("GET", "/api/backup/export", "application/json", vec![]).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(zip_names(&plain), ["recipes/flat-bread.cook", "recipes/leek-soup.cook", "simmer-backup.json"]);
    assert_eq!(zip_json(&plain, "simmer-backup.json")["version"], simmer::backup::VERSION_WITHOUT_PLAN);
    let (_, all) = admin.send("GET", "/api/backup/export", "application/json", vec![]).await;
    assert!(zip_names(&all).contains(&"meal-plan/user-state.json".to_string()), "{:?}", zip_names(&all));
    // a plan without a shelf entry or a tick is written as user-state version 5, without done_at
    assert_eq!(zip_json(&all, "meal-plan/user-state.json")["meal_plan"]["entries"], v5(stored.clone()));

    // import without meal_plan_write: the recipes go in, the plan is skipped and the report says so
    wipe(pool).await;
    let (p, r) = user.import(&all).await;
    assert_eq!((p["meal_plan"]["present"].as_bool(), p["meal_plan"]["status"].as_str(), p["can"]["meal_plan"].as_bool()), (Some(true), Some("not_allowed"), Some(false)), "{p}");
    assert_eq!((r["meal_plan"]["status"].as_str(), r["shopping"]["status"].as_str()), (Some("not_allowed"), Some("absent")), "{r}");
    assert_eq!(plan(pool).await, json!([]));
    // with it: available in the preview (nothing written), taken when applied
    let (s, p) = admin.upload(&all).await;
    assert_eq!((s, p["meal_plan"]["status"].as_str(), p["can"]["meal_plan"].as_bool()), (StatusCode::CREATED, Some("available"), Some(true)), "{p}");
    assert_eq!(plan(pool).await, json!([]));
    let (_, r) = admin.import(&all).await;
    assert_eq!((r["meal_plan"]["status"].as_str(), r["meal_plan"]["report"]["entries"]["inserted"].as_u64()), (Some("imported"), Some(1)), "{r}");
    assert_eq!(plan(pool).await, stored);
    // a plan part that does not read fails the part and says why; the recipes stay
    let broken = zip_of(&[
        ("simmer-backup.json", manifest(3).as_bytes()),
        ("recipes/pie.cook", b"---\ntitle: Pie\n---\n\nBake.\n"),
        ("meal-plan/user-state.json", br#"{"format": "recipe-server-user-state", "version": 5, "meal_plan": {"entries": [{"id": "nope"}]}}"#),
    ]);
    let (_, r) = admin.import(&broken).await;
    assert_eq!((r["summary"]["added"].as_u64(), r["meal_plan"]["status"].as_str()), (Some(1), Some("failed")), "{r}");
    assert!(r["meal_plan"]["error"].as_str().unwrap_or_default().contains("meal_plan.entries[0].id"), "{r}");
    assert_eq!(plan(pool).await, stored);
}

// ----- the shelf and the tick (docs/MEAL_PLAN.md section 14.9) -----------------------------------

#[tokio::test]
async fn the_shelf_and_the_tick_make_version_six_and_come_back() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let shelf = add(&fx.svc, EntryCreate { day: Some(None), recipe: Some("leek-soup".into()), ..Default::default() }).await;
    let d = user_state::export(pool).await.unwrap();
    assert_eq!(d["version"], user_state::EXPORT_VERSION, "a shelf entry: version 6");
    assert!(entry(&d["meal_plan"]["entries"], &shelf)["day"].is_null());
    let m = zip_json(&archive(&fx.svc, false, true).await, "simmer-backup.json");
    assert_eq!(m["version"], simmer::backup::VERSION, "the archive: version 4");

    // a tick alone makes version 6 too, and it is carried
    wipe(pool).await;
    let bread = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-21".into())), recipe: Some("flat-bread".into()), ..Default::default() }).await;
    fx.svc
        .meal_plan_update(&bread, &simmer::service::meal_plan::EntryUpdate { done: Some(true), ..Default::default() }, None)
        .await
        .unwrap();
    let d = user_state::export(pool).await.unwrap();
    assert_eq!(d["version"], user_state::EXPORT_VERSION);
    let done = entry(&d["meal_plan"]["entries"], &bread)["done_at"].clone();
    assert!(done.is_string(), "{d}");
    let bytes = archive(&fx.svc, false, true).await;
    assert_eq!(zip_json(&bytes, "simmer-backup.json")["version"], simmer::backup::VERSION);
    wipe(pool).await;
    let r = import_bytes(&fx, &bytes).await;
    assert_eq!(r.meal_plan.status, "imported", "{:?}", r.meal_plan);
    let now = plan(pool).await;
    assert_eq!(entry(&now, &bread)["done_at"], done, "the tick comes back with its time");

    // a list recipe built from the shelf (a plan entry and no day) is said by version 5 as well:
    // an older release wrote such rows too
    wipe(pool).await;
    let mut s = shopping("7d000000-0000-4000-8000-000000000001", true);
    s["list_recipes"][0]["plan_day"] = Value::Null;
    user_state::import(pool, &doc(user_state::EXPORT_VERSION, json!({ "shopping": s }))).await.unwrap();
    let d = user_state::export_parts(pool, false, true).await.unwrap();
    assert_eq!(d["version"], user_state::EXPORT_VERSION_WITHOUT_SHELF);
    assert_eq!(zip_json(&archive(&fx.svc, true, false).await, "simmer-backup.json")["version"], simmer::backup::VERSION_WITHOUT_SHELF);
}

#[tokio::test]
async fn an_import_keeps_the_states_of_an_entry() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let id = |n: u32| format!("7d000000-0000-4000-8000-{n:012}");
    let file = |rows: Vec<Value>| doc(user_state::EXPORT_VERSION, json!({ "meal_plan": { "entries": rows } }));
    let recipe = json!({ "recipe_id": "r", "recipe_title": "Soup" });
    let null_day = |n: u32, kind: &str, extra: Value| {
        let mut r = plan_row(&id(n), "2026-12-21", kind, extra);
        r["day"] = Value::Null;
        r
    };
    for (rows, needle) in [
        (vec![null_day(1, "note", json!({ "note": "Out" }))], "only a recipe entry can be on the shelf"),
        (vec![null_day(1, "recipe", json!({ "recipe_id": "r", "done_at": T1 }))], "cannot be ticked"),
        (vec![plan_row(&id(1), "2026-12-21", "note", json!({ "note": "Out", "done_at": T1 }))], "a note cannot be ticked"),
        (vec![null_day(1, "recipe", recipe.clone()), plan_row(&id(2), "2026-12-22", "leftover", json!({ "leftover_of": id(1) }))], "on the shelf"),
        ((1..=41).map(|n| null_day(n, "recipe", recipe.clone())).collect(), "the shelf holds at most 40"),
    ] {
        let e = user_state::import(pool, &file(rows)).await.unwrap_err();
        assert!(e.to_string().contains(needle), "{needle}: {e}");
        assert_eq!(plan(pool).await, json!([]), "nothing written");
    }
    // two imports that each fit, but not together: the second is refused after the merge
    user_state::import(pool, &file((1..=30).map(|n| null_day(n, "recipe", recipe.clone())).collect())).await.unwrap();
    let e = user_state::import(pool, &file((31..=50).map(|n| null_day(n, "recipe", recipe.clone())).collect())).await.unwrap_err();
    assert!(e.to_string().contains("shelf"), "{e}");
    assert_eq!(plan(pool).await.as_array().unwrap().len(), 30);
    // a stored leftovers entry whose meal the file sends to the shelf is refused
    wipe(pool).await;
    let meal = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-21".into())), recipe: Some("leek-soup".into()), ..Default::default() }).await;
    add(&fx.svc, EntryCreate { day: Some(Some("2026-12-22".into())), leftover_of: Some(meal.clone()), ..Default::default() }).await;
    let mut r = plan_row(&meal, "2026-12-21", "recipe", recipe.clone());
    r["day"] = Value::Null;
    let e = user_state::import(pool, &file(vec![r])).await.unwrap_err();
    assert!(e.to_string().contains("leftovers"), "{e}");
}

#[tokio::test]
async fn a_version_five_document_still_imports_and_its_row_takes_a_tick_off() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let bread = add(&fx.svc, EntryCreate { day: Some(Some("2026-12-21".into())), recipe: Some("flat-bread".into()), ..Default::default() }).await;
    fx.svc
        .meal_plan_update(&bread, &simmer::service::meal_plan::EntryUpdate { done: Some(true), ..Default::default() }, None)
        .await
        .unwrap();
    let mut row = plan_row(&bread, "2026-12-22", "recipe", json!({ "recipe_id": "r", "recipe_title": "Bread" }));
    row.as_object_mut().unwrap().remove("done_at");
    user_state::import(pool, &doc(user_state::EXPORT_VERSION_WITHOUT_SHELF, json!({ "meal_plan": { "entries": [row.clone()] } }))).await.unwrap();
    let e = entry(&plan(pool).await, &bread).clone();
    assert_eq!((e["day"].as_str(), &e["done_at"]), (Some("2026-12-22"), &Value::Null), "the file's row wins: {e}");
    // a version 5 row must have a day
    row["day"] = Value::Null;
    let err = user_state::import(pool, &doc(user_state::EXPORT_VERSION_WITHOUT_SHELF, json!({ "meal_plan": { "entries": [row] } }))).await.unwrap_err();
    assert!(err.to_string().contains("meal_plan.entries[0].day is missing"), "{err}");
}
