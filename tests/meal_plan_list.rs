//! A shopping list built from the meal plan (docs/MEAL_PLAN.md, section 5; docs/SHOPPING_API.md,
//! "From the meal plan"), through the HTTP router with its gate, on both backends: every row of
//! the table "What Update does" (added, kept, rescaled, removed from the plan, moved out of the
//! days with and without a ticked line, declined, a deleted and an edited recipe), an entry
//! moved across two weeks with the weeks built in either order, a replaced dinner that shares a
//! food, an Update that only removes or changes nothing, changes made on the list followed by
//! two Updates, a recipe planned by factor, a week bought and cleared then one entry restored,
//! the last line deleted here and in the linked app, ticked and deleted lines, an expired
//! preview, one outbox row per Update with a destination receiving it, the limits, and both
//! body forms with the plan switched off or not readable.
//!
//! Needs TEST_DATABASE_URL (skips without it). The tests share the database, so each holds
//! `DB_LOCK` and starts by emptying the shopping and plan tables.

mod common;

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::Utc;
use common::session::{self, Login};
use common::{Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::access::{AccessConfig, Group, Level};
use simmer::config::Config;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::shopping::destination::MapRequest;
use simmer::service::shopping::AddRequest;
use simmer::service::AppService;
use simmer::shopping_sync::dispatcher::{Clock, Dispatcher, StepOptions};
use simmer::shopping_sync::fake::FakeRemote;
use simmer::shopping_sync::DestinationSettings;
use tower::ServiceExt;

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @onions{2} and @leeks{3}.\n";
const STEW: &str = "---\ntitle: Onion stew\nservings: 2\n---\n\nFry @onions{2} with @flour{500%g}.\n";
const PASTA: &str = "---\ntitle: Garlic pasta\nservings: 2\n---\n\nCook @pasta{200%g} with @garlic{4%cloves}.\n";
const BREAD: &str = "---\ntitle: Flat bread\n---\n\nMix @flour{500%g} and @yeast{7%g}.\n";

fn files() -> Vec<(&'static str, &'static str)> {
    vec![("leek-soup.cook", SOUP), ("onion-stew.cook", STEW), ("garlic-pasta.cook", PASTA), ("flat-bread.cook", BREAD)]
}

const MON: &str = "2026-12-21";
const TUE: &str = "2026-12-22";
const WED: &str = "2026-12-23";
const THU: &str = "2026-12-24";
const FRI: &str = "2026-12-25";
const SUN: &str = "2026-12-27";
const MON2: &str = "2026-12-28";
const TUE2: &str = "2026-12-29";
const SUN2: &str = "2027-01-03";

macro_rules! fixture {
    ($tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&files(), $tweak).await {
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
        fixture!(|c: &mut Config| {
            c.shopping.enabled = true;
            c.meal_plan.enabled = true;
        })
    };
}

fn t(pool: &Pool, name: &str) -> String {
    pool.pick(&format!("user_state.{name}"), &format!("user_state_{name}")).to_string()
}

/// Every shopping and plan table emptied, children first (SQLite enforces the foreign keys).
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

async fn count(pool: &Pool, table: &str, cond: &str) -> i64 {
    let w = if cond.is_empty() { String::new() } else { format!(" WHERE {cond}") };
    testing::int(pool, &format!("SELECT count(*) FROM {}{w}", t(pool, table)), &[]).await
}

/// The kinds of the outbox rows, oldest first.
async fn outbox_kinds(pool: &Pool) -> Vec<String> {
    testing::strings(pool, &format!("SELECT change FROM {} ORDER BY id", t(pool, "shopping_outbox")), &[])
        .await
        .iter()
        .map(|c| serde_json::from_str::<Value>(c).unwrap()["kind"].as_str().unwrap().to_string())
        .collect()
}

struct Web {
    app: Router,
    login: Login,
}

fn web(svc: &AppService) -> Web {
    let (svc, login) = session::offline(svc, session::USER, false);
    Web { app: simmer::routes::app(svc), login }
}

impl Web {
    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        for (k, v) in self.login.headers() {
            b = b.header(k, v);
        }
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let resp = self.app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, uri: &str, body: Value) -> Value {
        let (s, v) = self.call(method, uri, body).await;
        assert!(s.is_success(), "{method} {uri}: {s} {v}");
        v
    }

    async fn detail(&self) -> Value {
        self.ok("GET", "/api/shopping/lists/default", Value::Null).await
    }

    /// Plan a recipe (or anything else in `body`) on `day`; the entry's id.
    async fn plan(&self, day: &str, body: Value) -> String {
        let mut b = body;
        b["day"] = json!(day);
        let v = self.ok("POST", "/api/meal-plan/entries", b).await;
        v["entry"]["id"].as_str().unwrap().to_string()
    }

    async fn patch_entry(&self, id: &str, body: Value) {
        self.ok("PATCH", &format!("/api/meal-plan/entries/{id}"), body).await;
    }

    async fn preview(&self, from: &str, to: &str, restore: &[&str]) -> Value {
        self.ok("POST", "/api/shopping/lists/default/preview", json!({"plan": {"from": from, "to": to, "restore": restore}})).await
    }

    /// Preview and commit a build of `from` to `to`; `(preview, commit's answer)`.
    async fn build_with(&self, from: &str, to: &str, restore: &[&str], extra: Value) -> (Value, Value) {
        let p = self.preview(from, to, restore).await;
        let mut b = json!({"plan": {"from": from, "to": to, "restore": restore}, "preview_token": p["preview_token"], "learned": p["learned"]});
        if let Value::Object(m) = extra {
            for (k, v) in m {
                b[k] = v;
            }
        }
        let (s, v) = self.call("POST", "/api/shopping/lists/default/recipes", b).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        (p, v)
    }

    async fn build(&self, from: &str, to: &str) -> (Value, Value) {
        self.build_with(from, to, &[], json!({})).await
    }

    async fn tick(&self, id: &str) {
        self.ok("POST", "/api/shopping/lists/default/check", json!({"items": [{"id": id, "checked": true}]})).await;
    }
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

/// The open and ticked lines: `(food_key, display_text)`.
fn lines(d: &Value) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = d["items"].as_array().unwrap().iter().map(|i| (s(&i["food_key"]), s(&i["display_text"]))).collect();
    v.sort();
    v
}

