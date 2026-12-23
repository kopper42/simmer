//! The meal plan, storage and web API (docs/MEAL_PLAN.md, sections 3 and 4), through the HTTP
//! router with its gate, on both backends: entries of the three kinds, places in a day and the
//! renumbering of a day, moves, the leftovers rules for both entries, leftovers of a removed
//! meal, remove and restore, revisions, idempotent retries of every write, the range limits,
//! polling, the picker's recent recipes, the hourly clean-up, and two writers at once with a
//! read in between.
//!
//! Who may call the routes is `tests/access_rules.rs`; the switch is `tests/feature_switches.rs`.
//! Needs TEST_DATABASE_URL (skips without it). The tests share the database, so each holds
//! `DB_LOCK` and starts by emptying the plan's tables.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use common::session::{self, Login};
use common::{Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::AppService;
use tower::ServiceExt;

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @leeks{3}.\n";
const PASTA: &str = "---\ntitle: Garlic pasta\nservings: 2\n---\n\nCook @pasta{200%g} with @garlic{4%cloves}.\n";
const BREAD: &str = "---\ntitle: Flat bread\n---\n\nMix @flour{500%g} and @water{300%ml}.\n";

macro_rules! fixture {
    () => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("leek-soup.cook", SOUP), ("garlic-pasta.cook", PASTA), ("flat-bread.cook", BREAD)], |c: &mut Config| c.meal_plan.enabled = true).await {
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

/// The plan's entries and the write records emptied (the counter row stays: the tests compare
/// with the value they find).
async fn wipe(pool: &Pool) {
    let tables = [t(pool, "shopping_list_plan_declined"), t(pool, "meal_plan_entry"), t(pool, "shopping_list_write")];
    let refs: Vec<&str> = tables.iter().map(String::as_str).collect();
    testing::truncate(pool, &refs, "CASCADE").await;
}

#[derive(Clone)]
struct Web {
    app: Router,
    login: Login,
}

fn web(svc: &AppService) -> Web {
    let (svc, login) = session::offline(svc, session::USER, false);
    Web { app: simmer::routes::app(svc), login }
}

impl Web {
    async fn send(&self, method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        for (k, v) in self.login.headers() {
            b = b.header(k, v);
        }
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let resp = self.app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        self.send(method, uri, &[], body).await
    }

    async fn ok(&self, method: &str, uri: &str, body: Value) -> Value {
        let (s, v) = self.call(method, uri, body).await;
        assert!(s.is_success(), "{method} {uri}: {s} {v}");
        v
    }

    /// Add an entry; its view.
    async fn add(&self, body: Value) -> Value {
        let (s, v) = self.call("POST", "/api/meal-plan/entries", body.clone()).await;
        assert_eq!(s, StatusCode::CREATED, "{body}: {v}");
        v["entry"].clone()
    }

    async fn patch(&self, id: &Value, body: Value) -> (StatusCode, Value) {
        self.call("PATCH", &format!("/api/meal-plan/entries/{}", id.as_str().unwrap()), body).await
    }

    async fn range(&self, from: &str, to: &str) -> Value {
        self.ok("GET", &format!("/api/meal-plan?from={from}&to={to}"), Value::Null).await
    }

    /// The titles (or notes) of a day, in order.
    async fn day(&self, day: &str) -> Vec<String> {
        let v = self.range(day, day).await;
        v["entries"].as_array().unwrap().iter().map(|e| if e["kind"] == "note" { e["note"].as_str().unwrap().to_string() } else { e["title"].as_str().unwrap().to_string() }).collect()
    }
}

const MON: &str = "2026-12-21";
const TUE: &str = "2026-12-22";
const WED: &str = "2026-12-23";
const THU: &str = "2026-12-24";

#[tokio::test]
async fn entries_of_the_three_kinds_and_a_week_read() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let start = w.range(MON, MON).await["change"].as_i64().unwrap();

    // a recipe with its own servings, one for some servings, one planned by factor
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    assert_eq!((&soup["kind"], &soup["title"], &soup["servings"], &soup["base_servings"], &soup["factor"]), (&json!("recipe"), &json!("Leek soup"), &json!(4.0), &json!(4.0), &json!(1.0)), "{soup}");
    assert_eq!((&soup["day"], &soup["revision"], &soup["recipe_deleted"], &soup["leftover_of"]), (&json!(MON), &json!(1), &json!(false), &Value::Null), "{soup}");
    assert!(soup["recipe"].as_str().unwrap().len() == 36, "the recipe's id: {soup}");
    let pasta = w.add(json!({"day": TUE, "recipe": "garlic-pasta", "servings": 3})).await;
    assert_eq!((&pasta["servings"], &pasta["factor"]), (&json!(3.0), &json!(1.5)), "{pasta}");
    let bread = w.add(json!({"day": TUE, "recipe": "flat-bread", "factor": 2})).await;
    assert_eq!((&bread["servings"], &bread["base_servings"], &bread["factor"]), (&Value::Null, &Value::Null, &json!(2.0)), "{bread}");
    let (s, e) = w.call("POST", "/api/meal-plan/entries", json!({"day": TUE, "recipe": "flat-bread", "servings": 2})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "no servings to scale from: {e}");
    assert!(e["error"]["message"].as_str().unwrap().contains("send `factor`"), "{e}");

    // leftovers on a later day, with the day of their meal; a note
    let left = w.add(json!({"day": WED, "leftover_of": soup["id"]})).await;
    assert_eq!((&left["kind"], &left["title"], &left["recipe"], &left["leftover_of"], &left["leftover_of_day"]), (&json!("leftover"), &json!("Leek soup"), &soup["recipe"], &soup["id"], &json!(MON)), "{left}");
    assert_eq!((&left["servings"], &left["factor"]), (&Value::Null, &Value::Null), "leftovers have no servings: {left}");
    let note = w.add(json!({"day": WED, "note": "  Eating   out "})).await;
    assert_eq!((&note["kind"], &note["note"], &note["recipe"], &note["title"]), (&json!("note"), &json!("Eating out"), &Value::Null, &json!("")), "{note}");

    // the week, by day and position, and the change counter of the five writes
    let v = w.range(MON, "2026-12-27").await;
    assert_eq!((&v["from"], &v["to"], &v["change"]), (&json!(MON), &json!("2026-12-27"), &json!(start + 5)), "{v}");
    let kinds: Vec<(String, String)> = v["entries"].as_array().unwrap().iter().map(|e| (e["day"].as_str().unwrap().to_string(), e["kind"].as_str().unwrap().to_string())).collect();
    assert_eq!(kinds, [(MON, "recipe"), (TUE, "recipe"), (TUE, "recipe"), (WED, "leftover"), (WED, "note")].map(|(a, b)| (a.to_string(), b.to_string())));
    // a week without the meal still names the meal's day
    let v = w.range(WED, WED).await;
    assert_eq!(v["entries"][0]["leftover_of_day"], MON, "{v}");

    // what is refused
    for (body, needle) in [
        (json!({"day": MON}), "exactly one"),
        (json!({"day": MON, "recipe": "leek-soup", "note": "x"}), "exactly one"),
        (json!({"day": MON, "note": "x", "servings": 2}), "belong to a recipe"),
        (json!({"day": "21.12.2026", "note": "x"}), "not a date"),
        (json!({"note": "x"}), "required"),
        (json!({"day": MON, "note": "x".repeat(501)}), "at most 500"),
    ] {
        let (s, e) = w.call("POST", "/api/meal-plan/entries", body.clone()).await;
        assert_eq!((s, e["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request")), "{body}: {e}");
        assert!(e["error"]["message"].as_str().unwrap().contains(needle), "{body}: {e}");
    }
    let (s, e) = w.call("POST", "/api/meal-plan/entries", json!({"day": MON, "recipe": "no-such-recipe"})).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{e}");
}

