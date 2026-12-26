//! The second version of the meal plan, storage and web API (docs/MEAL_PLAN.md, section 14):
//! the shelf (entries without a day) and the states of an entry, the tick, the three states of
//! `day` in a `PATCH`, a meal to the shelf and back with its leftovers, "Cooked today" and its
//! Undo, the batch route, and the shift with its free day, its leftovers rule, its limits and
//! its Undo; through the HTTP router with its gate, on both backends.
//!
//! The import of the new states is tests/meal_plan_backup.rs, the build of a list with ticked
//! meals tests/meal_plan_list.rs, the tools tests/meal_plan_mcp.rs. Who may call the routes is
//! tests/access_rules.rs. Needs TEST_DATABASE_URL (skips without it). The tests share the
//! database, so each holds `DB_LOCK` and starts by emptying the plan's tables.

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

    /// Add an entry; its id.
    async fn add(&self, body: Value) -> String {
        let (s, v) = self.call("POST", "/api/meal-plan/entries", body.clone()).await;
        assert_eq!(s, StatusCode::CREATED, "{body}: {v}");
        v["entry"]["id"].as_str().unwrap().to_string()
    }

    async fn patch(&self, id: &str, body: Value) -> (StatusCode, Value) {
        self.call("PATCH", &format!("/api/meal-plan/entries/{id}"), body).await
    }

    async fn patch_ok(&self, id: &str, body: Value) -> Value {
        let (s, v) = self.patch(id, body.clone()).await;
        assert_eq!(s, StatusCode::OK, "{body}: {v}");
        v
    }

    async fn shift(&self, body: Value) -> (StatusCode, Value) {
        self.call("POST", "/api/meal-plan/shift", body).await
    }

    async fn range(&self, from: &str, to: &str) -> Value {
        self.ok("GET", &format!("/api/meal-plan?from={from}&to={to}"), Value::Null).await
    }

    /// `(day, title or note, ticked)` of every entry of the range, in order, then the shelf's
    /// with the day "shelf".
    async fn plan(&self, from: &str, to: &str) -> Vec<(String, String, bool)> {
        let v = self.range(from, to).await;
        let row = |e: &Value| {
            let name = if e["kind"] == "note" { e["note"].as_str().unwrap().to_string() } else if e["kind"] == "leftover" { format!("{} (left)", e["title"].as_str().unwrap()) } else { e["title"].as_str().unwrap().to_string() };
            (e["day"].as_str().unwrap_or("shelf").to_string(), name, !e["done_at"].is_null())
        };
        v["entries"].as_array().unwrap().iter().chain(v["shelf"].as_array().unwrap()).map(row).collect()
    }

    async fn entry(&self, id: &str, from: &str, to: &str) -> Value {
        let v = self.range(from, to).await;
        v["entries"].as_array().unwrap().iter().chain(v["shelf"].as_array().unwrap()).find(|e| e["id"] == id).cloned().unwrap_or(Value::Null)
    }
}

fn p(day: &str, name: &str, done: bool) -> (String, String, bool) {
    (day.to_string(), name.to_string(), done)
}

fn code(v: &Value) -> (&str, &str) {
    (v["error"]["code"].as_str().unwrap_or(""), v["error"]["reason"].as_str().unwrap_or(""))
}

const MON: &str = "2026-12-21";
const TUE: &str = "2026-12-22";
const WED: &str = "2026-12-23";
const THU: &str = "2026-12-24";
const FRI: &str = "2026-12-25";
const SAT: &str = "2026-12-26";
const SUN: &str = "2026-12-27";

// ----- entries: the states of 14.8 ------------------------------------------------------------