fn item<'a>(d: &'a Value, food: &str) -> &'a Value {
    d["items"].as_array().unwrap().iter().find(|i| i["food_key"] == food && i["extra_of"].is_null()).unwrap_or_else(|| panic!("no line of {food}: {:?}", lines(d)))
}

fn has(d: &Value, food: &str) -> bool {
    d["items"].as_array().unwrap().iter().any(|i| i["food_key"] == food)
}

/// The recipes on the list: `(title, plan_day)`, in the order added.
fn recipes(d: &Value) -> Vec<(String, Option<String>)> {
    d["recipes"].as_array().unwrap().iter().map(|r| (s(&r["recipe_title"]), r["plan_day"].as_str().map(str::to_string))).collect()
}

fn recipe<'a>(d: &'a Value, title: &str) -> &'a Value {
    d["recipes"].as_array().unwrap().iter().find(|r| r["recipe_title"] == title).unwrap_or_else(|| panic!("no recipe {title}: {:?}", recipes(d)))
}

/// The preview's plan rows: `(title, action, why)`.
fn actions(p: &Value) -> Vec<(String, String, Option<String>)> {
    p["plan"]["entries"].as_array().unwrap().iter().map(|e| (s(&e["title"]), s(&e["action"]), e["why"].as_str().map(str::to_string))).collect()
}

fn row<'a>(p: &'a Value, entry: &str) -> &'a Value {
    p["plan"]["entries"].as_array().unwrap().iter().find(|e| e["entry"] == entry).unwrap_or_else(|| panic!("no plan row {entry}: {p}"))
}

fn a(title: &str, action: &str, why: Option<&str>) -> (String, String, Option<String>) {
    (title.into(), action.into(), why.map(str::to_string))
}

// ----- the first build and a build that changes nothing ----------------------------------------

#[tokio::test]
async fn a_first_build_adds_the_recipes_of_the_days_and_a_second_changes_nothing() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let w = web(&fx.svc);
    w.ok("POST", "/api/shopping/lists/default/items", json!({"text": "milk"})).await;
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    let pasta = w.plan(TUE, json!({"recipe": "garlic-pasta", "servings": 3})).await;
    w.plan(WED, json!({"leftover_of": soup})).await;
    w.plan(THU, json!({"note": "Eating out"})).await;
    let bread = w.plan(FRI, json!({"recipe": "flat-bread", "factor": 2})).await;
    w.plan(MON2, json!({"recipe": "onion-stew"})).await;
    let before = count(pool, "shopping_outbox", "").await;

    let p = w.preview(MON, SUN, &[]).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "add", None), a("Garlic pasta", "add", None), a("Flat bread", "add", None)], "leftovers, notes and other weeks add nothing");
    assert_eq!((s(&p["plan"]["from"]), s(&p["plan"]["to"])), (MON.into(), SUN.into()));
    let r = row(&p, &pasta);
    assert_eq!((&r["day"], &r["servings"], &r["factor"], &r["index"], &r["list_recipe_id"]), (&json!(TUE), &json!(3.0), &json!(1.5), &json!(1), &Value::Null), "{r}");
    let titles: Vec<String> = p["recipes"].as_array().unwrap().iter().map(|r| s(&r["title"])).collect();
    assert_eq!(titles, ["Leek soup", "Garlic pasta", "Flat bread"], "the recipes of the add, in the order of the plan");
    assert_eq!(s(&p["recipes"][1]["lines"][1]["id"]), "r1-l2", "line ids count the place in that order");
    assert_eq!(p["plan"]["removes"], json!([]));
    assert_eq!(count(pool, "shopping_list_recipe", "").await, 0, "a preview writes nothing");

    let (_, v) = w.build(MON, SUN).await;
    assert_eq!(v["added"].as_array().unwrap().len(), 3, "{v}");
    let d = &v["detail"];
    assert_eq!(recipes(d), vec![("Leek soup".into(), Some(MON.into())), ("Garlic pasta".into(), Some(TUE.into())), ("Flat bread".into(), Some(FRI.into()))]);
    assert_eq!(recipe(d, "Garlic pasta")["plan_entry_id"], json!(pasta));
    assert_eq!(recipe(d, "Flat bread")["scale_factor"], json!(2.0));
    assert_eq!(s(&item(d, "garlic")["display_text"]), "6 cloves garlic");
    assert_eq!(s(&item(d, "flour")["display_text"]), "1 kg flour");
    assert_eq!(count(pool, "shopping_list_recipe", &format!("plan_entry_id = '{bread}' AND plan_factor = 2")).await, 1);
    let kinds = outbox_kinds(pool).await;
    assert_eq!(kinds.len() as i64, before + 1, "one outbox row: {kinds:?}");
    assert_eq!(kinds.last().map(String::as_str), Some("plan_applied"));

    // the same days again: everything is kept, nothing is written
    let rev = d["list"]["revision"].as_i64().unwrap();
    let change = v["change"].as_i64().unwrap();
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "keep", None), a("Garlic pasta", "keep", None), a("Flat bread", "keep", None)]);
    assert_eq!((p["recipes"].clone(), p["plan"]["removes"].clone()), (json!([]), json!([])));
    assert_eq!(v["detail"]["list"]["revision"].as_i64(), Some(rev), "no new revision");
    assert_eq!(count(pool, "shopping_outbox", "").await, before + 1, "no outbox row");
    assert_eq!(v["change"].as_i64(), Some(change), "the change as it is");
    assert_eq!(v["added"], json!([]));
    assert!(has(&v["detail"], "milk"), "a line added by hand is never touched");
}

