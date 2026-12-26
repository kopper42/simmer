//! The MCP tools of the meal plan (src/mcp/meal_plan.rs, src/service/meal_plan/mcp.rs,
//! docs/MCP.md "Meal plan"), through `/mcp`, on both backends: the tools follow the plan's
//! switch; `meal_plan_get` with and without dates; `meal_plan_set` with adds, updates and
//! removes in one call, a meal and its leftovers planned together by `ref`, a meal and its
//! leftovers moved forward together (and the same call refused when it would break the rule),
//! the limit of 100 rows, an idempotent retry, and a failing row that rolls the whole call back.
//!
//! The marks and the listing in each mode are tests/mcp_modes.rs. Needs TEST_DATABASE_URL (skips
//! without it). The tests share the database, so each holds `DB_LOCK` and starts by emptying the
//! plan's tables.

mod common;

use axum::Router;
use common::{Fx, DB_LOCK};
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::db::testing;
use simmer::db::Pool;

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @leeks{3}.\n";
const PASTA: &str = "---\ntitle: Garlic pasta\nservings: 2\n---\n\nCook @pasta{200%g} with @garlic{4%cloves}.\n";

macro_rules! fixture {
    ($tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("leek-soup.cook", SOUP), ("garlic-pasta.cook", PASTA)], $tweak).await {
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

/// The plan's entries and the write records emptied (the counter row stays).
async fn wipe(pool: &Pool) {
    let tables = [t(pool, "shopping_list_plan_declined"), t(pool, "meal_plan_entry"), t(pool, "shopping_list_write")];
    let refs: Vec<&str> = tables.iter().map(String::as_str).collect();
    testing::truncate(pool, &refs, "CASCADE").await;
}

/// The entries that are not removed.
async fn live_entries(pool: &Pool) -> i64 {
    testing::int(pool, &format!("SELECT count(*) FROM {} WHERE removed_at IS NULL", t(pool, "meal_plan_entry")), &[]).await
}

/// A tool that must succeed: its answer.
async fn call(app: &Router, tool: &str, args: Value) -> Value {
    let (is_error, v) = common::mcp(app, tool, args.clone()).await;
    assert!(!is_error, "{tool} {args}: {v}");
    v
}

/// A tool that must fail: its error object.
async fn fail(app: &Router, tool: &str, args: Value) -> Value {
    let (is_error, v) = common::mcp(app, tool, args.clone()).await;
    assert!(is_error, "{tool} {args} should fail: {v}");
    v["error"].clone()
}

/// `tools/list` on `/mcp`: the JSON-RPC answer.
async fn tools(app: &Router) -> Value {
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}});
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .header("host", "localhost")
        .header("authorization", "Bearer test-token")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let text = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).to_string();
    let json_text = if text.trim_start().starts_with('{') { text.clone() } else { text.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim).find(|l| l.starts_with('{')).unwrap_or_default().to_string() };
    serde_json::from_str(&json_text).unwrap_or_else(|e| panic!("bad answer {text:?}: {e}"))
}

/// `meal_plan_set` that must succeed.
async fn set(app: &Router, args: Value) -> Value {
    call(app, "meal_plan_set", args).await
}

/// The days of a range as `(day, [title or note of each entry])`.
async fn days(app: &Router, from: &str, to: &str) -> Vec<(String, Vec<String>)> {
    let v = call(app, "meal_plan_get", json!({"from": from, "to": to})).await;
    v["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            let names = d["entries"].as_array().unwrap().iter().map(|e| if e["kind"] == "note" { s(&e["note"]) } else { s(&e["title"]) }).collect();
            (s(&d["day"]), names)
        })
        .collect()
}

