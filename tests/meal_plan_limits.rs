//! The limits and checks of the meal plan (security wave 3, findings N1 to N3 of the security
//! read of 21 December 2026; docs/MEAL_PLAN.md section 4 "The limits", "Days", "The values of an
//! entry", and section 8), on both backends:
//!
//! * N1: at most 40 entries on a day through every way of adding (HTTP add, leftovers, move,
//!   Undo of a remove, `meal_plan_set`), a day over the limit from before stays usable, a read
//!   covers at most 92 days, an ordinary user imports at most 10,000 entries and 40 on a day;
//! * N2: days outside 1900-01-01 to 9999-12-31 are 400 through HTTP and MCP, never a panic or a
//!   500, and the range arithmetic at the upper edge holds;
//! * N3: an import meets the API's value rules (the whole plan part is refused, nothing of it is
//!   written; in a backup the recipes are still taken), `added_by` follows who imports, a valid
//!   plan round-trips;
//! * a stored entry with an absurd factor does not reach a list built from the plan.
//!
//! Needs TEST_DATABASE_URL (skips without it). The tests share the database, so each holds
//! `DB_LOCK` and starts by emptying the plan and the shopping tables.

mod common;

use std::io::Write;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use common::session::{self, Login};
use common::{Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::db::meal_plan::{self as q, EntryRow};
use simmer::db::meal_plan_export as mx;
use simmer::db::shopping_export as sx;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::AppService;
use simmer::user_state;
use tower::ServiceExt;
use uuid::Uuid;

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @leeks{3}.\n";
const PASTA: &str = "---\ntitle: Garlic pasta\nservings: 2\n---\n\nCook @pasta{200%g} with @garlic{4%cloves}.\n";

const MON: &str = "2026-12-21";
const TUE: &str = "2026-12-22";
const SUN: &str = "2026-12-27";

macro_rules! fixture {
    () => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("leek-soup.cook", SOUP), ("garlic-pasta.cook", PASTA)], |c: &mut Config| {
            c.meal_plan.enabled = true;
            c.shopping.enabled = true;
        })
        .await
        {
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
}

fn t(pool: &Pool, name: &str) -> String {
    pool.pick(&format!("user_state.{name}"), &format!("user_state_{name}")).to_string()
}