// ----- rescale, and changes made on the list ---------------------------------------------------

#[tokio::test]
async fn a_raise_a_rescale_and_a_remove_on_the_list_survive_two_updates() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let w = web(&fx.svc);
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    let (_, v) = w.build(MON, SUN).await;
    assert_eq!(s(&item(&v["detail"], "butter")["display_text"]), "30 g butter");
    let lr = s(&recipe(&v["detail"], "Leek soup")["id"]);

    // "Change servings" on the list: 8
    w.ok("PATCH", &format!("/api/shopping/lists/default/recipes/{lr}"), json!({"servings": 8})).await;
    // "Add to list" from the recipe page raises the plan's recipe: + 4 servings
    let body = json!({"recipes": [{"recipe": "leek-soup"}]});
    let p = w.ok("POST", "/api/shopping/lists/default/preview", body.clone()).await;
    assert_eq!(s(&p["recipes"][0]["action"]), "raise", "the plan's recipe is the one raised");
    w.ok("POST", "/api/shopping/lists/default/recipes", json!({"recipes": [{"recipe": "leek-soup"}], "preview_token": p["preview_token"], "learned": p["learned"]})).await;
    assert_eq!(s(&item(&w.detail().await, "butter")["display_text"]), "90 g butter");
    // two Updates: the plan did not change, so neither does the list
    for _ in 0..2 {
        let (p, v) = w.build(MON, SUN).await;
        assert_eq!(actions(&p), vec![a("Leek soup", "keep", None)]);
        assert_eq!(s(&item(&v["detail"], "butter")["display_text"]), "90 g butter");
    }
    // the plan asks for 6 servings: the list changes by the difference (+ 2 servings)
    w.patch_entry(&soup, json!({"servings": 6})).await;
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "rescale", None)]);
    let butter = p["plan"]["removes"].as_array().unwrap().iter().find(|r| r["name"] == "butter").cloned().unwrap_or(Value::Null);
    assert_eq!((s(&butter["before"]), s(&butter["after"])), ("90 g butter".into(), "105 g butter".into()), "{p}");
    let d = &v["detail"];
    assert_eq!(s(&item(d, "butter")["display_text"]), "105 g butter");
    assert_eq!(recipe(d, "Leek soup")["scale_factor"], json!(3.5));
    assert_eq!(kinds_last(pool).await, "plan_applied");
    let (p, _) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "keep", None)], "and then it is kept");

    // "Remove recipe" on the list: the entry is declined until it is asked for again
    w.ok("DELETE", &format!("/api/shopping/lists/default/recipes/{lr}"), Value::Null).await;
    assert_eq!(count(pool, "shopping_list_plan_declined", &format!("plan_entry_id = '{soup}' AND why = 'removed'")).await, 1);
    for _ in 0..2 {
        let (p, v) = w.build(MON, SUN).await;
        assert_eq!(actions(&p), vec![a("Leek soup", "declined", Some("removed"))]);
        assert_eq!(v["detail"]["recipes"], json!([]));
    }
    let (p, v) = w.build_with(MON, SUN, &[&soup], json!({})).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "add", None)]);
    assert_eq!(s(&item(&v["detail"], "butter")["display_text"]), "45 g butter", "added again at the plan's servings");
    assert_eq!(count(pool, "shopping_list_plan_declined", "").await, 0, "the declined row goes");
}