#[tokio::test]
async fn the_shelf_holds_recipes_without_a_day_and_the_states_are_kept() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let soup = w.add(json!({"day": null, "recipe": "leek-soup"})).await;
    let pasta = w.add(json!({"day": null, "recipe": "garlic-pasta", "servings": 3})).await;
    let v = w.range(MON, SUN).await;
    assert_eq!(v["entries"], json!([]), "the shelf is not a day: {v}");
    let shelf: Vec<&str> = v["shelf"].as_array().unwrap().iter().map(|e| e["title"].as_str().unwrap()).collect();
    assert_eq!(shelf, ["Leek soup", "Garlic pasta"], "{v}");
    assert_eq!((&v["shelf"][0]["day"], &v["shelf"][0]["done_at"], &v["shelf"][1]["factor"]), (&Value::Null, &Value::Null, &json!(1.5)));
    // the shelf is the same whatever days are read
    assert_eq!(w.range("2027-05-01", "2027-05-01").await["shelf"].as_array().unwrap().len(), 2);

    // what the states refuse
    for (body, needle) in [
        (json!({"day": null, "note": "Out"}), "only a recipe"),
        (json!({"day": null, "leftover_of": soup}), "only a recipe"),
        (json!({"day": MON, "leftover_of": soup}), "on the shelf"),
        (json!({"recipe": "leek-soup"}), "required"),
    ] {
        let (s, e) = w.call("POST", "/api/meal-plan/entries", body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {e}");
        assert!(e["error"]["message"].as_str().unwrap().contains(needle), "{body}: {e}");
    }
    let (_, e) = w.call("POST", "/api/meal-plan/entries", json!({"day": MON, "leftover_of": soup})).await;
    assert_eq!(code(&e), ("bad_request", "meal_on_shelf"), "{e}");
    let note = w.add(json!({"day": MON, "note": "Out"})).await;
    let left_meal = w.add(json!({"day": MON, "recipe": "flat-bread"})).await;
    let left = w.add(json!({"day": TUE, "leftover_of": left_meal})).await;
    for (id, body, needle) in [
        (&note, json!({"day": null}), "only a recipe"),
        (&left, json!({"day": null}), "only a recipe"),
        (&note, json!({"done": true}), "note cannot be ticked"),
        (&soup, json!({"done": true}), "on the shelf cannot be ticked"),
        (&soup, json!({"day": null, "done": true}), "on the shelf cannot be ticked"),
    ] {
        let (s, e) = w.patch(id, body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {e}");
        assert!(e["error"]["message"].as_str().unwrap().contains(needle), "{body}: {e}");
    }

    // places on the shelf: before and after name shelf neighbours; day not sent keeps the place
    w.patch_ok(&pasta, json!({"before": soup})).await;
    assert_eq!(w.plan(MON, MON).await.into_iter().filter(|r| r.0 == "shelf").map(|r| r.1).collect::<Vec<_>>(), ["Garlic pasta", "Leek soup"]);
    let v = w.patch_ok(&pasta, json!({"servings": 4})).await;
    assert_eq!((&v["entry"]["day"], &v["entry"]["servings"]), (&Value::Null, &json!(4.0)), "{v}");
    let (s, e) = w.patch(&pasta, json!({"before": left_meal})).await;
    assert_eq!((s, e["error"]["reason"].as_str()), (StatusCode::CONFLICT, Some("neighbour_moved")), "a day's entry is no shelf neighbour: {e}");

    // a change of servings alone on a meal with leftovers changes nothing else
    let before = w.entry(&left, MON, TUE).await;
    let v = w.patch_ok(&left_meal, json!({"factor": 2})).await;
    assert_eq!((&v["entry"]["day"], &v["removed_leftovers"]), (&json!(MON), &json!([])), "{v}");
    assert_eq!(w.entry(&left, MON, TUE).await, before, "the leftovers are untouched");

    // `recent` does not count a recipe that is only on the shelf
    let v = w.ok("GET", "/api/meal-plan/recent", Value::Null).await;
    let titles: Vec<&str> = v["recipes"].as_array().unwrap().iter().map(|r| r["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Flat bread"], "{v}");
}

#[tokio::test]
async fn a_tick_raises_revision_and_change_and_comes_off_again() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let left = w.add(json!({"day": TUE, "leftover_of": soup})).await;
    let start = w.range(MON, MON).await["change"].as_i64().unwrap();
    let v = w.patch_ok(&soup, json!({"done": true, "expected_revision": 1})).await;
    assert_eq!((v["entry"]["revision"].as_i64(), v["change"].as_i64()), (Some(2), Some(start + 1)), "{v}");
    let at = v["entry"]["done_at"].as_str().unwrap().to_string();
    // ticked again: the time stays; a later day of a ticked meal keeps the tick
    let v = w.patch_ok(&soup, json!({"done": true})).await;
    assert_eq!(v["entry"]["done_at"], json!(at));
    w.patch_ok(&left, json!({"done": true})).await;
    assert_eq!(w.plan(MON, TUE).await, [p(MON, "Leek soup", true), p(TUE, "Leek soup (left)", true)]);
    let pasta = w.add(json!({"day": WED, "recipe": "garlic-pasta"})).await;
    w.patch_ok(&pasta, json!({"done": true})).await;
    w.patch_ok(&pasta, json!({"day": THU})).await;
    assert_eq!(w.plan(WED, THU).await, [p(THU, "Garlic pasta", true)], "a move between days keeps the tick");
    let v = w.patch_ok(&soup, json!({"done": false})).await;
    assert!(v["entry"]["done_at"].is_null(), "{v}");
}