/// The titles (or notes) of one day, in order.
async fn day(app: &Router, d: &str) -> Vec<String> {
    days(app, d, d).await.remove(0).1
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

const MON: &str = "2026-12-21";
const TUE: &str = "2026-12-22";
const WED: &str = "2026-12-23";
const THU: &str = "2026-12-24";
const FRI: &str = "2026-12-25";

#[tokio::test]
async fn the_tools_are_there_only_with_the_switch_on() {
    let (f, _g) = fixture!(|_: &mut Config| {});
    let app = simmer::routes::app(f.svc.clone());
    for tool in ["meal_plan_get", "meal_plan_set", "meal_plan_shift"] {
        let e = fail(&app, tool, json!({})).await;
        assert_eq!((s(&e["code"]), s(&e["feature"])), ("feature_off".into(), "meal_plan".into()), "{tool}: {e}");
    }
    let listed = |v: &Value| v["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"].as_str().unwrap_or("").starts_with("meal_plan_"));
    assert!(!listed(&tools(&app).await), "not listed while the plan is off");
    assert_eq!(live_entries(&f.svc.pool).await, 0);

    let mut cfg = f.svc.cfg.as_ref().clone();
    cfg.meal_plan.enabled = true;
    let on = simmer::routes::app(simmer::service::AppService::from_parts(f.svc.pool.clone(), cfg));
    assert!(listed(&tools(&on).await), "listed once it is on");
    set(&on, json!({"add": [{"day": MON, "note": "Eating out"}]})).await;
    assert_eq!(day(&on, MON).await, ["Eating out"]);
}

#[tokio::test]
async fn get_reads_the_days_asked_for_or_the_servers_week() {
    let (f, _g) = fixture!();
    let app = simmer::routes::app(f.svc.clone());
    let made = set(&app, json!({"add": [{"day": TUE, "recipe": "leek-soup", "servings": 2}, {"day": TUE, "note": "Pudding"}]})).await;
    let soup = &made["added"][0];

    // with dates: those days, the empty ones too, each with its weekday
    let v = call(&app, "meal_plan_get", json!({"from": MON, "to": WED})).await;
    assert_eq!((s(&v["from"]), s(&v["to"])), (MON.into(), WED.into()), "{v}");
    assert_eq!(v["change"], made["change"], "{v}");
    let ds = v["days"].as_array().unwrap();
    assert_eq!(ds.iter().map(|d| s(&d["day"])).collect::<Vec<_>>(), [MON, TUE, WED]);
    assert_eq!((s(&ds[0]["weekday"]), ds[0]["entries"].as_array().unwrap().len()), ("Monday".into(), 0));
    let e = &ds[1]["entries"][0];
    assert_eq!((s(&e["id"]), s(&e["kind"]), s(&e["title"]), &e["servings"], &e["factor"], &e["revision"]), (s(&soup["id"]), "recipe".into(), "Leek soup".into(), &json!(2.0), &json!(0.5), &json!(1)), "{e}");
    assert_eq!(e["recipe"].as_str().unwrap().len(), 36, "the recipe's id: {e}");
    assert_eq!((s(&ds[1]["entries"][1]["kind"]), s(&ds[1]["entries"][1]["note"])), ("note".into(), "Pudding".into()));
    assert!(ds[1]["entries"][0]["note"].is_null(), "a recipe entry has no note: {e}");

    // without dates: the server's today and the 6 days after, and it says so
    let today = chrono::Local::now().date_naive();
    let v = call(&app, "meal_plan_get", json!({})).await;
    let fmt = |d: chrono::NaiveDate| d.format("%Y-%m-%d").to_string();
    assert_eq!((s(&v["from"]), s(&v["to"]), s(&v["today"])), (fmt(today), fmt(today + chrono::Duration::days(6)), fmt(today)), "{v}");
    assert_eq!(v["days"].as_array().unwrap().len(), 7);
    // only `from`: a week from there
    let v = call(&app, "meal_plan_get", json!({"from": MON})).await;
    assert_eq!(s(&v["to"]), "2026-12-27");

    // the read limit and dates that are not dates
    let e = fail(&app, "meal_plan_get", json!({"from": "2026-01-01", "to": "2026-12-31"})).await;
    assert!(s(&e["code"]) == "bad_request" && s(&e["message"]).contains("92"), "{e}");
    let e = fail(&app, "meal_plan_get", json!({"from": "next monday"})).await;
    assert_eq!(s(&e["code"]), "bad_request", "{e}");
}