#[tokio::test]
async fn the_range_limits() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    // 92 days are one read, 93 are not; the end before the start is refused
    assert!(w.range("2026-12-01", "2027-03-02").await["entries"].is_array());
    let (s, e) = w.call("GET", "/api/meal-plan?from=2026-12-01&to=2027-03-03", Value::Null).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    assert!(e["error"]["message"].as_str().unwrap().contains("at most 92 days; this range has 93"), "{e}");
    let (s, _) = w.call("GET", "/api/meal-plan?from=2026-12-10&to=2026-12-09", Value::Null).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, e) = w.call("GET", "/api/meal-plan?from=tomorrow&to=2026-12-09", Value::Null).await;
    assert_eq!((s, e["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request")), "{e}");
    // without dates: the server's today and the six days after
    let v = w.ok("GET", "/api/meal-plan", Value::Null).await;
    let today = chrono::Local::now().date_naive();
    assert_eq!((&v["from"], &v["to"]), (&json!(today.to_string()), &json!((today + chrono::Duration::days(6)).to_string())), "{v}");
}

#[tokio::test]
async fn places_in_a_day_moves_and_renumbering() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let a = w.add(json!({"day": MON, "note": "A"})).await;
    let b = w.add(json!({"day": MON, "note": "B"})).await;
    let c = w.add(json!({"day": MON, "note": "C"})).await;
    assert_eq!((a["position"].as_f64(), b["position"].as_f64(), c["position"].as_f64()), (Some(1.0), Some(2.0), Some(3.0)));
    assert_eq!(w.day(MON).await, ["A", "B", "C"]);

    // before, after, and neither (the end of the day)
    let (s, v) = w.patch(&c["id"], json!({"before": a["id"]})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["entry"]["revision"], 2);
    assert_eq!(w.day(MON).await, ["C", "A", "B"]);
    w.patch(&c["id"], json!({"after": a["id"]})).await;
    assert_eq!(w.day(MON).await, ["A", "C", "B"]);
    w.patch(&a["id"], json!({"day": MON, "after": b["id"]})).await;
    assert_eq!(w.day(MON).await, ["C", "B", "A"]);
    // the same day alone moves nothing; another day alone puts it at the end there
    let (s, v) = w.patch(&c["id"], json!({"day": MON})).await;
    assert_eq!((s, w.day(MON).await), (StatusCode::OK, vec!["C".to_string(), "B".into(), "A".into()]), "{v}");
    let d = w.add(json!({"day": TUE, "note": "D"})).await;
    w.patch(&c["id"], json!({"day": TUE})).await;
    assert_eq!((w.day(MON).await, w.day(TUE).await), (vec!["B".to_string(), "A".into()], vec!["D".to_string(), "C".into()]));
    // to another day, in front of an entry there
    w.patch(&b["id"], json!({"day": TUE, "before": d["id"]})).await;
    assert_eq!(w.day(TUE).await, ["B", "D", "C"]);

    // a neighbour on another day, or gone: 409 with the day as it is
    let (s, e) = w.patch(&a["id"], json!({"day": MON, "before": d["id"]})).await;
    assert_eq!((s, e["error"]["code"].as_str(), e["error"]["reason"].as_str(), e["error"]["day"].as_str()), (StatusCode::CONFLICT, Some("conflict"), Some("neighbour_moved"), Some(MON)), "{e}");
    assert_eq!(e["error"]["entries"].as_array().unwrap().len(), 1, "{e}");
    let (s, _) = w.patch(&a["id"], json!({"before": "00000000-0000-4000-8000-000000000000"})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, e) = w.patch(&a["id"], json!({"before": d["id"], "after": c["id"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    let (s, e) = w.patch(&a["id"], json!({"before": a["id"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    let (s, e) = w.patch(&a["id"], json!({})).await;
    assert!(s == StatusCode::BAD_REQUEST && e["error"]["message"].as_str().unwrap().contains("nothing to change"), "{e}");

    // halving until the gap is too small renumbers the day, and the order holds
    let x = w.add(json!({"day": THU, "note": "X"})).await;
    let y = w.add(json!({"day": THU, "note": "Y"})).await;
    let z = w.add(json!({"day": THU, "note": "Z"})).await;
    let mut want = vec!["X".to_string(), "Y".into(), "Z".into()];
    for i in 0..60 {
        // Z and Y take turns to go right behind X, always into the narrowing gap
        let mover = if i % 2 == 0 { &z } else { &y };
        let (s, v) = w.patch(&mover["id"], json!({"after": x["id"]})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let m = if i % 2 == 0 { "Z" } else { "Y" };
        want.retain(|n| n != m);
        want.insert(1, m.to_string());
        assert_eq!(w.day(THU).await, want, "after move {i}");
    }
    let positions: Vec<f64> = w.range(THU, THU).await["entries"].as_array().unwrap().iter().map(|e| e["position"].as_f64().unwrap()).collect();
    // sixty halvings would leave a gap of 2^-60; renumbering keeps it near the limit (1e-6) or above
    assert!(positions.windows(2).all(|p| p[1] - p[0] >= 4e-7), "the day was renumbered: {positions:?}");
}

#[tokio::test]
async fn the_leftovers_rules_for_both_entries() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let meal = w.add(json!({"day": TUE, "recipe": "leek-soup"})).await;
    // the same day is fine; the day before is not, and names the meal's day
    let same = w.add(json!({"day": TUE, "leftover_of": meal["id"]})).await;
    let (s, e) = w.call("POST", "/api/meal-plan/entries", json!({"day": MON, "leftover_of": meal["id"]})).await;
    assert_eq!((s, e["error"]["code"].as_str(), e["error"]["reason"].as_str(), e["error"]["day"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request"), Some("before_meal"), Some(TUE)), "{e}");
    assert_eq!(e["error"]["entry"], meal["id"]);
    let later = w.add(json!({"day": THU, "leftover_of": meal["id"]})).await;

    // leftovers of something that is not a recipe entry
    let note = w.add(json!({"day": MON, "note": "Pizza"})).await;
    for of in [note["id"].clone(), same["id"].clone(), json!("00000000-0000-4000-8000-000000000000"), json!("nonsense")] {
        let (s, e) = w.call("POST", "/api/meal-plan/entries", json!({"day": THU, "leftover_of": of})).await;
        assert_eq!((s, e["error"]["reason"].as_str()), (StatusCode::BAD_REQUEST, Some("not_a_meal")), "{of}: {e}");
    }

    // moving the leftovers before the meal is refused; to a later day is fine
    let (s, e) = w.patch(&later["id"], json!({"day": MON})).await;
    assert_eq!((s, e["error"]["reason"].as_str(), e["error"]["day"].as_str()), (StatusCode::BAD_REQUEST, Some("before_meal"), Some(TUE)), "{e}");
    // moving the meal after its earliest leftovers is refused, naming their day
    let (s, e) = w.patch(&meal["id"], json!({"day": WED})).await;
    assert_eq!((s, e["error"]["reason"].as_str(), e["error"]["day"].as_str(), &e["error"]["entry"]), (StatusCode::BAD_REQUEST, Some("after_leftovers"), Some(TUE), &same["id"]), "{e}");
    // the leftovers are moved first, then the meal may follow; earlier is always fine
    w.patch(&same["id"], json!({"day": WED})).await;
    let (s, v) = w.patch(&meal["id"], json!({"day": WED})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = w.patch(&meal["id"], json!({"day": MON})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    // a reorder within the day is checked too, and allowed
    let (s, v) = w.patch(&same["id"], json!({"day": MON, "before": meal["id"]})).await;
    assert_eq!(s, StatusCode::OK, "leftovers on the meal's day, even in front of it: {v}");
    // the leftovers name the meal's new day
    let v = w.range(THU, THU).await;
    assert_eq!(v["entries"][0]["leftover_of_day"], MON, "{v}");
}

#[tokio::test]
async fn remove_and_restore_and_leftovers_of_a_removed_meal() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let meal = w.add(json!({"day": TUE, "recipe": "garlic-pasta"})).await;
    let left = w.add(json!({"day": WED, "leftover_of": meal["id"]})).await;
    let start = w.range(MON, MON).await["change"].as_i64().unwrap();

    let id = meal["id"].as_str().unwrap();
    let v = w.ok("DELETE", &format!("/api/meal-plan/entries/{id}"), Value::Null).await;
    assert_eq!((&v["removed"], &v["change"]), (&meal["id"], &json!(start + 1)), "{v}");
    // not shown; the leftovers stay, without their meal's day, and may now go anywhere
    assert_eq!(w.day(TUE).await, Vec::<String>::new());
    let wed = w.range(WED, WED).await;
    assert_eq!((&wed["entries"][0]["leftover_of"], &wed["entries"][0]["leftover_of_day"], &wed["entries"][0]["title"]), (&meal["id"], &Value::Null, &json!("Garlic pasta")), "{wed}");
    // a removed entry cannot be changed, and no new leftovers can name it
    let (s, _) = w.patch(&meal["id"], json!({"servings": 4})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, e) = w.call("POST", "/api/meal-plan/entries", json!({"day": WED, "leftover_of": meal["id"]})).await;
    assert_eq!((s, e["error"]["reason"].as_str()), (StatusCode::BAD_REQUEST, Some("not_a_meal")), "{e}");
    // removing it again changes nothing
    let v = w.ok("DELETE", &format!("/api/meal-plan/entries/{id}"), Value::Null).await;
    assert_eq!(v["change"], start + 1, "{v}");

    // Undo: the same entry, with its id and its leftovers
    let v = w.ok("POST", &format!("/api/meal-plan/entries/{id}/restore"), Value::Null).await;
    assert_eq!((&v["entry"]["id"], &v["entry"]["day"], &v["change"]), (&meal["id"], &json!(TUE), &json!(start + 2)), "{v}");
    assert_eq!(v["entry"]["revision"], 3, "removed and restored: {v}");
    assert_eq!(w.range(WED, WED).await["entries"][0]["leftover_of_day"], TUE);
    // restoring an entry that is there answers it as it is
    let again = w.ok("POST", &format!("/api/meal-plan/entries/{id}/restore"), Value::Null).await;
    assert_eq!((&again["entry"]["revision"], &again["change"]), (&json!(3), &json!(start + 2)), "{again}");

    // the leftovers moved before a removed meal: restoring the meal is refused
    w.ok("DELETE", &format!("/api/meal-plan/entries/{id}"), Value::Null).await;
    let (s, v) = w.patch(&left["id"], json!({"day": MON})).await;
    assert_eq!(s, StatusCode::OK, "the meal is removed: {v}");
    let (s, e) = w.call("POST", &format!("/api/meal-plan/entries/{id}/restore"), Value::Null).await;
    assert_eq!((s, e["error"]["reason"].as_str(), e["error"]["day"].as_str()), (StatusCode::BAD_REQUEST, Some("after_leftovers"), Some(MON)), "{e}");

    // unknown ids
    for (m, uri) in [("DELETE", "/api/meal-plan/entries/00000000-0000-4000-8000-000000000000"), ("POST", "/api/meal-plan/entries/nope/restore"), ("PATCH", "/api/meal-plan/entries/nope")] {
        let (s, e) = w.call(m, uri, json!({"note": "x"})).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{m} {uri}: {e}");
    }
}

#[tokio::test]
async fn servings_notes_and_revisions() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let note = w.add(json!({"day": MON, "note": "Guests"})).await;
    let left = w.add(json!({"day": TUE, "leftover_of": soup["id"]})).await;

    let (s, v) = w.patch(&soup["id"], json!({"servings": 6, "expected_revision": 1})).await;
    assert_eq!((s, &v["entry"]["servings"], &v["entry"]["factor"], &v["entry"]["revision"]), (StatusCode::OK, &json!(6.0), &json!(1.5), &json!(2)), "{v}");
    let (s, v) = w.patch(&soup["id"], json!({"factor": 0.5})).await;
    assert_eq!((s, &v["entry"]["servings"], &v["entry"]["base_servings"]), (StatusCode::OK, &json!(2.0), &json!(4.0)), "{v}");
    // a revision that is not the entry's is a conflict with the current one
    let (s, e) = w.patch(&soup["id"], json!({"servings": 8, "expected_revision": 1})).await;
    assert_eq!((s, e["error"]["code"].as_str(), &e["error"]["revision"], &e["error"]["id"]), (StatusCode::CONFLICT, Some("conflict"), &json!(3), &soup["id"]), "{e}");
    // what belongs to another kind
    let (s, _) = w.patch(&note["id"], json!({"servings": 2})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = w.patch(&left["id"], json!({"factor": 2})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = w.patch(&soup["id"], json!({"note": "x"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, v) = w.patch(&note["id"], json!({"note": "Guests at eight"})).await;
    assert_eq!((s, &v["entry"]["note"]), (StatusCode::OK, &json!("Guests at eight")), "{v}");
    let (s, _) = w.patch(&note["id"], json!({"note": "  "})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a note is not empty");
}

#[tokio::test]
async fn idempotent_retries_of_every_write() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let k = |name: &str| format!("mp-test-{name}-0001");

    // create
    let body = json!({"day": MON, "recipe": "leek-soup"});
    let (s1, a) = w.send("POST", "/api/meal-plan/entries", &[("idempotency-key", &k("create"))], body.clone()).await;
    let (s2, b) = w.send("POST", "/api/meal-plan/entries", &[("idempotency-key", &k("create"))], body.clone()).await;
    assert_eq!((s1, s2), (StatusCode::CREATED, StatusCode::CREATED));
    assert_eq!((&a["entry"]["id"], &a["change"], &b["replayed"]), (&b["entry"]["id"], &b["change"], &json!(true)), "{a} {b}");
    assert_eq!(w.day(MON).await.len(), 1, "planned once");
    // the same key with another request
    let (s, e) = w.send("POST", "/api/meal-plan/entries", &[("idempotency-key", &k("create"))], json!({"day": TUE, "recipe": "leek-soup"})).await;
    assert_eq!((s, e["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("idempotency_key_reused")), "{e}");
    let id = a["entry"]["id"].as_str().unwrap().to_string();

    // update, remove, restore
    let uri = format!("/api/meal-plan/entries/{id}");
    for (m, u, body, name) in [
        ("PATCH", uri.clone(), json!({"servings": 2}), "update"),
        ("DELETE", uri.clone(), Value::Null, "remove"),
        ("POST", format!("{uri}/restore"), Value::Null, "restore"),
    ] {
        let (s1, a) = w.send(m, &u, &[("idempotency-key", &k(name))], body.clone()).await;
        let (s2, b) = w.send(m, &u, &[("idempotency-key", &k(name))], body.clone()).await;
        assert!(s1.is_success() && s2.is_success(), "{m} {u}: {a} {b}");
        assert_eq!(b["replayed"], true, "{name}: {b}");
        assert_eq!(a["change"], b["change"], "{name}: the first result answered again");
    }
    let v = w.range(MON, MON).await;
    assert_eq!((&v["entries"][0]["revision"], &v["entries"][0]["servings"]), (&json!(4), &json!(2.0)), "each write once: {v}");

    // a key used for a shopping write is refused, not replayed
    testing::execute(
        &f.svc.pool,
        &format!("INSERT INTO {} (key, caller, request_hash, result) VALUES ($1, $2, 'shopping-hash', '{{}}')", t(&f.svc.pool, "shopping_list_write")),
        &["mp-test-shop-0001", "user:tester"],
    )
    .await;
    let callers = testing::strings(&f.svc.pool, &format!("SELECT DISTINCT caller FROM {}", t(&f.svc.pool, "shopping_list_write")), &[]).await;
    let caller = callers.iter().find(|c| c.as_str() != "user:tester").cloned().unwrap_or_else(|| "user:tester".into());
    testing::execute(&f.svc.pool, &format!("UPDATE {} SET caller = $1 WHERE key = 'mp-test-shop-0001'", t(&f.svc.pool, "shopping_list_write")), &[&caller]).await;
    let (s, e) = w.send("POST", "/api/meal-plan/entries", &[("idempotency-key", "mp-test-shop-0001")], json!({"day": WED, "note": "x"})).await;
    assert_eq!((s, e["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("idempotency_key_reused")), "{e}");
}

#[tokio::test]
async fn polling_and_recent_recipes() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let start = w.ok("GET", "/api/meal-plan/changes?since=0", Value::Null).await["change"].as_i64().unwrap();
    let v = w.ok("GET", &format!("/api/meal-plan/changes?since={start}"), Value::Null).await;
    assert_eq!((&v["change"], &v["changed"]), (&json!(start), &json!(false)));
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let v = w.ok("GET", &format!("/api/meal-plan/changes?since={start}"), Value::Null).await;
    assert_eq!((&v["change"], &v["changed"]), (&json!(start + 1), &json!(true)));

    // the recipes planned most recently, each once, newest day first; leftovers and notes do
    // not count, nor removed entries
    w.add(json!({"day": WED, "recipe": "garlic-pasta"})).await;
    w.add(json!({"day": THU, "recipe": "leek-soup"})).await;
    w.add(json!({"day": THU, "leftover_of": soup["id"]})).await;
    let bread = w.add(json!({"day": "2026-12-28", "recipe": "flat-bread"})).await;
    w.ok("DELETE", &format!("/api/meal-plan/entries/{}", bread["id"].as_str().unwrap()), Value::Null).await;
    let v = w.ok("GET", "/api/meal-plan/recent", Value::Null).await;
    let got: Vec<(String, String)> = v["recipes"].as_array().unwrap().iter().map(|r| (r["title"].as_str().unwrap().to_string(), r["day"].as_str().unwrap().to_string())).collect();
    assert_eq!(got, [("Leek soup".to_string(), THU.to_string()), ("Garlic pasta".into(), WED.into())], "{v}");
    assert!(v["recipes"][0]["recipe"].as_str().unwrap().len() == 36, "{v}");
    let v = w.ok("GET", "/api/meal-plan/recent?limit=1", Value::Null).await;
    assert_eq!(v["recipes"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_deleted_recipe_keeps_its_card() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let pasta = w.add(json!({"day": MON, "recipe": "garlic-pasta"})).await;
    // the entry names a recipe the collection does not have (as after a delete)
    let other = "11111111-2222-4333-8444-555555555555";
    testing::execute(&f.svc.pool, &format!("UPDATE {} SET recipe_id = $1", t(&f.svc.pool, "meal_plan_entry")), &[other]).await;
    let v = w.range(MON, MON).await;
    let e = &v["entries"][0];
    assert_eq!((&e["recipe"], &e["title"], &e["recipe_deleted"], &e["image"]), (&json!(other), &json!("Garlic pasta"), &json!(true), &Value::Null), "{v}");
    // it can still be moved and removed, and is not offered by the picker
    let (s, _) = w.patch(&pasta["id"], json!({"day": TUE})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(w.ok("GET", "/api/meal-plan/recent", Value::Null).await["recipes"], json!([]));
}

#[tokio::test]
async fn the_hourly_clean_up_deletes_what_was_removed_a_day_ago() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let pool = f.svc.pool.clone();
    let meal = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let left = w.add(json!({"day": TUE, "leftover_of": meal["id"]})).await;
    let fresh = w.add(json!({"day": TUE, "note": "Removed just now"})).await;
    for e in [&meal, &fresh] {
        w.ok("DELETE", &format!("/api/meal-plan/entries/{}", e["id"].as_str().unwrap()), Value::Null).await;
    }
    // a list that declined the meal (the build of section 5 writes these)
    let list = uuid::Uuid::new_v4().to_string();
    let list = list.as_str();
    let u = |n: usize| pool.pick(&format!("${n}::uuid"), &format!("${n}")).to_string();
    testing::execute(&pool, &format!("INSERT INTO {} (id, name, is_default, created_by) VALUES ({}, 'Groceries', {}, 'alice')", t(&pool, "shopping_list"), u(1), pool.pick("false", "0")), &[list]).await;
    let declined = t(&pool, "shopping_list_plan_declined");
    testing::execute(&pool, &format!("INSERT INTO {declined} (list_id, plan_entry_id, why) VALUES ({}, $2, 'removed')", u(1)), &[list, meal["id"].as_str().unwrap()]).await;
    // the meal was removed two days ago
    let ago = pool.pick("now() - interval '2 days'", "strftime('%Y-%m-%dT%H:%M:%f000Z', 'now', '-2 days')");
    testing::execute(&pool, &format!("UPDATE {} SET removed_at = {ago} WHERE id = {}", t(&pool, "meal_plan_entry"), u(1)), &[meal["id"].as_str().unwrap()]).await;

    let change = w.range(MON, MON).await["change"].as_i64().unwrap();
    assert_eq!(f.svc.meal_plan_prune().await.unwrap(), 1);
    assert_eq!(f.svc.meal_plan_prune().await.unwrap(), 0);
    let entries = t(&pool, "meal_plan_entry");
    assert_eq!(testing::int(&pool, &format!("SELECT count(*) FROM {entries}"), &[]).await, 2, "the fresh removal is kept for Undo");
    assert_eq!(testing::int(&pool, &format!("SELECT count(*) FROM {declined}"), &[]).await, 0);
    // the leftovers stay, without their meal, and name the recipe they reused
    let v = w.range(TUE, TUE).await;
    assert_eq!(v["change"], change + 1, "the clean-up raised the counter: {v}");
    let e = &v["entries"][0];
    assert_eq!((&e["id"], &e["leftover_of"], &e["leftover_of_day"], &e["title"]), (&left["id"], &Value::Null, &Value::Null, &json!("Leek soup")), "{v}");
    // the removed meal cannot be restored any more
    let (s, _) = w.call("POST", &format!("/api/meal-plan/entries/{}/restore", meal["id"].as_str().unwrap()), Value::Null).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    testing::execute(&pool, &format!("DELETE FROM {} WHERE id = {}", t(&pool, "shopping_list"), u(1)), &[list]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_writers_at_once_and_reads_in_between() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let start = w.range(MON, MON).await["change"].as_i64().unwrap();
    // twenty adds to one day from as many writers, with reads in between
    let adds: Vec<_> = (0..20)
        .map(|i| {
            let w = w.clone();
            tokio::spawn(async move { w.call("POST", "/api/meal-plan/entries", json!({"day": MON, "note": format!("n{i}")})).await })
        })
        .collect();
    let reads: Vec<_> = (0..10)
        .map(|_| {
            let w = w.clone();
            tokio::spawn(async move { w.range(MON, MON).await })
        })
        .collect();
    let mut added = vec![];
    for h in adds {
        added.push(h.await.unwrap());
    }
    let mut read = vec![];
    for h in reads {
        read.push(h.await.unwrap());
    }
    assert!(added.iter().all(|(s, _)| *s == StatusCode::CREATED), "{added:?}");
    // every write has its own change number and its own place in the day
    let mut changes: Vec<i64> = added.iter().map(|(_, v)| v["change"].as_i64().unwrap()).collect();
    changes.sort();
    assert_eq!(changes, (start + 1..=start + 20).collect::<Vec<_>>());
    let v = w.range(MON, MON).await;
    let mut positions: Vec<f64> = v["entries"].as_array().unwrap().iter().map(|e| e["position"].as_f64().unwrap()).collect();
    positions.dedup();
    assert_eq!(positions.len(), 20, "{v}");
    // a read never answers a change newer than the entries it answers (Postgres: the same
    // snapshot; SQLite: the counter is read first)
    for r in read {
        let n = r["entries"].as_array().unwrap().len() as i64;
        let c = r["change"].as_i64().unwrap() - start;
        assert!(n >= c, "a read with {n} entries said change {c}: {r}");
        if !f.svc.pool.is_sqlite() {
            assert_eq!(n, c, "one snapshot: {r}");
        }
    }
}