#[tokio::test]
async fn the_shelf_limit_is_forty() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    for _ in 0..40 {
        w.add(json!({"day": null, "recipe": "flat-bread"})).await;
    }
    let (s, e) = w.call("POST", "/api/meal-plan/entries", json!({"day": null, "recipe": "leek-soup"})).await;
    assert_eq!((s, code(&e)), (StatusCode::BAD_REQUEST, ("bad_request", "shelf_full")), "{e}");
    assert_eq!((&e["error"]["entries"], &e["error"]["limit"], &e["error"]["day"]), (&json!(41), &json!(40), &Value::Null), "{e}");
    // a move from a day onto a full shelf is refused too, and nothing changes
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let (s, e) = w.patch(&soup, json!({"day": null})).await;
    assert_eq!((s, code(&e).1), (StatusCode::BAD_REQUEST, "shelf_full"), "{e}");
    assert_eq!(w.entry(&soup, MON, MON).await["day"], MON);
}

#[tokio::test]
async fn day_null_and_day_not_sent_are_two_requests_for_a_key() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let key = [("idempotency-key", "shelf-key-1")];
    let (s, v) = w.send("PATCH", &format!("/api/meal-plan/entries/{soup}"), &key, json!({"servings": 6})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, e) = w.send("PATCH", &format!("/api/meal-plan/entries/{soup}"), &key, json!({"servings": 6, "day": null})).await;
    assert_eq!((s, code(&e).0), (StatusCode::UNPROCESSABLE_ENTITY, "idempotency_key_reused"), "{e}");
    let (_, v) = w.send("PATCH", &format!("/api/meal-plan/entries/{soup}"), &key, json!({"servings": 6})).await;
    assert_eq!(v["replayed"], true, "{v}");
    assert_eq!(w.entry(&soup, MON, MON).await["day"], MON, "the day stayed");
}

// ----- to the shelf and back ------------------------------------------------------------------