#[tokio::test]
async fn one_call_adds_changes_and_removes() {
    let (f, _g) = fixture!();
    let app = simmer::routes::app(f.svc.clone());
    let first = set(&app, json!({"add": [{"day": MON, "recipe": "leek-soup"}, {"day": MON, "note": "Salad"}, {"day": TUE, "recipe": "garlic-pasta"}]})).await;
    let (soup, salad, pasta) = (s(&first["added"][0]["id"]), s(&first["added"][1]["id"]), s(&first["added"][2]["id"]));
    assert_eq!(s(&first["added"][0]["day"]), MON);
    assert!(first["added"][0]["ref"].is_null(), "no ref sent: {first}");

    let v = set(
        &app,
        json!({
            "remove": [salad],
            "update": [
                {"id": pasta, "day": MON, "before": soup, "servings": 3},
                {"id": soup, "factor": 2, "expected_revision": 1}
            ],
            "add": [{"day": TUE, "note": "Eating out"}, {"day": MON, "recipe": "garlic-pasta", "factor": 0.5}]
        }),
    )
    .await;
    assert_eq!(v["change"].as_i64().unwrap(), first["change"].as_i64().unwrap() + 1, "one call, one change: {v}");
    assert_eq!(v["removed"], json!([salad]));
    let up = v["updated"].as_array().unwrap();
    assert_eq!((s(&up[0]["id"]), s(&up[0]["day"]), &up[0]["servings"], &up[0]["revision"]), (pasta.clone(), MON.into(), &json!(3.0), &json!(2)), "{v}");
    assert_eq!((s(&up[1]["id"]), &up[1]["servings"], &up[1]["factor"]), (soup.clone(), &json!(8.0), &json!(2.0)), "{v}");
    let add = v["added"].as_array().unwrap();
    assert_eq!(add.len(), 2);
    assert_eq!((s(&add[0]["kind"]), s(&add[0]["day"])), ("note".into(), TUE.into()));
    assert_eq!(add[1]["id"].as_str().unwrap().len(), 36);
    assert_eq!(day(&app, MON).await, ["Garlic pasta", "Leek soup", "Garlic pasta"], "moved before the soup; the new one at the end");
    assert_eq!(day(&app, TUE).await, ["Eating out"]);

    // the web API sees the same, with the MCP caller as the one who added
    let v = call(&app, "meal_plan_get", json!({"from": MON, "to": MON})).await;
    assert_eq!(v["days"][0]["entries"].as_array().unwrap().len(), 3);
    let by = testing::strings(&f.svc.pool, &format!("SELECT added_by FROM {} WHERE CAST(id AS text) = '{}'", t(&f.svc.pool, "meal_plan_entry"), s(&add[0]["id"])), &[]).await;
    assert_eq!(by, ["bearer"]);

    // a later update can be placed next to an entry an earlier one moved
    let v = set(&app, json!({"update": [{"id": soup, "day": WED}, {"id": pasta, "day": WED, "after": soup}]})).await;
    assert_eq!(v["updated"].as_array().unwrap().len(), 2);
    assert_eq!(day(&app, WED).await, ["Leek soup", "Garlic pasta"]);

    // nothing to do, and an entry named twice
    let e = fail(&app, "meal_plan_set", json!({})).await;
    assert_eq!(s(&e["code"]), "bad_request", "{e}");
    let e = fail(&app, "meal_plan_set", json!({"remove": [soup], "update": [{"id": soup, "factor": 1}]})).await;
    assert!(s(&e["message"]).starts_with("update[0]: ") && s(&e["message"]).contains("twice"), "{e}");
}