async fn kinds_last(pool: &Pool) -> String {
    outbox_kinds(pool).await.last().cloned().unwrap_or_default()
}

#[tokio::test]
async fn a_recipe_planned_by_factor_is_doubled_and_built_twice() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let bread = w.plan(MON, json!({"recipe": "flat-bread"})).await;
    let (_, v) = w.build(MON, SUN).await;
    assert_eq!(s(&item(&v["detail"], "flour")["display_text"]), "500 g flour");
    w.patch_entry(&bread, json!({"factor": 2})).await;
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![a("Flat bread", "rescale", None)]);
    assert_eq!((row(&p, &bread)["servings"].clone(), row(&p, &bread)["factor"].clone()), (Value::Null, json!(2.0)));
    assert_eq!(s(&item(&v["detail"], "flour")["display_text"]), "1 kg flour");
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![a("Flat bread", "keep", None)]);
    assert_eq!(s(&item(&v["detail"], "flour")["display_text"]), "1 kg flour");
}

// ----- recipes that leave the plan or the days -------------------------------------------------

#[tokio::test]
async fn an_entry_removed_from_the_plan_comes_off_and_a_ticked_line_stays_bought() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let w = web(&fx.svc);
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    w.plan(TUE, json!({"recipe": "onion-stew"})).await;
    let (_, v) = w.build(MON, SUN).await;
    assert_eq!(s(&item(&v["detail"], "onion")["display_text"]), "4 onions");
    let leek = s(&item(&v["detail"], "leek")["id"]);
    w.tick(&leek).await;
    w.ok("DELETE", &format!("/api/meal-plan/entries/{soup}"), Value::Null).await;

    // an Update that only removes
    let p = w.preview(MON, SUN, &[]).await;
    assert_eq!(actions(&p), vec![a("Onion stew", "keep", None), a("Leek soup", "remove", Some("not_planned"))]);
    assert_eq!(row(&p, &soup)["day"], Value::Null);
    let mut removes: Vec<(String, Option<String>)> = p["plan"]["removes"].as_array().unwrap().iter().map(|r| (s(&r["name"]), r["after"].as_str().map(str::to_string))).collect();
    removes.sort();
    assert_eq!(removes, vec![("butter".into(), None), ("onions".into(), Some("2 onions".into()))], "the butter goes, the onions shrink; the ticked leeks stay: {p}");
    assert_eq!(p["recipes"], json!([]));
    let (_, v) = w.build(MON, SUN).await;
    let d = &v["detail"];
    assert_eq!(recipes(d), vec![("Onion stew".into(), Some(TUE.into()))]);
    assert_eq!(v["removed"].as_array().unwrap().len(), 1);
    assert!(!has(d, "butter"));
    assert_eq!(s(&item(d, "onion")["display_text"]), "2 onions");
    let l = item(d, "leek");
    assert_eq!((l["id"].clone(), l["checked"].clone()), (json!(leek), json!(true)), "the ticked line stays bought: {l}");
    assert_eq!(kinds_last(pool).await, "plan_applied");
    assert_eq!(count(pool, "shopping_list_plan_declined", "").await, 0, "taken off by an Update is not declined");
}

#[tokio::test]
async fn an_entry_moved_out_of_the_days_goes_unless_a_line_of_it_is_ticked() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    let pasta = w.plan(TUE, json!({"recipe": "garlic-pasta"})).await;
    let (_, v) = w.build(MON, SUN).await;
    w.tick(&s(&item(&v["detail"], "garlic")["id"])).await;
    w.patch_entry(&soup, json!({"day": MON2})).await;
    w.patch_entry(&pasta, json!({"day": TUE2})).await;

    let p = w.preview(MON, SUN, &[]).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "remove", Some("moved")), a("Garlic pasta", "keep", Some("partly_bought"))]);
    assert_eq!(row(&p, &pasta)["day"], json!(TUE2), "the entry's day now");
    let (_, v) = w.build(MON, SUN).await;
    let d = &v["detail"];
    assert_eq!(recipes(d), vec![("Garlic pasta".into(), Some(TUE2.into()))], "the kept recipe shows its new day");
    assert_eq!(s(&item(d, "pasta")["display_text"]), "200 g pasta", "its lines are untouched");

    // the build of the other week adds the soup and finds the pasta by its entry
    let (p, v) = w.build(MON2, SUN2).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "add", None), a("Garlic pasta", "keep", None)]);
    let d = &v["detail"];
    assert_eq!(recipes(d), vec![("Garlic pasta".into(), Some(TUE2.into())), ("Leek soup".into(), Some(MON2.into()))]);
    assert_eq!(s(&item(d, "pasta")["display_text"]), "200 g pasta", "the pasta is not added a second time");
}