async fn wipe(pool: &Pool) {
    let names = [
        "shopping_list_plan_declined",
        "shopping_outbox",
        "shopping_outbox_cursor",
        "shopping_list_write",
        "shopping_item_history",
        "shopping_sync_link",
        "shopping_list_destination",
        "shopping_item_source",
        "shopping_item",
        "shopping_list_recipe",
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

/// The entries of a day that are not removed.
async fn on_day(pool: &Pool, day: &str) -> i64 {
    let mut c = simmer::db::acquire(pool).await.unwrap();
    q::count_of_day(&mut c, Some(day.parse().unwrap())).await.unwrap()
}

async fn live(pool: &Pool) -> i64 {
    testing::int(pool, &format!("SELECT count(*) FROM {} WHERE removed_at IS NULL", t(pool, "meal_plan_entry")), &[]).await
}

/// An entry written straight through the database layer, past every check: a note, or a
/// recipe entry when `recipe` is given.
async fn raw(pool: &Pool, day: &str, position: f64, recipe: Option<(&str, f64)>) -> Uuid {
    let now = chrono::Utc::now();
    let e = EntryRow {
        id: Uuid::new_v4(),
        day: Some(day.parse().unwrap()),
        position,
        kind: if recipe.is_some() { "recipe".into() } else { "note".into() },
        recipe_id: recipe.map(|r| r.0.to_string()).unwrap_or_default(),
        recipe_title: if recipe.is_some() { "Leek soup".into() } else { String::new() },
        servings: None,
        base_servings: None,
        scale_factor: recipe.map(|r| r.1).unwrap_or(1.0),
        leftover_of: None,
        note: if recipe.is_some() { String::new() } else { format!("Raw {position}") },
        added_by: "raw".into(),
        added_at: now,
        updated_at: now,
        revision: 1,
        removed_at: None,
        done_at: None,
    };
    let mut tx = simmer::db::begin(pool).await.unwrap();
    q::insert_entry(&mut tx, &e).await.unwrap();
    simmer::db::commit(tx).await.unwrap();
    e.id
}

struct Web {
    app: Router,
    login: Login,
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

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let bytes = if body.is_null() { vec![] } else { body.to_string().into_bytes() };
        let (s, b) = self.send(method, uri, "application/json", bytes).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, uri: &str, body: Value) -> Value {
        let (s, v) = self.call(method, uri, body).await;
        assert!(s.is_success(), "{method} {uri}: {s} {v}");
        v
    }

    async fn add(&self, body: Value) -> String {
        self.ok("POST", "/api/meal-plan/entries", body).await["entry"]["id"].as_str().unwrap().to_string()
    }

    /// A write that must be refused because the day is full.
    async fn full(&self, method: &str, uri: &str, body: Value) {
        let (s, e) = self.call(method, uri, body.clone()).await;
        assert_eq!((s, e["error"]["code"].as_str(), e["error"]["reason"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request"), Some("day_full")), "{method} {uri} {body}: {e}");
        assert!(e["error"]["message"].as_str().unwrap().contains("at most 40 entries"), "{e}");
    }

    async fn upload(&self, bytes: &[u8]) -> Value {
        let boundary = "simmer-test-boundary-l1m1t";
        let mut body = vec![];
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"backup.zip\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let (s, b) = self.send("POST", "/api/backup/import", &format!("multipart/form-data; boundary={boundary}"), body).await;
        let v: Value = serde_json::from_slice(&b).unwrap_or(Value::Null);
        assert_eq!(s, StatusCode::CREATED, "{v}");
        v
    }

    /// Upload and apply with the preview's token: the preview and the result.
    async fn import(&self, bytes: &[u8]) -> (Value, Value) {
        let p = self.upload(bytes).await;
        let body = json!({ "preview_token": p["preview_token"] }).to_string().into_bytes();
        let (s, r) = self.send("POST", &format!("/api/backup/import/{}", p["upload"]["id"].as_str().unwrap()), "application/json", body).await;
        let r: Value = serde_json::from_slice(&r).unwrap();
        assert_eq!(s, StatusCode::OK, "{r}");
        (p, r)
    }
}

async fn mcp_ok(app: &Router, tool: &str, args: Value) -> Value {
    let (is_error, v) = common::mcp(app, tool, args.clone()).await;
    assert!(!is_error, "{tool} {args}: {v}");
    v
}

async fn mcp_fail(app: &Router, tool: &str, args: Value) -> Value {
    let (is_error, v) = common::mcp(app, tool, args.clone()).await;
    assert!(is_error, "{tool} {args} should fail: {v}");
    v["error"].clone()
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

// ----- N1: the day limit ----------------------------------------------------------------------

#[tokio::test]
async fn the_41st_entry_of_a_day_is_refused_whichever_way_it_comes() {
    let (f, _g) = fixture!();
    let pool = &f.svc.pool;
    let w = web(&f.svc, session::USER, false);
    let mcp = simmer::routes::app(f.svc.clone());
    let meal = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let mut notes = vec![];
    for i in 0..38 {
        notes.push(w.add(json!({"day": MON, "note": format!("Note {i}")})).await);
    }
    // the 40th is taken
    let last = w.add(json!({"day": MON, "note": "The fortieth"})).await;
    assert_eq!(on_day(pool, MON).await, 40);

    // the 41st: an add, leftovers, a move from another day, Undo of a remove, the tool
    w.full("POST", "/api/meal-plan/entries", json!({"day": MON, "note": "One too many"})).await;
    w.full("POST", "/api/meal-plan/entries", json!({"day": MON, "leftover_of": meal})).await;
    let tue = w.add(json!({"day": TUE, "note": "On Tuesday"})).await;
    w.full("PATCH", &format!("/api/meal-plan/entries/{tue}"), json!({"day": MON})).await;
    w.full("PATCH", &format!("/api/meal-plan/entries/{tue}"), json!({"day": MON, "after": last})).await;
    w.ok("DELETE", &format!("/api/meal-plan/entries/{last}"), Value::Null).await;
    w.add(json!({"day": MON, "note": "Takes the place"})).await;
    w.full("POST", &format!("/api/meal-plan/entries/{last}/restore"), Value::Null).await;
    let e = mcp_fail(&mcp, "meal_plan_set", json!({"add": [{"day": MON, "note": "Over MCP"}]})).await;
    assert!(s(&e["code"]) == "bad_request" && s(&e["message"]).contains("at most 40 entries") && s(&e["row"]) == "add[0]", "{e}");
    let e = mcp_fail(&mcp, "meal_plan_set", json!({"update": [{"id": tue, "day": MON}]})).await;
    assert!(s(&e["code"]) == "bad_request" && s(&e["message"]).contains("at most 40 entries"), "{e}");
    let e = mcp_fail(&mcp, "meal_plan_set", json!({"add": [{"day": TUE, "note": "Fine"}, {"day": MON, "leftover_of": meal}]})).await;
    assert!(s(&e["message"]).contains("at most 40 entries") && s(&e["row"]) == "add[1]", "{e}");
    assert_eq!((on_day(pool, MON).await, on_day(pool, TUE).await), (40, 1), "nothing of a refused write stays");

    // a move inside the full day, and a call that removes one and adds one, are fine
    w.ok("PATCH", &format!("/api/meal-plan/entries/{}", notes[0]), json!({"after": notes[5]})).await;
    mcp_ok(&mcp, "meal_plan_set", json!({"remove": [notes[1]], "add": [{"day": MON, "note": "Swapped in"}]})).await;
    assert_eq!(on_day(pool, MON).await, 40);
    // and once there is room, the day takes entries again
    w.ok("DELETE", &format!("/api/meal-plan/entries/{}", notes[2]), Value::Null).await;
    w.ok("PATCH", &format!("/api/meal-plan/entries/{tue}"), json!({"day": MON})).await;
    assert_eq!(on_day(pool, MON).await, 40);
}

#[tokio::test]
async fn a_day_over_the_limit_from_before_stays_readable_and_can_be_emptied() {
    let (f, _g) = fixture!();
    let pool = &f.svc.pool;
    let w = web(&f.svc, session::USER, false);
    let mut ids = vec![];
    for i in 0..45 {
        // no room to halve between the third and the fourth: a move there renumbers the day
        let position = if i == 3 { 3.000_000_1 } else { (i + 1) as f64 };
        ids.push(raw(pool, MON, position, None).await);
    }
    let v = w.ok("GET", &format!("/api/meal-plan?from={MON}&to={MON}"), Value::Null).await;
    assert_eq!(v["entries"].as_array().unwrap().len(), 45);
    // removed, changed, moved inside the day (the first move renumbers the day)
    w.ok("DELETE", &format!("/api/meal-plan/entries/{}", ids[0]), Value::Null).await;
    w.ok("PATCH", &format!("/api/meal-plan/entries/{}", ids[1]), json!({"note": "Changed"})).await;
    w.ok("PATCH", &format!("/api/meal-plan/entries/{}", ids[10]), json!({"before": ids[3].to_string()})).await;
    w.ok("PATCH", &format!("/api/meal-plan/entries/{}", ids[11]), json!({"before": ids[3].to_string()})).await;
    let v = w.ok("GET", &format!("/api/meal-plan?from={MON}&to={MON}"), Value::Null).await;
    let order: Vec<String> = v["entries"].as_array().unwrap().iter().map(|e| s(&e["id"])).collect();
    let at = |id: &Uuid| order.iter().position(|x| *x == id.to_string()).unwrap();
    assert!(at(&ids[2]) < at(&ids[10]) && at(&ids[10]) < at(&ids[11]) && at(&ids[11]) < at(&ids[3]), "{order:?}");
    // moved away to another day
    w.ok("PATCH", &format!("/api/meal-plan/entries/{}", ids[4]), json!({"day": TUE})).await;
    assert_eq!(on_day(pool, MON).await, 43);
    // adding is refused while it is over
    w.full("POST", "/api/meal-plan/entries", json!({"day": MON, "note": "No"})).await;
    w.full("PATCH", &format!("/api/meal-plan/entries/{}", ids[4]), json!({"day": MON})).await;
}

// ----- N1: the read limit; N2: days -----------------------------------------------------------

#[tokio::test]
async fn reads_cover_at_most_92_days() {
    let (f, _g) = fixture!();
    let w = web(&f.svc, session::USER, false);
    let mcp = simmer::routes::app(f.svc.clone());
    w.ok("GET", "/api/meal-plan?from=2026-12-01&to=2027-03-02", Value::Null).await;
    let (s_, e) = w.call("GET", "/api/meal-plan?from=2026-12-01&to=2027-03-03", Value::Null).await;
    assert_eq!(s_, StatusCode::BAD_REQUEST, "{e}");
    assert!(e["error"]["message"].as_str().unwrap().contains("at most 92 days"), "{e}");
    let v = mcp_ok(&mcp, "meal_plan_get", json!({"from": "2026-12-01", "to": "2027-03-02"})).await;
    assert_eq!(v["days"].as_array().unwrap().len(), 92);
    let e = mcp_fail(&mcp, "meal_plan_get", json!({"from": "2026-12-01", "to": "2027-03-03"})).await;
    assert!(s(&e["code"]) == "bad_request" && s(&e["message"]).contains("at most 92 days"), "{e}");
}

#[tokio::test]
async fn days_outside_1900_to_9999_are_refused_and_the_edges_hold() {
    let (f, _g) = fixture!();
    let w = web(&f.svc, session::USER, false);
    let mcp = simmer::routes::app(f.svc.clone());
    for bad in ["+262142-12-31", "+262142-12-25", "0000-01-01", "-0001-01-01", "+10000-01-01", "10000-01-01", "1899-12-31"] {
        let enc = bad.replace('+', "%2B");
        for uri in [format!("/api/meal-plan?from={enc}"), format!("/api/meal-plan?from=2026-12-01&to={enc}"), format!("/api/meal-plan?from={enc}&to={enc}")] {
            let (st, e) = w.call("GET", &uri, Value::Null).await;
            assert_eq!((st, e["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request")), "{uri}: {e}");
        }
        let (st, e) = w.call("POST", "/api/meal-plan/entries", json!({"day": bad, "note": "x"})).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
        for args in [json!({"from": bad}), json!({"from": bad, "to": bad}), json!({"from": "2026-12-01", "to": bad})] {
            let e = mcp_fail(&mcp, "meal_plan_get", args.clone()).await;
            assert_eq!(s(&e["code"]), "bad_request", "{args}: {e}");
        }
        let e = mcp_fail(&mcp, "meal_plan_set", json!({"add": [{"day": bad, "note": "x"}]})).await;
        assert_eq!(s(&e["code"]), "bad_request", "{bad}: {e}");
        // a list built from those days
        let (st, e) = w.call("POST", "/api/shopping/lists/default/preview", json!({"plan": {"from": bad, "to": bad}})).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }
    let (_, e) = w.call("GET", "/api/meal-plan?from=1899-12-31", Value::Null).await;
    assert!(e["error"]["message"].as_str().unwrap().contains("1900-01-01 to 9999-12-31"), "{e}");

    // the edges
    let v = w.ok("GET", "/api/meal-plan?from=1900-01-01", Value::Null).await;
    assert_eq!((s(&v["from"]), s(&v["to"])), ("1900-01-01".into(), "1900-01-07".into()));
    let v = w.ok("GET", "/api/meal-plan?from=9999-12-28", Value::Null).await;
    assert_eq!((s(&v["from"]), s(&v["to"])), ("9999-12-28".into(), "9999-12-31".into()), "a week from the last Monday ends on the last day");
    w.ok("GET", "/api/meal-plan?from=9999-12-25&to=9999-12-31", Value::Null).await;
    w.add(json!({"day": "9999-12-31", "note": "The last day"})).await;
    w.add(json!({"day": "1900-01-01", "note": "The first day"})).await;
    let v = mcp_ok(&mcp, "meal_plan_get", json!({"from": "9999-12-28"})).await;
    let days: Vec<String> = v["days"].as_array().unwrap().iter().map(|d| s(&d["day"])).collect();
    assert_eq!(days, ["9999-12-28", "9999-12-29", "9999-12-30", "9999-12-31"]);
    assert_eq!(v["days"][3]["entries"][0]["note"], "The last day");
    let v = mcp_ok(&mcp, "meal_plan_get", json!({"from": "9999-12-25", "to": "9999-12-31"})).await;
    assert_eq!(v["days"].as_array().unwrap().len(), 7);
    w.ok("POST", "/api/shopping/lists/default/preview", json!({"plan": {"from": "9999-12-25", "to": "9999-12-31"}})).await;
}

// ----- N3: the import ---------------------------------------------------------------------------

const T1: &str = "2026-12-01T10:00:00.000000+00:00";

fn doc(entries: Value) -> Value {
    json!({ "format": user_state::EXPORT_FORMAT, "version": user_state::EXPORT_VERSION, "exported_at": T1, "meal_plan": { "entries": entries } })
}

/// A plan entry of a file; a note unless `extra` says otherwise.
fn plan_row(id: &str, day: &str, extra: Value) -> Value {
    let mut r = json!({ "id": id, "day": day, "position": 1.0, "kind": "note", "recipe_id": "", "recipe_title": "", "scale_factor": 1.0, "note": "A note", "added_by": "someone-else", "added_at": T1, "updated_at": T1, "revision": 1 });
    for (k, v) in extra.as_object().unwrap() {
        r[k] = v.clone();
    }
    let mut m = r.as_object().cloned().unwrap();
    for (c, k) in mx::ENTRIES.cols {
        m.entry(c.to_string()).or_insert(if *k == sx::Kind::Bool { Value::Bool(false) } else { Value::Null });
    }
    Value::Object(m)
}

fn id(n: usize) -> String {
    format!("7e000000-0000-4000-8000-{n:012}")
}

fn notes_on(day: &str, from: usize, n: usize) -> Vec<Value> {
    (from..from + n).map(|i| plan_row(&id(i), day, json!({ "position": i as f64 }))).collect()
}

async fn exported(pool: &Pool) -> Value {
    user_state::export_meal_plan(pool).await.unwrap()["entries"].clone()
}

#[tokio::test]
async fn an_import_meets_the_rules_of_the_api_or_its_plan_is_refused_whole() {
    let (f, _g) = fixture!();
    let pool = &f.svc.pool;
    let w = web(&f.svc, session::USER, false);
    let kept = w.add(json!({"day": TUE, "note": "Already here"})).await;
    let before = exported(pool).await;
    let change = q::change_on_pool(pool).await.unwrap();
    let meal = plan_row(&id(900), MON, json!({ "kind": "recipe", "recipe_id": "r", "recipe_title": "Soup", "note": "" }));
    let recipe = |extra: Value| {
        let mut r = plan_row(&id(1), MON, json!({ "kind": "recipe", "recipe_id": "r", "recipe_title": "Soup", "note": "" }));
        for (k, v) in extra.as_object().unwrap() {
            r[k] = v.clone();
        }
        r
    };
    let cases: Vec<(&str, Vec<Value>, &str)> = vec![
        ("a factor of 1e300", vec![recipe(json!({ "scale_factor": 1e300 }))], "between 0.05 and 20"),
        ("a factor of 0.001", vec![recipe(json!({ "scale_factor": 0.001 }))], "between 0.05 and 20"),
        ("servings 0", vec![recipe(json!({ "servings": 0.0 }))], "`servings` must be a positive number"),
        ("servings -1", vec![recipe(json!({ "servings": -1.0 }))], "`servings` must be a positive number"),
        ("servings far from the recipe's", vec![recipe(json!({ "servings": 400.0, "base_servings": 4.0 }))], "between 0.05 and 20"),
        ("a note of 501 characters", vec![plan_row(&id(1), MON, json!({ "note": "x".repeat(501) }))], "at most 500"),
        ("an empty note", vec![plan_row(&id(1), MON, json!({ "note": "  " }))], "must not be empty"),
        ("a recipe entry without its recipe", vec![recipe(json!({ "recipe_id": "" }))], "must name its recipe"),
        ("leftovers of themselves", vec![plan_row(&id(1), MON, json!({ "kind": "leftover", "note": "", "leftover_of": id(1) }))], "of themselves"),
        ("leftovers of a note", vec![plan_row(&id(2), MON, json!({})), plan_row(&id(1), MON, json!({ "kind": "leftover", "note": "", "leftover_of": id(2) }))], "leftovers must be of a recipe entry"),
        ("leftovers before their meal", vec![plan_row(&id(1), "2026-12-20", json!({ "kind": "leftover", "note": "", "leftover_of": id(900) })), meal.clone()], "cannot be before their meal"),
        ("a meal after its leftovers", vec![meal.clone(), plan_row(&id(1), "2026-12-20", json!({ "kind": "leftover", "note": "", "leftover_of": id(900) }))], "cannot be after its leftovers"),
        ("leftovers of a stored note", vec![plan_row(&id(1), MON, json!({ "kind": "leftover", "note": "", "leftover_of": kept }))], "leftovers must be of a recipe entry"),
        ("a far day", vec![plan_row(&id(1), "+262142-12-31", json!({}))], "outside the days"),
        ("year 0", vec![plan_row(&id(1), "0000-01-01", json!({}))], "outside the days"),
        ("1899", vec![plan_row(&id(1), "1899-12-31", json!({}))], "outside the days"),
        ("41 on one day", notes_on(MON, 1, 41), "at most 40"),
    ];
    for (what, entries, says) in cases {
        let e = user_state::import(pool, &doc(Value::Array(entries))).await.unwrap_err();
        assert_eq!(e.code(), "bad_request", "{what}: {e}");
        assert!(e.to_string().contains(says) && e.to_string().contains("meal_plan"), "{what}: {e}");
        assert_eq!((exported(pool).await, q::change_on_pool(pool).await.unwrap()), (before.clone(), change), "{what}: nothing of the plan is written");
    }
    // NaN and infinity: JSON cannot carry them, so a file with one is not JSON at all
    assert!(serde_json::from_str::<Value>(r#"{"scale_factor": NaN}"#).is_err());

    // the day limit after the merge: 30 stored, 11 more in the file
    for i in 0..30 {
        raw(pool, SUN, (i + 1) as f64, None).await;
    }
    let before = exported(pool).await;
    let e = user_state::import(pool, &doc(Value::Array(notes_on(SUN, 100, 11)))).await.unwrap_err();
    assert!(e.to_string().contains("at most 40 entries") && e.to_string().contains("meal_plan.entries["), "{e}");
    assert_eq!(exported(pool).await, before);
    // ten fit; and a leftovers link to an entry that is nowhere is emptied, not refused
    let mut ten = notes_on(SUN, 100, 10);
    ten.push(plan_row(&id(500), SUN, json!({ "kind": "leftover", "note": "", "recipe_id": "r", "leftover_of": id(9999) })));
    let e = user_state::import(pool, &doc(Value::Array(ten.clone()))).await.unwrap_err();
    assert!(e.to_string().contains("at most 40 entries"), "41 again: {e}");
    ten.pop();
    ten.pop();
    ten.push(plan_row(&id(500), SUN, json!({ "kind": "leftover", "note": "", "recipe_id": "r", "leftover_of": id(9999) })));
    let r = user_state::import(pool, &doc(Value::Array(ten))).await.unwrap();
    assert_eq!(r.meal_plan.unwrap().references_cleared, 1);
    assert_eq!(on_day(pool, SUN).await, 40);
}

#[tokio::test]
async fn a_valid_plan_round_trips_and_the_command_line_keeps_the_names() {
    let (f, _g) = fixture!();
    let pool = &f.svc.pool;
    let w = web(&f.svc, session::USER, false);
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup", "servings": 6})).await;
    w.add(json!({"day": MON, "recipe": "garlic-pasta", "factor": 2})).await;
    w.add(json!({"day": TUE, "leftover_of": soup})).await;
    w.add(json!({"day": TUE, "note": "Eating   out"})).await;
    let all = user_state::export(pool).await.unwrap();
    let before = exported(pool).await;
    wipe(pool).await;
    user_state::import(pool, &all).await.unwrap();
    assert_eq!(exported(pool).await, before, "the same plan, names and all");
    // a second import of the same file replaces by id: the same entries
    user_state::import(pool, &all).await.unwrap();
    assert_eq!(live(pool).await, 4);
}

/// An archive with one recipe (`recipes/pie.cook`) and a plan part.
fn archive(entries: Value) -> Vec<u8> {
    archive_with("recipes/pie.cook", entries)
}

/// An archive with one recipe at `path` and a plan part.
fn archive_with(path: &str, entries: Value) -> Vec<u8> {
    let manifest = json!({ "format": "simmer-backup", "version": 3, "created_at": "2026-12-01T00:00:00Z", "simmer_version": "0.1.0", "counts": { "recipes": 1, "pictures": 0, "definitions": 0 }, "accounts": false, "shopping": false, "meal_plan": true }).to_string();
    let plan = doc(entries).to_string();
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    for (n, b) in [("simmer-backup.json", manifest.as_bytes()), (path, format!("---\ntitle: {path}\n---\n\nBake.\n").as_bytes()), ("meal-plan/user-state.json", plan.as_bytes())] {
        z.start_file(n, o).unwrap();
        z.write_all(b).unwrap();
    }
    z.finish().unwrap().into_inner()
}

#[tokio::test]
async fn a_refused_plan_part_leaves_the_recipes_of_the_backup_imported() {
    let (f, _g) = fixture!();
    let pool = &f.svc.pool;
    let user = web(&f.svc, "tester", false);
    // the file's checks: already in the preview
    let (p, r) = user.import(&archive(Value::Array(notes_on(MON, 1, 41)))).await;
    assert_eq!((s(&p["meal_plan"]["status"]), p["can"]["meal_plan"].as_bool()), ("failed".into(), Some(false)), "{p}");
    assert!(s(&p["meal_plan"]["error"]).contains("at most 40"), "{p}");
    assert_eq!((r["summary"]["added"].as_u64(), s(&r["meal_plan"]["status"])), (Some(1), "failed".into()), "{r}");
    assert!(s(&r["meal_plan"]["error"]).contains("at most 40"), "{r}");
    assert_eq!(live(pool).await, 0, "nothing of the plan");
    // the checks against the stored plan: when it is applied
    for i in 0..40 {
        raw(pool, TUE, (i + 1) as f64, None).await;
    }
    // another recipe file, so the import has something to add again
    let bytes = archive_with("recipes/tart.cook", json!([plan_row(&id(1), TUE, json!({}))]));
    let (p, r) = user.import(&bytes).await;
    assert_eq!(s(&p["meal_plan"]["status"]), "available", "{p}");
    assert_eq!((r["summary"]["added"].as_u64(), s(&r["meal_plan"]["status"])), (Some(1), "failed".into()), "{r}");
    assert!(s(&r["meal_plan"]["error"]).contains("at most 40 entries"), "{r}");
    assert_eq!((on_day(pool, TUE).await, live(pool).await), (40, 40));
}

#[tokio::test]
async fn a_large_plan_round_trips_for_a_restore_but_not_an_ordinary_import() {
    let (f, _g) = fixture!();
    let pool = &f.svc.pool;
    let rows = (0..10_001).map(|i| {
        let day = format!("2027-{:02}-{:02}", 1 + (i / 28) % 12, 1 + i % 28);
        plan_row(&id(i), &day, json!({ "position": i as f64 }))
    }).collect();
    user_state::import(pool, &doc(Value::Array(rows))).await.unwrap();
    let (_, zip) = f.svc.export_backup(std::io::Cursor::new(Vec::new()), false).await.unwrap();
    wipe(pool).await;
    let user = web(&f.svc, "tester", false);
    let (preview, result) = user.import(zip.get_ref()).await;
    for report in [&preview, &result] {
        assert_eq!(report["meal_plan"]["status"], "failed");
        assert!(s(&report["meal_plan"]["error"]).contains("at most 10000"));
    }
    assert_eq!(live(pool).await, 0);
    let admin = web(&f.svc, "boss", true);
    let (preview, result) = admin.import(zip.get_ref()).await;
    assert_eq!(preview["meal_plan"]["status"], "available", "{preview}");
    assert_eq!(result["meal_plan"]["status"], "imported", "{result}");
    assert_eq!(live(pool).await, 10_001);
}

#[test]
fn the_archive_writer_refuses_a_plan_larger_than_the_reader_accepts() {
    let mut writer = simmer::backup::ArchiveWriter::new(std::io::Cursor::new(Vec::new()));
    let e = writer.add_meal_plan(&json!({"meal_plan": "x".repeat(16 << 20)})).unwrap_err();
    assert!(e.to_string().contains("16 MiB"), "{e}");
}

#[tokio::test]
async fn added_by_is_kept_only_for_an_administrator() {
    let (f, _g) = fixture!();
    let pool = &f.svc.pool;
    let names = |v: &Value| v.as_array().unwrap().iter().map(|e| s(&e["added_by"])).collect::<Vec<_>>();
    let user = web(&f.svc, "tester", false);
    let (_, r) = user.import(&archive(json!([plan_row(&id(1), MON, json!({})), plan_row(&id(2), MON, json!({}))]))).await;
    assert_eq!(s(&r["meal_plan"]["status"]), "imported", "{r}");
    assert_eq!(names(&exported(pool).await), ["tester", "tester"], "a user's import is attributed to them");
    // Turning accounts off does not change the administrator's role for plan restores.
    let mut cfg = f.cfg.clone();
    cfg.access = cfg.access.with(simmer::access::Group::Admin, simmer::access::Level::Off);
    let admin = web(&f.service_with(cfg), "boss", true);
    let (_, r) = admin.import(&archive(json!([plan_row(&id(1), MON, json!({})), plan_row(&id(3), MON, json!({}))]))).await;
    assert_eq!(s(&r["meal_plan"]["status"]), "imported", "{r}");
    let e = exported(pool).await;
    let by = |i: usize| e.as_array().unwrap().iter().find(|x| x["id"] == id(i)).map(|x| s(&x["added_by"])).unwrap();
    assert_eq!((by(1), by(2), by(3)), ("someone-else".into(), "tester".into(), "someone-else".into()), "an administrator's restore keeps the names");
}

// ----- a factor from before the checks, on a list built from the plan -----------------------------

#[tokio::test]
async fn an_absurd_stored_factor_never_reaches_the_list() {
    let (f, _g) = fixture!();
    let w = web(&f.svc, session::USER, false);
    let pasta = w.add(json!({"day": MON, "recipe": "garlic-pasta"})).await;
    let v = w.ok("GET", &format!("/api/meal-plan?from={MON}&to={MON}"), Value::Null).await;
    let soup_id = {
        let soup = w.add(json!({"day": TUE, "recipe": "leek-soup"})).await;
        let v = w.ok("GET", &format!("/api/meal-plan?from={TUE}&to={TUE}"), Value::Null).await;
        w.ok("DELETE", &format!("/api/meal-plan/entries/{soup}"), Value::Null).await;
        s(&v["entries"][0]["recipe"])
    };
    assert_eq!(v["entries"].as_array().unwrap().len(), 1);
    let huge = raw(&f.svc.pool, TUE, 5.0, Some((&soup_id, 1e300))).await;
    let tiny = raw(&f.svc.pool, TUE, 6.0, Some((&soup_id, 1e-9))).await;

    let p = w.ok("POST", "/api/shopping/lists/default/preview", json!({"plan": {"from": MON, "to": SUN}})).await;
    let rows = p["plan"]["entries"].as_array().unwrap();
    let row = |id: &str| rows.iter().find(|r| r["entry"] == id).unwrap_or_else(|| panic!("no row {id}: {p}"));
    assert_eq!((s(&row(&pasta)["action"]), row(&pasta)["why"].clone()), ("add".into(), Value::Null), "{p}");
    for bad in [huge, tiny] {
        let r = row(&bad.to_string());
        assert_eq!((s(&r["action"]), s(&r["why"])), ("skipped".into(), "bad_factor".into()), "{r}");
    }
    let titles: Vec<String> = p["recipes"].as_array().unwrap().iter().map(|r| s(&r["title"])).collect();
    assert_eq!(titles, ["Garlic pasta"], "{p}");
    // committed: only the pasta, with amounts as planned
    let body = json!({"plan": {"from": MON, "to": SUN}, "preview_token": p["preview_token"], "learned": p["learned"]});
    w.ok("POST", "/api/shopping/lists/default/recipes", body).await;
    let d = w.ok("GET", "/api/shopping/lists/default", Value::Null).await;
    let on_list: Vec<String> = d["recipes"].as_array().unwrap().iter().map(|r| s(&r["recipe_title"])).collect();
    assert_eq!(on_list, ["Garlic pasta"], "{d}");
    for i in d["items"].as_array().unwrap() {
        let text = s(&i["display_text"]);
        assert!(text.len() < 40 && !text.contains("e+") && !text.contains("inf"), "{text}");
    }
}