#[tokio::test]
async fn a_meal_and_its_leftovers_are_planned_in_one_call() {
    let (f, _g) = fixture!();
    let app = simmer::routes::app(f.svc.clone());
    // the leftovers come first in the call and name the meal by its ref
    let v = set(&app, json!({"add": [{"day": TUE, "leftover_of": "dinner"}, {"day": MON, "recipe": "leek-soup", "ref": "dinner"}, {"day": MON, "leftover_of": "dinner"}]})).await;
    let add = v["added"].as_array().unwrap();
    let meal = s(&add[1]["id"]);
    assert_eq!((s(&add[1]["ref"]), s(&add[1]["kind"])), ("dinner".into(), "recipe".into()), "{v}");
    for l in [&add[0], &add[2]] {
        assert_eq!((s(&l["kind"]), s(&l["leftover_of"]), s(&l["leftover_of_day"]), s(&l["title"])), ("leftover".into(), meal.clone(), MON.into(), "Leek soup".into()), "{l}");
        assert!(l["servings"].is_null() && l["factor"].is_null(), "leftovers have no servings: {l}");
    }
    assert_eq!(day(&app, MON).await, ["Leek soup", "Leek soup"], "the same day is allowed, in the order sent");

    // leftovers of an entry of the plan by its id
    let v = set(&app, json!({"add": [{"day": WED, "leftover_of": meal}]})).await;
    assert_eq!(s(&v["added"][0]["leftover_of"]), meal);

    // refused: leftovers before their meal, of a note, of themselves, of a ref nobody has
    let before = live_entries(&f.svc.pool).await;
    let e = fail(&app, "meal_plan_set", json!({"add": [{"day": THU, "recipe": "garlic-pasta", "ref": "p"}, {"day": WED, "leftover_of": "p"}]})).await;
    assert_eq!((s(&e["code"]), s(&e["reason"]), s(&e["row"]), s(&e["day"])), ("bad_request".into(), "before_meal".into(), "add[1]".into(), THU.into()), "{e}");
    let e = fail(&app, "meal_plan_set", json!({"add": [{"day": THU, "note": "Pizza", "ref": "n"}, {"day": THU, "leftover_of": "n"}]})).await;
    assert_eq!((s(&e["reason"]), s(&e["row"])), ("not_a_meal".into(), "add[1]".into()), "{e}");
    let e = fail(&app, "meal_plan_set", json!({"add": [{"day": THU, "leftover_of": "me", "ref": "me"}]})).await;
    assert!(s(&e["message"]).contains("itself"), "{e}");
    let e = fail(&app, "meal_plan_set", json!({"add": [{"day": THU, "leftover_of": "nobody"}]})).await;
    assert_eq!(s(&e["reason"]), "not_a_meal", "{e}");
    let e = fail(&app, "meal_plan_set", json!({"add": [{"day": THU, "recipe": "leek-soup", "ref": "x"}, {"day": THU, "note": "y", "ref": "x"}]})).await;
    assert!(s(&e["message"]).contains("twice"), "{e}");
    // leftovers of a meal removed in the same call: the meal is gone when the add runs
    let e = fail(&app, "meal_plan_set", json!({"remove": [meal], "add": [{"day": THU, "leftover_of": meal}]})).await;
    assert_eq!(s(&e["reason"]), "not_a_meal", "{e}");
    assert_eq!(live_entries(&f.svc.pool).await, before, "nothing of the refused calls stayed");
}

#[tokio::test]
async fn a_meal_and_its_leftovers_move_forward_together() {
    let (f, _g) = fixture!();
    let app = simmer::routes::app(f.svc.clone());
    let v = set(&app, json!({"add": [{"day": MON, "recipe": "leek-soup", "ref": "m"}, {"day": TUE, "leftover_of": "m"}]})).await;
    let (meal, left) = (s(&v["added"][0]["id"]), s(&v["added"][1]["id"]));

    // one at a time, either order is refused: the meal would pass its leftovers, or the
    // leftovers come before their meal
    let e = fail(&app, "meal_plan_set", json!({"update": [{"id": meal, "day": THU}]})).await;
    assert_eq!((s(&e["reason"]), s(&e["row"]), s(&e["day"])), ("after_leftovers".into(), "update[0]".into(), TUE.into()), "{e}");
    // the same call with the leftovers still before the meal afterwards: refused, nothing moved
    let e = fail(&app, "meal_plan_set", json!({"update": [{"id": left, "day": WED}, {"id": meal, "day": THU}]})).await;
    assert_eq!(s(&e["code"]), "bad_request", "{e}");
    assert!(["after_leftovers", "before_meal"].contains(&s(&e["reason"]).as_str()), "{e}");
    assert_eq!(days(&app, MON, THU).await.iter().map(|(_, n)| n.len()).collect::<Vec<_>>(), [1, 1, 0, 0], "the refused call changed nothing");

    // both forward in one call, in either order of the rows
    let v = set(&app, json!({"update": [{"id": meal, "day": THU}, {"id": left, "day": FRI}]})).await;
    let up = v["updated"].as_array().unwrap();
    assert_eq!((s(&up[0]["day"]), s(&up[1]["day"]), s(&up[1]["leftover_of_day"])), (THU.into(), FRI.into(), THU.into()), "{v}");
    let v = set(&app, json!({"update": [{"id": left, "day": WED}, {"id": meal, "day": TUE}]})).await;
    assert_eq!(s(&v["updated"][0]["leftover_of_day"]), TUE, "{v}");
    assert_eq!(days(&app, MON, FRI).await.iter().map(|(_, n)| n.len()).collect::<Vec<_>>(), [0, 1, 1, 0, 0]);
}