#[tokio::test]
async fn an_entry_moved_across_two_weeks_is_on_the_list_once_whichever_week_is_built_first() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    // the new week first
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    w.build(MON, SUN).await;
    w.patch_entry(&soup, json!({"day": MON2})).await;
    let (p, v) = w.build(MON2, SUN2).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "keep", None)], "found by its entry");
    assert_eq!(recipes(&v["detail"]), vec![("Leek soup".into(), Some(MON2.into()))]);
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![], "it no longer belongs to the old week");
    assert_eq!(recipes(&v["detail"]).len(), 1);
    assert_eq!(s(&item(&v["detail"], "butter")["display_text"]), "30 g butter");

    // the old week first
    w.patch_entry(&soup, json!({"day": MON})).await;
    let (_, v) = w.build(MON, SUN).await;
    assert_eq!(recipes(&v["detail"]), vec![("Leek soup".into(), Some(MON.into()))]);
    w.patch_entry(&soup, json!({"day": MON2})).await;
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "remove", Some("moved"))]);
    assert_eq!(v["detail"]["recipes"], json!([]));
    let (p, v) = w.build(MON2, SUN2).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "add", None)]);
    assert_eq!(recipes(&v["detail"]), vec![("Leek soup".into(), Some(MON2.into()))]);
    assert_eq!(s(&item(&v["detail"], "butter")["display_text"]), "30 g butter");
}

#[tokio::test]
async fn a_replaced_dinner_that_shares_a_food_keeps_its_line_and_note() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let w = web(&fx.svc);
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    let (_, v) = w.build(MON, SUN).await;
    let onion = s(&item(&v["detail"], "onion")["id"]);
    w.ok("PATCH", &format!("/api/shopping/items/{onion}"), json!({"note": "red ones"})).await;
    w.ok("DELETE", &format!("/api/meal-plan/entries/{soup}"), Value::Null).await;
    w.plan(MON, json!({"recipe": "onion-stew", "servings": 4})).await;

    let p = w.preview(MON, SUN, &[]).await;
    assert_eq!(actions(&p), vec![a("Onion stew", "add", None), a("Leek soup", "remove", Some("not_planned"))]);
    let ol = p["recipes"][0]["lines"].as_array().unwrap().iter().find(|l| l["food_key"] == "onion").unwrap();
    assert_eq!((s(&ol["effect"]), s(&ol["item_id"]), s(&ol["before_text"]), s(&ol["after_text"])), ("merge".into(), onion.clone(), "2 onions".into(), "4 onions".into()), "{ol}");
    assert!(!p["plan"]["removes"].as_array().unwrap().iter().any(|r| r["item"] == json!(onion)), "the joined line is shown once, as a merge");
    let rows_before = count(pool, "shopping_outbox", "").await;
    let (_, v) = w.build(MON, SUN).await;
    let d = &v["detail"];
    let o = item(d, "onion");
    assert_eq!((s(&o["id"]), s(&o["display_text"]), s(&o["note"])), (onion, "4 onions".into(), "red ones".into()), "the same line, its note kept");
    assert!(!has(d, "leek") && !has(d, "butter"));
    assert_eq!(count(pool, "shopping_outbox", "").await, rows_before + 1, "one outbox row for the removal and the add");
}

// ----- the shopping done -----------------------------------------------------------------------

#[tokio::test]
async fn a_week_bought_and_cleared_stays_off_until_one_entry_is_restored() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let w = web(&fx.svc);
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    let pasta = w.plan(TUE, json!({"recipe": "garlic-pasta"})).await;
    let (_, v) = w.build(MON, SUN).await;
    let ids: Vec<Value> = v["detail"]["items"].as_array().unwrap().iter().map(|i| json!({"id": i["id"], "checked": true})).collect();
    w.ok("POST", "/api/shopping/lists/default/check", json!({"items": ids})).await;
    let c = w.ok("POST", "/api/shopping/lists/default/clear-checked", Value::Null).await;
    assert_eq!(c["recipes_removed"].as_array().unwrap().len(), 2, "{c}");
    assert_eq!(count(pool, "shopping_list_plan_declined", "why = 'emptied'").await, 2);

    let rows = count(pool, "shopping_outbox", "").await;
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "declined", Some("emptied")), a("Garlic pasta", "declined", Some("emptied"))]);
    assert_eq!((v["detail"]["recipes"].clone(), v["detail"]["items"].clone()), (json!([]), json!([])), "nothing comes back");
    assert_eq!(count(pool, "shopping_outbox", "").await, rows, "and nothing is written");

    let (p, v) = w.build_with(MON, SUN, &[&pasta], json!({})).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "declined", Some("emptied")), a("Garlic pasta", "add", None)]);
    assert_eq!(recipes(&v["detail"]), vec![("Garlic pasta".into(), Some(TUE.into()))]);
    assert_eq!(count(pool, "shopping_list_plan_declined", &format!("plan_entry_id = '{pasta}'")).await, 0);
    assert_eq!(count(pool, "shopping_list_plan_declined", &format!("plan_entry_id = '{soup}'")).await, 1);
    let (p, _) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "declined", Some("emptied")), a("Garlic pasta", "keep", None)]);
}