#[tokio::test]
async fn a_meal_goes_to_the_shelf_without_its_leftovers_and_comes_back_with_them() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let note = w.add(json!({"day": MON, "note": "After"})).await;
    let l1 = w.add(json!({"day": TUE, "leftover_of": soup})).await;
    let l2 = w.add(json!({"day": WED, "leftover_of": soup})).await;
    w.patch_ok(&soup, json!({"done": true})).await;
    let v = w.patch_ok(&soup, json!({"day": null})).await;
    let mut gone: Vec<String> = v["removed_leftovers"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    gone.sort();
    let mut want = vec![l1.clone(), l2.clone()];
    want.sort();
    assert_eq!(gone, want, "{v}");
    assert_eq!((&v["entry"]["day"], &v["entry"]["done_at"]), (&Value::Null, &Value::Null), "a ticked meal loses its tick: {v}");
    assert_eq!(w.plan(MON, WED).await, [p(MON, "After", false), p("shelf", "Leek soup", false)]);

    // Undo: one PATCH with the old day and neighbour, the leftovers and the tick
    let v = w.patch_ok(&soup, json!({"day": MON, "before": note, "restore_leftovers": [l1, l2], "done": true})).await;
    assert_eq!(v["entry"]["day"], MON);
    assert_eq!(
        w.plan(MON, WED).await,
        [p(MON, "Leek soup", true), p(MON, "After", false), p(TUE, "Leek soup (left)", false), p(WED, "Leek soup (left)", false)]
    );
    // restore_leftovers names only this meal's leftovers, and not while it goes to the shelf
    let other = w.add(json!({"day": TUE, "recipe": "garlic-pasta"})).await;
    let (s, e) = w.patch(&other, json!({"day": TUE, "restore_leftovers": [l1]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    let (s, e) = w.patch(&soup, json!({"day": null, "restore_leftovers": [l1]})).await;
    assert_eq!((s, code(&e).1), (StatusCode::BAD_REQUEST, "meal_on_shelf"), "{e}");

    // restoring removed leftovers alone, while their meal is on the shelf, is refused
    let v = w.patch_ok(&soup, json!({"day": null})).await;
    assert_eq!(v["removed_leftovers"].as_array().unwrap().len(), 2);
    let (s, e) = w.call("POST", &format!("/api/meal-plan/entries/{l1}/restore"), Value::Null).await;
    assert_eq!((s, code(&e).1), (StatusCode::BAD_REQUEST, "meal_on_shelf"), "{e}");
}

#[tokio::test]
async fn the_undo_of_a_move_to_the_shelf_is_refused_as_a_whole_on_a_full_day() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let left = w.add(json!({"day": TUE, "leftover_of": soup})).await;
    w.patch_ok(&soup, json!({"day": null})).await;
    for i in 0..40 {
        w.add(json!({"day": MON, "note": format!("N{i}")})).await;
    }
    let (s, e) = w.patch(&soup, json!({"day": MON, "restore_leftovers": [left]})).await;
    assert_eq!((s, code(&e).1), (StatusCode::BAD_REQUEST, "day_full"), "{e}");
    assert!(w.entry(&soup, MON, TUE).await["day"].is_null(), "the meal stays on the shelf");
    assert!(w.entry(&left, MON, TUE).await.is_null(), "the leftovers stay removed");
    // the leftovers' day full refuses it too
    wipe(&f.svc.pool).await;
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let left = w.add(json!({"day": TUE, "leftover_of": soup})).await;
    w.patch_ok(&soup, json!({"day": null})).await;
    for i in 0..40 {
        w.add(json!({"day": TUE, "note": format!("N{i}")})).await;
    }
    let (s, e) = w.patch(&soup, json!({"day": MON, "restore_leftovers": [left]})).await;
    assert_eq!((s, code(&e).1), (StatusCode::BAD_REQUEST, "day_full"), "{e}");
    assert!(w.entry(&soup, MON, TUE).await["day"].is_null(), "nothing of the Undo was written");
}

#[tokio::test]
async fn cooked_today_from_the_shelf_and_its_undo() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let a = w.add(json!({"day": null, "recipe": "leek-soup"})).await;
    let b = w.add(json!({"day": null, "recipe": "garlic-pasta"})).await;
    let c = w.add(json!({"day": null, "recipe": "flat-bread"})).await;
    let today = w.add(json!({"day": THU, "note": "Today"})).await;
    // "Cooked today": the day and the tick in one PATCH
    let v = w.patch_ok(&b, json!({"day": THU, "done": true})).await;
    assert_eq!((&v["entry"]["day"], v["entry"]["done_at"].is_string()), (&json!(THU), true), "{v}");
    assert_eq!(w.plan(THU, THU).await, [p(THU, "Today", false), p(THU, "Garlic pasta", true), p("shelf", "Leek soup", false), p("shelf", "Flat bread", false)]);
    // its Undo: back on the shelf at its old place, without the tick
    let v = w.patch_ok(&b, json!({"day": null, "after": a, "done": false})).await;
    assert!(v["entry"]["done_at"].is_null(), "{v}");
    assert_eq!(w.plan(THU, THU).await, [p(THU, "Today", false), p("shelf", "Leek soup", false), p("shelf", "Garlic pasta", false), p("shelf", "Flat bread", false)]);
    let _ = (c, today);
}

// ----- the batch route ------------------------------------------------------------------------

#[tokio::test]
async fn the_batch_route_is_meal_plan_set_with_the_shelf_and_the_tick() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let left = w.add(json!({"day": TUE, "leftover_of": soup})).await;
    let pasta = w.add(json!({"day": WED, "recipe": "garlic-pasta"})).await;
    let v = w
        .ok(
            "POST",
            "/api/meal-plan/batch",
            json!({"add": [{"day": null, "recipe": "flat-bread", "ref": "b"}], "update": [{"id": soup, "day": null}, {"id": pasta, "done": true}]}),
        )
        .await;
    assert_eq!((&v["added"][0]["day"], &v["added"][0]["ref"], &v["removed_leftovers"]), (&Value::Null, &json!("b"), &json!([left])), "{v}");
    assert_eq!(v["updated"][1]["done"], true, "{v}");
    assert_eq!(w.plan(MON, WED).await, [p(WED, "Garlic pasta", true), p("shelf", "Leek soup", false), p("shelf", "Flat bread", false)]);
    // leftovers of a shelf meal are refused, by id or by the ref of a shelf add; nothing is written
    let n = w.plan(MON, SUN).await.len();
    for body in [
        json!({"add": [{"day": THU, "leftover_of": soup}]}),
        json!({"add": [{"day": null, "recipe": "leek-soup", "ref": "m"}, {"day": THU, "leftover_of": "m"}]}),
        json!({"update": [{"id": pasta, "day": null}], "add": [{"day": THU, "leftover_of": pasta}]}),
    ] {
        let (s, e) = w.call("POST", "/api/meal-plan/batch", body.clone()).await;
        assert_eq!((s, code(&e).1), (StatusCode::BAD_REQUEST, "meal_on_shelf"), "{body}: {e}");
    }
    assert_eq!(w.plan(MON, SUN).await.len(), n, "a refused batch writes nothing");
    // a tick on the shelf is refused there as on a PATCH
    let (s, e) = w.call("POST", "/api/meal-plan/batch", json!({"update": [{"id": soup, "done": true}]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
}

// ----- the shift ------------------------------------------------------------------------------

#[tokio::test]
async fn a_shift_from_a_day_moves_unticked_meals_and_leaves_notes_ticks_and_the_shelf() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    w.add(json!({"day": MON, "recipe": "flat-bread"})).await; // before the start: stays
    let soup = w.add(json!({"day": TUE, "recipe": "leek-soup"})).await;
    w.add(json!({"day": TUE, "note": "Dinner at Anna's"})).await;
    let pasta = w.add(json!({"day": WED, "recipe": "garlic-pasta"})).await;
    w.patch_ok(&pasta, json!({"done": true})).await;
    let left = w.add(json!({"day": WED, "leftover_of": soup})).await;
    w.add(json!({"day": WED, "note": "Shop"})).await;
    w.add(json!({"day": null, "recipe": "leek-soup"})).await;
    let start = w.range(MON, MON).await["change"].as_i64().unwrap();

    let (s, v) = w.shift(json!({"from": TUE})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["change"].as_i64(), &v["up_to"], &v["stayed"], &v["free_day"]), (Some(start + 1), &json!(THU), &json!([]), &Value::Null), "{v}");
    let moved: Vec<(&str, &str, &str)> = v["moved"].as_array().unwrap().iter().map(|m| (m["id"].as_str().unwrap(), m["from_day"].as_str().unwrap(), m["day"].as_str().unwrap())).collect();
    assert_eq!(moved, [(soup.as_str(), TUE, WED), (left.as_str(), WED, THU)], "{v}");
    assert_eq!(
        w.plan(MON, THU).await,
        [
            p(MON, "Flat bread", false),
            p(TUE, "Dinner at Anna's", false),
            p(WED, "Garlic pasta", true),
            p(WED, "Shop", false),
            p(WED, "Leek soup", false),
            p(THU, "Leek soup (left)", false),
            p("shelf", "Leek soup", false),
        ],
        "the moved entries come after what stays on the day they arrive on"
    );
    assert_eq!(v["undo"].as_array().unwrap().len(), 2);
    assert_eq!((&v["undo"][0]["day"], &v["undo"][0]["revision"]), (&json!(TUE), &v["moved"][0]["revision"]), "{v}");
    // nothing to move writes nothing
    let (s, v) = w.shift(json!({"from": FRI})).await;
    assert_eq!((s, &v["moved"]), (StatusCode::OK, &json!([])), "{v}");
}

#[tokio::test]
async fn a_shift_from_a_card_leaves_the_cards_above_it_and_refuses_a_ticked_card() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let above = w.add(json!({"day": MON, "recipe": "flat-bread"})).await;
    let start = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    w.add(json!({"day": MON, "recipe": "garlic-pasta"})).await;
    w.add(json!({"day": TUE, "recipe": "flat-bread"})).await;
    let (s, v) = w.shift(json!({"entry": start})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(w.plan(MON, WED).await, [p(MON, "Flat bread", false), p(TUE, "Leek soup", false), p(TUE, "Garlic pasta", false), p(WED, "Flat bread", false)]);
    w.patch_ok(&above, json!({"done": true})).await;
    let (s, e) = w.shift(json!({"entry": above})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
    let note = w.add(json!({"day": MON, "note": "x"})).await;
    let (s, _) = w.shift(json!({"entry": note})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let shelf = w.add(json!({"day": null, "recipe": "flat-bread"})).await;
    let (s, _) = w.shift(json!({"entry": shelf})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    for body in [json!({}), json!({"from": MON, "entry": start}), json!({"from": MON, "reach": "sometimes"})] {
        let (s, e) = w.shift(body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {e}");
    }
}

#[tokio::test]
async fn the_rows_of_the_leftovers_table() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    // 1. meal and leftovers both in the shift: both move
    let m1 = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let l1 = w.add(json!({"day": TUE, "leftover_of": m1})).await;
    // 2. leftovers ticked on a later day than the meal: the meal moves, not past them
    let m2 = w.add(json!({"day": MON, "recipe": "garlic-pasta"})).await;
    let l2 = w.add(json!({"day": WED, "leftover_of": m2})).await;
    w.patch_ok(&l2, json!({"done": true})).await;
    // 3. leftovers ticked on the meal's own day: the meal stays, and is named
    let m3 = w.add(json!({"day": MON, "recipe": "flat-bread"})).await;
    let l3 = w.add(json!({"day": MON, "leftover_of": m3})).await;
    w.patch_ok(&l3, json!({"done": true})).await;
    let (s, v) = w.shift(json!({"from": MON})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["stayed"], json!([{"id": m3, "day": MON, "title": "Flat bread", "why": "leftovers"}]), "{v}");
    let day = |id: &str| {
        let w = w.clone();
        let id = id.to_string();
        async move { w.entry(&id, MON, FRI).await["day"].as_str().unwrap().to_string() }
    };
    assert_eq!((day(&m1).await, day(&l1).await), (TUE.to_string(), WED.to_string()));
    assert_eq!((day(&m2).await, day(&l2).await), (TUE.to_string(), WED.to_string()));
    assert_eq!((day(&m3).await, day(&l3).await), (MON.to_string(), MON.to_string()));

    // 4. a ticked meal: its unticked leftovers move; 5. a meal before the start: its leftovers move
    wipe(&f.svc.pool).await;
    let m4 = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let l4 = w.add(json!({"day": MON, "leftover_of": m4})).await;
    w.patch_ok(&m4, json!({"done": true})).await;
    let m5 = w.add(json!({"day": MON, "recipe": "garlic-pasta"})).await;
    let l5 = w.add(json!({"day": TUE, "leftover_of": m5})).await;
    let (s, v) = w.shift(json!({"from": TUE})).await; // m4's leftovers are on MON: not in this shift
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((day(&m5).await, day(&l5).await), (MON.to_string(), WED.to_string()));
    // from the leftovers card: it, m5 after it, and l5 on Wednesday, with Tuesday free between
    let (s, v) = w.shift(json!({"entry": l4, "reach": "free_day"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((day(&m4).await, day(&l4).await), (MON.to_string(), TUE.to_string()));

    // leftovers above the start card on the meal's day hold the meal
    wipe(&f.svc.pool).await;
    let m = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    let l = w.add(json!({"day": MON, "leftover_of": m})).await;
    w.patch_ok(&m, json!({"day": MON, "after": l})).await;
    let (s, v) = w.shift(json!({"entry": m})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["moved"].clone(), v["stayed"][0]["id"].clone()), (json!([]), json!(m)), "{v}");
}

#[tokio::test]
async fn a_free_day_asks_first_and_each_answer_does_what_it_says() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    w.add(json!({"day": TUE, "recipe": "garlic-pasta"})).await;
    let cooked = w.add(json!({"day": WED, "recipe": "flat-bread"})).await;
    w.patch_ok(&cooked, json!({"done": true})).await; // a day with only a ticked meal is free
    w.add(json!({"day": THU, "recipe": "flat-bread"})).await;
    w.add(json!({"day": FRI, "recipe": "leek-soup"})).await;
    w.add(json!({"day": FRI, "recipe": "garlic-pasta"})).await;
    let before = w.plan(MON, SUN).await;
    let change = w.range(MON, MON).await["change"].clone();

    let (s, e) = w.shift(json!({"from": MON})).await;
    assert_eq!((s, code(&e)), (StatusCode::CONFLICT, ("choice_needed", "free_day")), "{e}");
    assert_eq!((&e["error"]["free_day"], &e["error"]["before"], &e["error"]["after"]), (&json!(WED), &json!(2), &json!(3)), "{e}");
    assert_eq!((w.plan(MON, SUN).await, w.range(MON, MON).await["change"].clone()), (before.clone(), change), "nothing moves");

    // stop at the free day
    let (s, v) = w.shift(json!({"from": MON, "reach": "free_day"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((&v["free_day"], &v["up_to"], v["moved"].as_array().unwrap().len()), (&json!(WED), &json!(WED), 2), "{v}");
    assert_eq!(
        w.plan(MON, SUN).await.into_iter().filter(|r| !r.2).map(|r| (r.0, r.1)).collect::<Vec<_>>(),
        [(TUE, "Leek soup"), (WED, "Garlic pasta"), (THU, "Flat bread"), (FRI, "Leek soup"), (FRI, "Garlic pasta")].map(|(a, b)| (a.to_string(), b.to_string()))
    );
    // Undo, then move everything
    let (s, _) = w.shift(json!({"undo": v["undo"]})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(w.plan(MON, SUN).await, before);
    let (s, v) = w.shift(json!({"from": MON, "reach": "all"})).await;
    assert_eq!((s, v["moved"].as_array().unwrap().len(), &v["up_to"]), (StatusCode::OK, 5, &json!(SAT)), "{v}");
    // no free day: no question, reach not needed
    let (s, v) = w.shift(json!({"from": THU})).await;
    assert_eq!((s, v["moved"].as_array().unwrap().len()), (StatusCode::OK, 3), "{v}");
}

#[tokio::test]
async fn the_last_day_and_a_full_day_refuse_the_whole_shift() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    w.add(json!({"day": "9999-12-30", "recipe": "leek-soup"})).await;
    w.add(json!({"day": "9999-12-31", "recipe": "garlic-pasta"})).await;
    let (s, e) = w.shift(json!({"from": "9999-12-30"})).await;
    assert_eq!((s, code(&e).1), (StatusCode::BAD_REQUEST, "last_day"), "{e}");
    assert_eq!(w.plan("9999-12-30", "9999-12-31").await, [p("9999-12-30", "Leek soup", false), p("9999-12-31", "Garlic pasta", false)], "nothing moved");

    wipe(&f.svc.pool).await;
    let soup = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    for i in 0..40 {
        w.add(json!({"day": TUE, "note": format!("N{i}")})).await;
    }
    let (s, e) = w.shift(json!({"from": MON})).await;
    assert_eq!((s, code(&e).1), (StatusCode::BAD_REQUEST, "day_full"), "{e}");
    assert_eq!(w.entry(&soup, MON, TUE).await["day"], MON, "nothing moved");
}

#[tokio::test]
async fn undo_restores_day_and_place_and_refuses_after_another_change() {
    let (f, _g) = fixture!();
    let w = web(&f.svc);
    let a = w.add(json!({"day": MON, "recipe": "leek-soup"})).await;
    w.add(json!({"day": MON, "note": "Between"})).await;
    let b = w.add(json!({"day": MON, "recipe": "garlic-pasta"})).await;
    w.add(json!({"day": TUE, "note": "Tuesday note"})).await;
    let before = w.plan(MON, WED).await;
    let key = [("idempotency-key", "shift-key-1")];
    let (s, v) = w.send("POST", "/api/meal-plan/shift", &key, json!({"from": MON})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(w.plan(MON, WED).await, [p(MON, "Between", false), p(TUE, "Tuesday note", false), p(TUE, "Leek soup", false), p(TUE, "Garlic pasta", false)]);
    // a retry with the same key moves nothing twice
    let (_, again) = w.send("POST", "/api/meal-plan/shift", &key, json!({"from": MON})).await;
    assert_eq!((again["replayed"].as_bool(), &again["undo"]), (Some(true), &v["undo"]), "{again}");
    assert_eq!(w.plan(MON, WED).await.len(), 4);
    assert_eq!(w.entry(&a, MON, WED).await["day"], TUE);

    // Undo puts both back around the note, in one step
    let (s, u) = w.shift(json!({"undo": v["undo"]})).await;
    assert_eq!(s, StatusCode::OK, "{u}");
    assert_eq!(u["restored"].as_array().unwrap().len(), 2, "{u}");
    assert_eq!(w.plan(MON, WED).await, before);

    // a second person changes one of them after the shift: the Undo changes nothing
    let (_, v) = w.shift(json!({"from": MON})).await;
    w.patch_ok(&b, json!({"servings": 3})).await;
    let (s, e) = w.shift(json!({"undo": v["undo"]})).await;
    assert_eq!((s, code(&e).0), (StatusCode::CONFLICT, "conflict"), "{e}");
    assert_eq!(w.entry(&a, MON, WED).await["day"], TUE, "the other entry was not put back either");
    // and a removed one too
    let (_, v) = w.shift(json!({"from": TUE})).await;
    w.ok("DELETE", &format!("/api/meal-plan/entries/{a}"), Value::Null).await;
    let (s, _) = w.shift(json!({"undo": v["undo"]})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, e) = w.shift(json!({"undo": v["undo"], "reach": "all"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{e}");
}

// ----- the migration ----------------------------------------------------------------------------

/// PostgreSQL runs the `user_state` migrations again after every rebuild of the index, against
/// the tables that are still there: migration 0022 must run a second time without an error, and
/// keep its check.
#[tokio::test]
async fn the_postgres_migration_runs_twice() {
    let (f, _g) = fixture!();
    let pool = &f.svc.pool;
    if testing::skip_on_sqlite("SQLite's migrations do not run again (docs/MEAL_PLAN.md section 3)") {
        return;
    }
    let w = web(&f.svc);
    let soup = w.add(json!({"day": null, "recipe": "leek-soup"})).await;
    testing::execute(pool, "DELETE FROM _sqlx_migrations WHERE version = 22", &[]).await;
    simmer::db::migrate(pool).await.unwrap();
    assert_eq!(testing::int(pool, "SELECT count(*) FROM _sqlx_migrations WHERE version = 22 AND success", &[]).await, 1);
    assert_eq!(testing::int(pool, "SELECT count(*) FROM pg_constraint WHERE conname = 'meal_plan_entry_states'", &[]).await, 1);
    assert!(testing::try_execute(pool, "UPDATE user_state.meal_plan_entry SET kind = 'note' WHERE day IS NULL", &[]).await.is_err(), "the check holds");
    assert!(w.entry(&soup, MON, MON).await["day"].is_null(), "the shelf entry is still there");
}