#[tokio::test]
async fn at_most_one_hundred_rows() {
    let (f, _g) = fixture!();
    let app = simmer::routes::app(f.svc.clone());
    // 40 a day at most (docs/MEAL_PLAN.md section 4): the rows go on Monday, Tuesday and Wednesday
    let week = [MON, TUE, WED];
    let rows = |n: usize| (0..n).map(|i| json!({"day": week[i / 40], "note": format!("note {i}")})).collect::<Vec<_>>();
    let e = fail(&app, "meal_plan_set", json!({"add": rows(101)})).await;
    assert!(s(&e["code"]) == "bad_request" && s(&e["message"]).contains("100"), "{e}");
    let e = fail(&app, "meal_plan_set", json!({"add": rows(60), "remove": (0..41).map(|_| uuid::Uuid::new_v4().to_string()).collect::<Vec<_>>()})).await;
    assert!(s(&e["message"]).contains("100"), "the rows count together: {e}");
    assert_eq!(live_entries(&f.svc.pool).await, 0);
    let v = set(&app, json!({"add": rows(100)})).await;
    assert_eq!(v["added"].as_array().unwrap().len(), 100);
    let names: Vec<String> = days(&app, MON, WED).await.into_iter().flat_map(|(_, n)| n).collect();
    assert_eq!((names.len(), names[0].as_str(), names[99].as_str()), (100, "note 0", "note 99"));
}

#[tokio::test]
async fn a_retry_with_the_same_key_answers_the_first_result() {
    let (f, _g) = fixture!();
    let app = simmer::routes::app(f.svc.clone());
    let args = json!({"idempotency_key": "plan-week-51", "add": [{"day": MON, "recipe": "leek-soup", "ref": "m"}, {"day": TUE, "leftover_of": "m"}]});
    let first = set(&app, args.clone()).await;
    let again = set(&app, args.clone()).await;
    assert_eq!(again["replayed"], true, "{again}");
    assert_eq!((&again["added"], &again["change"]), (&first["added"], &first["change"]), "the same ids and change");
    assert_eq!(live_entries(&f.svc.pool).await, 2, "nothing was planned twice");
    // the same key with another request
    let mut other = args.clone();
    other["add"][0]["day"] = json!(WED);
    let e = fail(&app, "meal_plan_set", other).await;
    assert_eq!(s(&e["code"]), "idempotency_key_reused", "{e}");
    // a removal is a write of its own under a new key, and its retry also answers the first result
    let rm = json!({"idempotency_key": "clear-monday", "remove": [first["added"][1]["id"], first["added"][0]["id"]]});
    let a = set(&app, rm.clone()).await;
    let b = set(&app, rm).await;
    assert_eq!((&a["removed"], &a["change"], &b["replayed"]), (&b["removed"], &b["change"], &json!(true)));
    assert_eq!(live_entries(&f.svc.pool).await, 0);
}

#[tokio::test]
async fn a_failing_row_rolls_the_whole_call_back() {
    let (f, _g) = fixture!();
    let app = simmer::routes::app(f.svc.clone());
    let v = set(&app, json!({"add": [{"day": MON, "recipe": "leek-soup"}, {"day": MON, "note": "Bread"}]})).await;
    let (soup, bread) = (s(&v["added"][0]["id"]), s(&v["added"][1]["id"]));
    let change = v["change"].as_i64().unwrap();
    let before = days(&app, MON, TUE).await;

    // the last update has an old revision: the remove, the first update and the adds are undone
    let e = fail(
        &app,
        "meal_plan_set",
        json!({"remove": [bread], "update": [{"id": soup, "day": TUE}, {"id": soup}], "add": [{"day": TUE, "note": "x"}]}),
    )
    .await;
    assert!(s(&e["message"]).contains("twice"), "an entry named twice is refused before anything runs: {e}");
    let e = fail(
        &app,
        "meal_plan_set",
        json!({"remove": [bread], "update": [{"id": soup, "day": TUE, "expected_revision": 7}], "add": [{"day": TUE, "note": "x"}]}),
    )
    .await;
    assert_eq!((s(&e["code"]), s(&e["row"]), &e["revision"]), ("conflict".into(), "update[0]".into(), &json!(1)), "{e}");
    assert_eq!(days(&app, MON, TUE).await, before);
    // an add that fails after a remove and an update have run
    let e = fail(&app, "meal_plan_set", json!({"remove": [bread], "update": [{"id": soup, "day": TUE}], "add": [{"day": TUE, "recipe": "no-such-recipe"}]})).await;
    assert_eq!((s(&e["code"]), s(&e["message"]).starts_with("add[0]: ")), ("not_found".into(), true), "{e}");
    let e = fail(&app, "meal_plan_set", json!({"remove": [bread], "update": [{"id": soup, "day": TUE}], "add": [{"day": TUE, "leftover_of": bread}]})).await;
    assert_eq!((s(&e["reason"]), s(&e["row"])), ("not_a_meal".into(), "add[0]".into()), "{e}");
    // a removal of an entry that is not there
    let e = fail(&app, "meal_plan_set", json!({"update": [{"id": soup, "day": TUE}], "remove": [uuid::Uuid::new_v4().to_string()]})).await;
    assert_eq!((s(&e["code"]), s(&e["message"]).starts_with("remove[0]: ")), ("not_found".into(), true), "{e}");
    assert_eq!(days(&app, MON, TUE).await, before, "every refused call left the plan as it was");
    let now = call(&app, "meal_plan_get", json!({"from": MON, "to": MON})).await;
    assert_eq!(now["change"].as_i64().unwrap(), change, "and the change counter too");
    assert_eq!(now["days"][0]["entries"][0]["revision"], 1);
}