#[tokio::test]
async fn the_last_line_of_a_plan_recipe_deleted_here_declines_its_entry() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let w = web(&fx.svc);
    w.plan(TUE, json!({"recipe": "garlic-pasta"})).await;
    let (_, v) = w.build(MON, SUN).await;
    for food in ["pasta", "garlic"] {
        w.ok("DELETE", &format!("/api/shopping/items/{}", s(&item(&v["detail"], food)["id"])), Value::Null).await;
    }
    assert_eq!(count(pool, "shopping_list_plan_declined", "why = 'emptied'").await, 1);
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![a("Garlic pasta", "declined", Some("emptied"))]);
    assert_eq!(v["detail"]["recipes"], json!([]));
}

#[tokio::test]
async fn ticked_and_deleted_lines_follow_the_rules_of_a_rescale() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    let (_, v) = w.build(MON, SUN).await;
    let d = &v["detail"];
    w.tick(&s(&item(d, "leek")["id"])).await;
    w.ok("DELETE", &format!("/api/shopping/items/{}", s(&item(d, "butter")["id"])), Value::Null).await;
    w.patch_entry(&soup, json!({"servings": 8})).await;
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "rescale", None)]);
    let d = &v["detail"];
    assert!(!has(d, "butter"), "a deleted line stays deleted");
    assert_eq!(item(d, "leek")["checked"], json!(true), "a ticked line stays bought");
    let extra: Vec<&Value> = d["items"].as_array().unwrap().iter().filter(|i| i["food_key"] == "leek" && !i["extra_of"].is_null()).collect();
    assert_eq!(extra.len(), 1, "the difference goes on an extra line: {:?}", lines(d));
    assert_eq!(s(&extra[0]["display_text"]), "3 leeks");
    assert_eq!(s(&item(d, "onion")["display_text"]), "4 onions");
}

// ----- deleted and edited recipes --------------------------------------------------------------

#[tokio::test]
async fn deleted_and_edited_recipes_are_kept_skipped_or_marked() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let w = web(&fx.svc);
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    let pasta = w.plan(TUE, json!({"recipe": "garlic-pasta"})).await;
    let (_, v) = w.build(MON, SUN).await;
    let gone = "00000000-0000-4000-8000-00000000dead";
    // the soup on the list was edited in the collection since
    testing::execute(pool, &format!("UPDATE {} SET recipe_revision = '0000' WHERE plan_entry_id = '{soup}'", t(pool, "shopping_list_recipe")), &[]).await;
    // the pasta was deleted from the collection (its entry and its recipe on the list name a recipe that is gone)
    let cast = pool.pick("::uuid", "");
    testing::execute(pool, &format!("UPDATE {} SET recipe_id = '{gone}' WHERE plan_entry_id = '{pasta}'", t(pool, "shopping_list_recipe")), &[]).await;
    testing::execute(pool, &format!("UPDATE {} SET recipe_id = '{gone}' WHERE id = '{pasta}'{cast}", t(pool, "meal_plan_entry")), &[]).await;
    // and a new entry of a deleted recipe
    let thu = w.plan(THU, json!({"recipe": "onion-stew"})).await;
    testing::execute(pool, &format!("UPDATE {} SET recipe_id = '{gone}' WHERE id = '{thu}'{cast}", t(pool, "meal_plan_entry")), &[]).await;

    let p = w.preview(MON, SUN, &[]).await;
    assert_eq!(actions(&p), vec![a("Leek soup", "keep", None), a("Garlic pasta", "keep", None), a("Onion stew", "skipped", Some("deleted"))]);
    assert_eq!((row(&p, &soup)["recipe_changed"].clone(), row(&p, &soup)["recipe_deleted"].clone()), (json!(true), json!(false)));
    assert_eq!(row(&p, &pasta)["recipe_deleted"], json!(true));
    assert_eq!(row(&p, &thu)["recipe_deleted"], json!(true));
    let d = &v["detail"];
    assert_eq!(s(&item(d, "garlic")["display_text"]), "4 cloves garlic");

    // a deleted recipe on the list can still be rescaled from what the list stored
    w.patch_entry(&pasta, json!({"factor": 2})).await;
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!(row(&p, &pasta)["action"], json!("rescale"));
    assert_eq!(s(&item(&v["detail"], "garlic")["display_text"]), "8 cloves garlic");
    assert_eq!(recipe(&v["detail"], "Leek soup")["recipe_changed"], json!(true), "the list page's Refresh brings the new text, as today");
}

#[tokio::test]
async fn a_recipe_also_added_by_hand_is_not_absorbed() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let p = w.ok("POST", "/api/shopping/lists/default/preview", json!({"recipes": [{"recipe": "leek-soup"}]})).await;
    w.ok("POST", "/api/shopping/lists/default/recipes", json!({"recipes": [{"recipe": "leek-soup"}], "preview_token": p["preview_token"], "learned": p["learned"]})).await;
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    let (p, v) = w.build(MON, SUN).await;
    assert_eq!((row(&p, &soup)["action"].clone(), row(&p, &soup)["also_by_hand"].clone()), (json!("add"), json!(true)));
    assert_eq!(recipes(&v["detail"]), vec![("Leek soup".into(), None), ("Leek soup".into(), Some(MON.into()))]);
    assert_eq!(s(&item(&v["detail"], "butter")["display_text"]), "60 g butter");
}

// ----- the preview token, the request, the switch and the group --------------------------------

#[tokio::test]
async fn a_plan_change_after_the_preview_expires_it() {
    let (fx, _g) = fixture!();
    let pool = &fx.svc.pool;
    let w = web(&fx.svc);
    let soup = w.plan(MON, json!({"recipe": "leek-soup"})).await;
    let p = w.preview(MON, SUN, &[]).await;
    w.plan(TUE, json!({"recipe": "garlic-pasta"})).await;
    let body = json!({"plan": {"from": MON, "to": SUN}, "preview_token": p["preview_token"], "learned": p["learned"]});
    let (st, e) = w.call("POST", "/api/shopping/lists/default/recipes", body).await;
    assert_eq!((st, s(&e["error"]["code"]), s(&e["error"]["reason"])), (StatusCode::CONFLICT, "preview_expired".into(), "changed".into()), "{e}");
    let fresh = &e["error"]["preview"];
    assert_eq!(actions(fresh), vec![a("Leek soup", "add", None), a("Garlic pasta", "add", None)], "a fresh preview: {e}");
    assert_eq!(count(pool, "shopping_list_recipe", "").await, 0, "nothing written");
    // a change of servings expires it too, and so does a change on the list
    let p = w.preview(MON, SUN, &[]).await;
    w.patch_entry(&soup, json!({"servings": 2})).await;
    let body = json!({"plan": {"from": MON, "to": SUN}, "preview_token": p["preview_token"], "learned": p["learned"]});
    let (st, _) = w.call("POST", "/api/shopping/lists/default/recipes", body).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (_, v) = w.build(MON, SUN).await;
    let butter = s(&item(&v["detail"], "butter")["id"]);
    w.patch_entry(&soup, json!({"servings": 4})).await;
    let p = w.preview(MON, SUN, &[]).await;
    w.ok("DELETE", &format!("/api/shopping/items/{butter}"), Value::Null).await;
    let body = json!({"plan": {"from": MON, "to": SUN}, "preview_token": p["preview_token"], "learned": p["learned"]});
    let (st, e) = w.call("POST", "/api/shopping/lists/default/recipes", body).await;
    assert_eq!(st, StatusCode::CONFLICT, "a touched line changed: {e}");
}

#[tokio::test]
async fn the_request_is_checked() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    for (body, what) in [
        (json!({"plan": {"from": MON, "to": SUN}, "recipes": [{"recipe": "leek-soup"}]}), "not both"),
        (json!({"plan": {"from": SUN, "to": MON}}), "before"),
        (json!({"plan": {"from": "monday", "to": SUN}}), "not a date"),
        (json!({"plan": {"from": MON, "to": "2027-01-21"}}), "at most 31 days"),
        (json!({}), "at least one recipe"),
    ] {
        let (st, v) = w.call("POST", "/api/shopping/lists/default/preview", body.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(what), "{body}: {v}");
    }
    let (_, v) = w.call("POST", "/api/shopping/lists/default/preview", json!({"plan": {"from": MON, "to": "2027-01-21"}})).await;
    assert_eq!((v["error"]["reason"].clone(), v["error"]["days"].clone(), v["error"]["limit"].clone()), (json!("too_many_days"), json!(32), json!(31)), "{v}");
    // 40 entries a day at most: spread over the week
    for i in 0..61 {
        w.plan([MON, TUE, WED][i / 30], json!({"recipe": "flat-bread"})).await;
    }
    let (st, v) = w.call("POST", "/api/shopping/lists/default/preview", json!({"plan": {"from": MON, "to": SUN}})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!((v["error"]["reason"].clone(), v["error"]["recipes"].clone(), v["error"]["limit"].clone()), (json!("too_many_recipes"), json!(61), json!(60)), "{v}");
}

#[tokio::test]
async fn a_body_with_plan_needs_the_plan_switched_on_and_readable() {
    let check = |w: Web| async move {
        let (st, v) = w.call("POST", "/api/shopping/lists/default/preview", json!({"recipes": [{"recipe": "leek-soup"}]})).await;
        assert_eq!(st, StatusCode::OK, "a body without plan works as before: {v}");
        let mut out = vec![];
        for uri in ["/api/shopping/lists/default/preview", "/api/shopping/lists/default/recipes"] {
            let (st, v) = w.call("POST", uri, json!({"plan": {"from": MON, "to": SUN}, "preview_token": "sp1.1.00"})).await;
            out.push((st, s(&v["error"]["code"]), v["error"]["feature"].clone()));
        }
        out
    };
    {
        let (fx, _g) = fixture!(|c: &mut Config| c.shopping.enabled = true);
        let out = check(web(&fx.svc)).await;
        assert_eq!(out, vec![(StatusCode::FORBIDDEN, "feature_off".into(), json!("meal_plan")); 2]);
        assert_eq!(count(&fx.svc.pool, "shopping_list_recipe", "").await, 0);
    }
    {
        let (fx, _g) = fixture!(|c: &mut Config| {
            c.shopping.enabled = true;
            c.meal_plan.enabled = true;
            c.access = AccessConfig::default().with(Group::MealPlanRead, Level::Admin);
        });
        let out = check(web(&fx.svc)).await;
        assert!(out.iter().all(|(st, _, _)| *st == StatusCode::FORBIDDEN), "{out:?}");
    }
    {
        let (fx, _g) = fixture!(|c: &mut Config| {
            c.shopping.enabled = true;
            c.meal_plan.enabled = true;
            c.access = AccessConfig::default().with(Group::MealPlanRead, Level::Off);
        });
        let out = check(web(&fx.svc)).await;
        assert!(out.iter().all(|(st, code, _)| *st == StatusCode::FORBIDDEN && code == "switched_off"), "{out:?}");
    }
}