#[tokio::test]
async fn the_shelf_the_tick_and_the_shift_over_mcp() {
    let (f, _g) = fixture!();
    let app = simmer::routes::app(f.svc.clone());
    // the shelf by day null; leaving day out of an update keeps the day; done ticks
    let made = set(&app, json!({"add": [{"day": null, "recipe": "leek-soup"}, {"day": MON, "recipe": "garlic-pasta", "ref": "p"}, {"day": TUE, "leftover_of": "p"}]})).await;
    let (soup, pasta) = (s(&made["added"][0]["id"]), s(&made["added"][1]["id"]));
    assert!(made["added"][0]["day"].is_null(), "{made}");
    let v = set(&app, json!({"update": [{"id": pasta, "done": true}]})).await;
    assert_eq!((&v["updated"][0]["done"], &v["updated"][0]["day"]), (&json!(true), &json!(MON)), "{v}");
    let v = call(&app, "meal_plan_get", json!({"from": MON, "to": TUE})).await;
    assert_eq!((v["shelf"].as_array().unwrap().len(), s(&v["shelf"][0]["id"]), &v["shelf"][0]["done"]), (1, soup.clone(), &json!(false)), "{v}");
    assert_eq!(v["days"][0]["entries"][0]["done"], true, "{v}");
    // a meal sent to the shelf in a call takes its leftovers off, and says so
    let v = set(&app, json!({"update": [{"id": pasta, "day": null}]})).await;
    assert_eq!((v["removed_leftovers"].as_array().unwrap().len(), &v["updated"][0]["done"]), (1, &json!(false)), "{v}");
    let e = fail(&app, "meal_plan_set", json!({"add": [{"day": WED, "leftover_of": soup}]})).await;
    assert_eq!((s(&e["code"]), s(&e["reason"]), s(&e["row"])), ("bad_request".into(), "meal_on_shelf".into(), "add[0]".into()), "{e}");

    // the shift: a free day gets the same answer as the page, then the assistant sends `reach`
    set(&app, json!({"add": [{"day": MON, "recipe": "leek-soup"}, {"day": WED, "recipe": "garlic-pasta"}]})).await;
    let e = fail(&app, "meal_plan_shift", json!({"from": MON})).await;
    assert_eq!((s(&e["code"]), s(&e["free_day"]), &e["before"], &e["after"]), ("choice_needed".into(), TUE.into(), &json!(1), &json!(1)), "{e}");
    let v = call(&app, "meal_plan_shift", json!({"from": MON, "reach": "all", "idempotency_key": "mcp-shift-1"})).await;
    assert_eq!((v["moved"].as_array().unwrap().len(), s(&v["up_to"])), (2, THU.into()), "{v}");
    let again = call(&app, "meal_plan_shift", json!({"from": MON, "reach": "all", "idempotency_key": "mcp-shift-1"})).await;
    assert_eq!(again["replayed"], true);
    assert_eq!((day(&app, TUE).await, day(&app, THU).await), (vec!["Leek soup".to_string()], vec!["Garlic pasta".to_string()]));
}