// ----- the linked app --------------------------------------------------------------------------

/// The service, a dispatcher with a fixed clock and the in-memory fake destination.
struct Rig {
    fx: Fx,
    svc: AppService,
    d: Dispatcher,
    remote: Arc<FakeRemote>,
}

async fn rig(name: &str) -> Option<(Rig, tokio::sync::MutexGuard<'static, ()>)> {
    let guard = DB_LOCK.lock().await;
    let remote = FakeRemote::register(name, &["Groceries there"]);
    let settings = DestinationSettings { kind: "fake".into(), url: remote.url(), secret: Some("a-secret".into()), ..Default::default() };
    let fx = Fx::with(&files(), |c: &mut Config| {
        c.shopping.enabled = true;
        c.meal_plan.enabled = true;
        c.shopping_destination = settings;
    })
    .await?;
    wipe(&fx.svc.pool).await;
    let svc = fx.service_with(fx.cfg.clone());
    let cur = Arc::new(Mutex::new(svc.clone()));
    let d = Dispatcher::new(Arc::new(move || cur.lock().unwrap().clone())).with_clock(Clock::fixed(Utc::now()));
    Some((Rig { fx, svc, d, remote }, guard))
}

impl Rig {
    async fn plan(&self, day: &str, recipe: &str) -> String {
        let req = serde_json::from_value(json!({"day": day, "recipe": recipe})).unwrap();
        let v = self.svc.meal_plan_create(&req, None).await.expect("plan");
        v["entry"]["id"].as_str().unwrap().to_string()
    }

    async fn build(&self) -> Value {
        let req: AddRequest = serde_json::from_value(json!({"plan": {"from": MON, "to": SUN}})).unwrap();
        let p = self.svc.shopping_preview("default", &req).await.expect("preview");
        let commit = AddRequest { preview_token: Some(p.preview_token.clone()), learned: Some(p.learned.clone()), ..req };
        self.svc.shopping_recipes_add("default", &commit, None).await.expect("build")
    }

    async fn pull(&self) {
        self.d.step_with(StepOptions { pull_all: true, ignore_retry: false }).await.expect("a step");
    }

    fn there(&self) -> Vec<String> {
        let mut v: Vec<String> = self.remote.items("list-1").into_iter().map(|i| i.title).collect();
        v.sort();
        v
    }

    fn id_there(&self, needle: &str) -> String {
        self.remote.items("list-1").into_iter().find(|i| i.title.contains(needle)).unwrap().id
    }
}

#[tokio::test]
async fn an_update_is_one_outbox_row_and_the_destination_gets_it() {
    let Some((r, _g)) = rig("plan-update-dest").await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let pool = &r.fx.svc.pool;
    let soup = r.plan(MON, "leek-soup").await;
    r.svc.shopping_destination_map("default", &MapRequest { remote_list: Some("list-1".into()), ..Default::default() }).await.expect("map");
    r.pull().await;
    let rows = count(pool, "shopping_outbox", "").await;
    r.build().await;
    assert_eq!(count(pool, "shopping_outbox", "").await, rows + 1);
    assert_eq!(kinds_last(pool).await, "plan_applied");
    r.pull().await;
    assert_eq!(r.there(), vec!["2 onions", "3 leeks", "30 g butter"], "the destination gets the change");
    // the soup replaced by the stew: one row again, and the destination follows
    r.svc.meal_plan_remove(&soup, None).await.expect("remove");
    r.plan(MON, "onion-stew").await;
    r.build().await;
    assert_eq!(count(pool, "shopping_outbox", "").await, rows + 2);
    r.pull().await;
    assert_eq!(r.there(), vec!["2 onions", "500 g flour"]);
}

#[tokio::test]
async fn the_last_line_deleted_in_the_linked_app_declines_the_entry() {
    let Some((r, _g)) = rig("plan-emptied-there").await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let pool = &r.fx.svc.pool;
    r.plan(TUE, "garlic-pasta").await;
    r.build().await;
    r.svc.shopping_destination_map("default", &MapRequest { remote_list: Some("list-1".into()), ..Default::default() }).await.expect("map");
    r.pull().await;
    for needle in ["pasta", "garlic"] {
        let id = r.id_there(needle);
        r.remote.delete("list-1", &id);
        r.pull().await;
    }
    assert_eq!(count(pool, "shopping_list_plan_declined", "why = 'emptied'").await, 1);
    let v = r.build().await;
    assert_eq!(v["detail"]["recipes"], json!([]), "the recipe stays off: {v}");
}
