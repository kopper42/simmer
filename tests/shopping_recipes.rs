//! Shopping lists, recipes on a list (docs/SHOPPING_API.md, "Recipes on a list"), through the
//! HTTP router with its gate, on both backends: the preview (it writes nothing; every effect;
//! staples, optional, hidden and `&` ingredients; references expanded or not), the commit (what
//! it stores; the merge table of section 4.3 through real recipes; answers; include and
//! exclude; raise and again), the preview token (expiry, what spoils it and what does not),
//! rescale, remove and refresh against untouched, ticked, overridden and removed lines (the
//! table of section 4.4), a recipe leaving the list with its last line (clear, delete, shared
//! lines, sub-recipes, removed lines, adding it again), the AI at add time against a stub
//! model (on, off, busy, slow, garbage), the foods with a learned aisle, restoring a removed
//! line, idempotent replay and conflicts.
//!
//! Needs TEST_DATABASE_URL (skips without it). The tests share the database, so each holds
//! `DB_LOCK` and starts by emptying the shopping tables.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use common::session::{self, Login};
use common::{cook, rev, Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::shopping::SuggestTimes;
use simmer::service::AppService;
use tokio::net::TcpListener;
use tower::ServiceExt;

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @onions{2} and @leeks{3}. Season with @salt{1%tsp}.\n\n\
                    Stir in @cream{100%ml}, @?parsley{1%bunch} and @-water{1%l}. Top with @&onions{1}.\n";
const STEW: &str = "---\ntitle: Onion stew\nservings: 2\n---\n\nFry @onion{1%cup}(chopped) in @olive oil{2%tbsp}. Add @flour{500%g}, @stock cube{=1} and @salt{}.\n";
const BREAD: &str = "---\ntitle: Bread\n---\n\nMix @flour{1%kg}, @yeast{7%g} and @yuzu kosho{1%tsp}.\n";
const PASTA: &str = "---\ntitle: Garlic pasta\nservings: 2\n---\n\nCook @pasta{200%g} with @garlic{1-2%cloves} and @bbq sauce{2%cups}.\n";
const TOAST: &str = "---\ntitle: Garlic toast\nservings: 2\n---\n\nRub @bread{2%slices} with @garlic{3%cloves}. Serve with @bbq sauce{1%bottle}.\n";
const CAKE: &str = "---\ntitle: Cake\nservings: 8\n---\n\nSift @flour{1%cup} with @sugar{200%g}.\n";
const PESTO: &str = "---\ntitle: Pesto\nservings: Makes 1 cup\n---\n\nBlend @basil{2%cups} with @pine nuts{30%g} and @garlic{1%clove}.\n";
const PESTO_PASTA: &str = "---\ntitle: Pesto pasta\nservings: 2\n---\n\nCook @spaghetti{200%g} with @./sauces/pesto{4%tbsp}.\n";
const GNOCCHI: &str = "---\ntitle: Gnocchi\nservings: 2\n---\n\nCook @gnocchi{500%g} with @./sauces/pesto{}.\n";

fn files() -> Vec<(&'static str, &'static str)> {
    vec![
        ("leek-soup.cook", SOUP),
        ("onion-stew.cook", STEW),
        ("bread.cook", BREAD),
        ("garlic-pasta.cook", PASTA),
        ("garlic-toast.cook", TOAST),
        ("cake.cook", CAKE),
        ("sauces/pesto.cook", PESTO),
        ("pesto-pasta.cook", PESTO_PASTA),
        ("gnocchi.cook", GNOCCHI),
    ]
}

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
        fixture!(|c: &mut Config| c.shopping.enabled = true)
    };
}

/// Every shopping table emptied, children first (SQLite enforces the foreign keys).
async fn wipe(pool: &Pool) {
    let names = [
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
    let tables: Vec<String> = names.iter().map(|n| t(pool, n)).collect();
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

/// The kinds of the outbox rows, oldest first.
async fn outbox_kinds(pool: &Pool) -> Vec<String> {
    testing::strings(pool, &format!("SELECT change FROM {} ORDER BY id", t(pool, "outbox")), &[])
        .await
        .iter()
        .map(|c| serde_json::from_str::<Value>(c).unwrap()["kind"].as_str().unwrap().to_string())
        .collect()
}

/// The counts of every table a preview could write to.
async fn snapshot(pool: &Pool) -> Vec<i64> {
    let mut v = vec![];
    for table in ["item", "item_source", "list_recipe", "outbox", "food_aisle", "food_conversion", "density_confirmed", "setting", "item_history", "list_write"] {
        v.push(count(pool, table, "").await);
    }
    v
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

    async fn detail(&self) -> Value {
        self.ok("GET", "/api/shopping/lists/default", Value::Null).await
    }

    async fn add(&self, text: &str) -> Value {
        self.ok("POST", "/api/shopping/lists/default/items", json!({"text": text})).await
    }

    async fn preview(&self, body: Value) -> Value {
        self.ok("POST", "/api/shopping/lists/default/preview", body).await
    }

    /// Commit `body` (the request of `preview`) with its token and `extra` fields.
    async fn commit(&self, body: &Value, preview: &Value, extra: Value) -> (StatusCode, Value) {
        let mut b = body.clone();
        b["preview_token"] = preview["preview_token"].clone();
        b["learned"] = preview["learned"].clone();
        if let Value::Object(m) = extra {
            for (k, v) in m {
                b[k] = v;
            }
        }
        self.call("POST", "/api/shopping/lists/default/recipes", b).await
    }

    /// Preview and commit `body` with nothing else.
    async fn add_recipes(&self, body: Value) -> Value {
        let p = self.preview(body.clone()).await;
        let (s, v) = self.commit(&body, &p, json!({})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v
    }

    async fn tick(&self, id: &str, checked: bool) {
        self.ok("POST", "/api/shopping/lists/default/check", json!({"items": [{"id": id, "checked": checked}]})).await;
    }
}

/// The open and ticked lines of a list: `(food_key, display_text)`.
fn lines(detail: &Value) -> Vec<(String, String)> {
    detail["items"].as_array().unwrap().iter().map(|i| (i["food_key"].as_str().unwrap().to_string(), i["display_text"].as_str().unwrap().to_string())).collect()
}

fn item_of<'a>(detail: &'a Value, food_key: &str) -> &'a Value {
    detail["items"].as_array().unwrap().iter().find(|i| i["food_key"] == food_key && i["extra_of"].is_null()).unwrap_or_else(|| panic!("no line of {food_key}: {}", lines(detail).iter().map(|l| format!("{l:?}")).collect::<Vec<_>>().join(", ")))
}

fn items_of<'a>(detail: &'a Value, food_key: &str) -> Vec<&'a Value> {
    detail["items"].as_array().unwrap().iter().filter(|i| i["food_key"] == food_key).collect()
}

/// A preview line by food key (the first).
fn pline<'a>(preview: &'a Value, food_key: &str) -> &'a Value {
    preview["recipes"].as_array().unwrap().iter().flat_map(|r| r["lines"].as_array().unwrap()).find(|l| l["food_key"] == food_key).unwrap_or_else(|| panic!("no preview line of {food_key}: {preview}"))
}

fn plines<'a>(preview: &'a Value, food_key: &str) -> Vec<&'a Value> {
    preview["recipes"].as_array().unwrap().iter().flat_map(|r| r["lines"].as_array().unwrap()).filter(|l| l["food_key"] == food_key).collect()
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

// ----- the preview -----------------------------------------------------------------------------

#[tokio::test]
async fn the_preview_writes_nothing_and_shows_every_effect() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    w.add("4 leeks\n200 g butter\ncream").await;
    let d = w.detail().await;
    w.tick(&s(&item_of(&d, "butter")["id"]), true).await;
    w.ok("DELETE", &format!("/api/shopping/items/{}", s(&item_of(&d, "cream")["id"])), Value::Null).await;
    let before = snapshot(&fx.svc.pool).await;

    let p = w.preview(json!({"recipes": [{"recipe": "leek-soup", "servings": 8}]})).await;
    let r = &p["recipes"][0];
    assert_eq!((r["title"].as_str(), r["servings"].as_f64(), r["base_servings"].as_f64(), r["factor"].as_f64()), (Some("Leek soup"), Some(8.0), Some(4.0), Some(2.0)), "{r}");
    assert_eq!((r["action"].as_str(), r["present"].clone(), r["parent"].clone()), (Some("add"), Value::Null, Value::Null));
    assert!(p["preview_token"].as_str().unwrap().starts_with("sp1."), "{p}");
    assert!(p["expires_at"].is_string());

    let leeks = pline(&p, "leek");
    assert_eq!((s(&leeks["effect"]), s(&leeks["before_text"]), s(&leeks["after_text"]), s(&leeks["amount_text"])), ("merge".into(), "4 leeks".into(), "10 leeks".into(), "6".into()), "{leeks}");
    assert_eq!(leeks["item_id"], item_of(&d, "leek")["id"]);
    assert_eq!(s(&leeks["aisle_source"]), "list");
    let butter = pline(&p, "butter");
    assert_eq!((s(&butter["effect"]), butter["selected"].as_bool()), ("extra".into(), Some(true)), "a ticked line gets an extra line: {butter}");
    assert_eq!(s(&butter["after_text"]), "60 g butter");
    let onions = plines(&p, "onion");
    assert_eq!(onions.len(), 1, "the `&` reference is not counted a second time");
    assert_eq!((s(&onions[0]["effect"]), s(&onions[0]["amount_text"]), onions[0]["item_id"].clone()), ("new".into(), "4".into(), Value::Null));
    assert_eq!((s(&onions[0]["aisle"]), s(&onions[0]["aisle_source"])), ("Produce".into(), "rule".into()));
    let salt = pline(&p, "salt");
    assert_eq!((salt["staple"].as_bool(), salt["selected"].as_bool()), (Some(true), Some(false)), "a staple is skipped: {salt}");
    assert_eq!(p["skipped_staples"], json!([{"line_id": salt["id"], "food_key": "salt", "name": "salt", "amount_text": "2 tsp"}]));
    let cream = pline(&p, "cream");
    assert_eq!((s(&cream["effect"]), cream["selected"].as_bool()), ("removed".into(), Some(false)), "a removed line is not brought back unasked: {cream}");
    let parsley = pline(&p, "parsley");
    assert_eq!((parsley["optional"].as_bool(), parsley["selected"].as_bool(), s(&parsley["effect"])), (Some(true), Some(false), "new".into()));
    assert!(plines(&p, "water").is_empty(), "a hidden ingredient is left out");
    assert_eq!(p["questions"], json!([]));
    assert_eq!(p["learned"], json!({"aisles": [], "conversions": []}));

    assert_eq!(snapshot(&fx.svc.pool).await, before, "a preview writes nothing, learned aisles included");
    assert_eq!(count(&fx.svc.pool, "food_aisle", "food_key = 'onion'").await, 0);

    // asking again gives the same lines and questions
    let again = w.preview(json!({"recipes": [{"recipe": "leek-soup", "servings": 8}]})).await;
    assert_eq!(again["recipes"], p["recipes"]);

    // the request is checked as the scale endpoint checks it
    for (body, what) in [
        (json!({"recipes": [{"recipe": "bread", "servings": 4}]}), "no numeric servings"),
        (json!({"recipes": [{"recipe": "leek-soup", "servings": 4, "factor": 2}]}), "not both"),
        (json!({"recipes": [{"recipe": "leek-soup", "factor": 100}]}), "between"),
        (json!({"recipes": [{"recipe": "leek-soup", "if_present": "twice"}]}), "if_present"),
        (json!({"recipes": []}), "at least one"),
        (json!({"recipes": [{"recipe": "leek-soup"}, {"recipe": "leek-soup"}]}), "named twice"),
        (json!({"recipes": [{"recipe": "leek-soup", "expand": ["./nothing"]}]}), "not a reference"),
    ] {
        let (st, v) = w.call("POST", "/api/shopping/lists/default/preview", body.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(what), "{body}: {v}");
    }
    let (st, _) = w.call("POST", "/api/shopping/lists/default/preview", json!({"recipes": [{"recipe": "no-such-recipe"}]})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // a recipe without numeric servings takes a factor
    let p = w.preview(json!({"recipes": [{"recipe": "bread", "factor": 2}]})).await;
    assert_eq!((p["recipes"][0]["servings"].clone(), p["recipes"][0]["factor"].as_f64()), (Value::Null, Some(2.0)));
    assert_eq!(s(&pline(&p, "flour")["amount_text"]), "2 kg");
}

// ----- the commit ------------------------------------------------------------------------------

#[tokio::test]
async fn the_commit_stores_entries_unscaled_sources_and_lines() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    w.add("cream").await;
    let cream_id = s(&item_of(&w.detail().await, "cream")["id"]);
    w.ok("DELETE", &format!("/api/shopping/items/{cream_id}"), Value::Null).await;
    let rev = w.detail().await["list"]["revision"].as_i64().unwrap();

    let body = json!({"recipes": [{"recipe": "leek-soup", "servings": 8}]});
    let p = w.preview(body.clone()).await;
    let parsley = s(&pline(&p, "parsley")["id"]);
    let butter = s(&pline(&p, "butter")["id"]);
    let (st, v) = w.commit(&body, &p, json!({"include": [parsley], "exclude": [butter]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let d = &v["detail"];
    assert_eq!(v["added"].as_array().unwrap().len(), 1);
    assert_eq!(v["skipped"], json!([{"line_id": pline(&p, "cream")["id"], "item_id": cream_id, "reason": "removed"}]));
    assert!(d["list"]["revision"].as_i64().unwrap() > rev);
    let r = &d["recipes"][0];
    assert_eq!((r["recipe_title"].as_str(), r["servings"].as_f64(), r["base_servings"].as_f64(), r["scale_factor"].as_f64()), (Some("Leek soup"), Some(8.0), Some(4.0), Some(2.0)), "{r}");
    assert_eq!((r["recipe_exists"].as_bool(), r["recipe_changed"].as_bool()), (Some(true), Some(false)));
    assert_eq!(s(&item_of(d, "leek")["display_text"]), "6 leeks");
    assert_eq!(s(&item_of(d, "onion")["display_text"]), "4 onions");
    assert_eq!(s(&item_of(d, "parsley")["display_text"]), "2 bunches parsley", "an included optional line is added");
    assert!(items_of(d, "butter").is_empty(), "an excluded line is not");
    assert!(items_of(d, "cream").is_empty(), "the removed line stays removed");
    assert_eq!(count(&fx.svc.pool, "item", &format!("id = '{cream_id}' AND removed_at IS NOT NULL")).await, 1);
    assert_eq!(r["item_ids"].as_array().unwrap().len(), 3, "{r}");
    // sources keep the unscaled amount, the entry the factor
    let base: Vec<String> = testing::strings(&fx.svc.pool, &format!("SELECT CAST(base_min AS text) FROM {} WHERE name = 'leeks'", t(&fx.svc.pool, "item_source")), &[]).await;
    assert_eq!(base.len(), 1);
    assert_eq!(base[0].parse::<f64>().unwrap(), 3.0);
    assert_eq!(d["skipped_staples"], json!([{"food_key": "salt", "name": "salt", "amount_text": "2 tsp", "list_recipe_id": r["id"]}]));
    assert_eq!(outbox_kinds(&fx.svc.pool).await.last().map(String::as_str), Some("recipes_added"));
    // a rule's aisle is learned at the commit
    assert_eq!(count(&fx.svc.pool, "food_aisle", "food_key = 'leek' AND source = 'rule'").await, 1);

    // including the line of a removed food brings that line back
    let body = json!({"recipes": [{"recipe": "leek-soup", "if_present": "again"}]});
    let p = w.preview(body.clone()).await;
    let cream = pline(&p, "cream");
    assert_eq!(s(&cream["effect"]), "removed");
    let (st, v) = w.commit(&body, &p, json!({"include": [cream["id"]]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let c = item_of(&v["detail"], "cream");
    assert_eq!((s(&c["id"]), s(&c["display_text"])), (cream_id, "100 ml cream".to_string()), "the removed line came back with the recipe's amount");
    assert_eq!(v["detail"]["recipes"].as_array().unwrap().len(), 2, "`again` adds a second entry");
    // a line id that is not the preview's is refused
    let p = w.preview(body.clone()).await;
    let (st, v) = w.commit(&body, &p, json!({"exclude": ["r9-l9"]})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
}

#[tokio::test]
async fn the_merge_table_holds_through_real_recipes() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let body = json!({"recipes": [{"recipe": "leek-soup"}, {"recipe": "onion-stew"}, {"recipe": "bread"}, {"recipe": "garlic-pasta"}, {"recipe": "garlic-toast"}], "skip_staples": false});
    let p = w.preview(body.clone()).await;
    // lines of one food in one request end on one line
    let onions = plines(&p, "onion");
    assert_eq!(onions.len(), 2);
    assert_eq!(onions[0]["with"], json!([onions[1]["id"]]));
    assert_eq!(s(&onions[0]["after_text"]), "2 + 1 cup onions (chopped)");
    assert_eq!(s(&onions[0]["apart"]), "needs_conversion");
    let q = &p["questions"][0];
    assert_eq!((s(&q["id"]), s(&q["food_key"]), s(&q["kind"]), q["suggestion"].clone()), ("q1".into(), "onion".into(), "conversion".into(), Value::Null), "{q}");
    assert_eq!(q["amounts"], json!(["2", "1 cup"]));
    assert_eq!(q["line_ids"], json!([onions[0]["id"], onions[1]["id"]]));
    assert_eq!(onions[1]["question_id"], json!("q1"));
    assert_eq!(p["questions"].as_array().unwrap().len(), 1, "{}", p["questions"]);
    assert_eq!(s(&pline(&p, "flour")["after_text"]), "1.5 kg flour", "500 g + 1 kg");
    assert_eq!(s(&pline(&p, "garlic")["after_text"]), "4–5 cloves garlic", "1–2 cloves + 3 cloves");
    assert_eq!(s(&pline(&p, "salt")["after_text"]), "1 tsp salt (and to taste)");
    let bbq = pline(&p, "bbq sauce");
    assert_eq!((s(&bbq["after_text"]), s(&bbq["apart"]), bbq["question_id"].clone()), ("2 cups + 1 bottle bbq sauce".into(), "package".into(), Value::Null), "{bbq}");
    assert_eq!(s(&pline(&p, "stock cube")["amount_text"]), "1");

    // the commit with an answer: a text becomes the line's override
    let (st, v) = w.commit(&body, &p, json!({"answers": {"q1": {"use": "text", "text": "3 onions"}}})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let d = &v["detail"];
    let on = item_of(d, "onion");
    assert_eq!((s(&on["override_text"]), s(&on["display_text"]), on["question"].clone()), ("3 onions".into(), "3 onions".into(), Value::Null), "{on}");
    assert_eq!(s(&on["calculated_text"]), "2 + 1 cup onions (chopped)");
    assert_eq!(s(&item_of(d, "flour")["display_text"]), "1.5 kg flour");
    assert_eq!(item_of(d, "flour")["sources"].as_array().unwrap().len(), 2);
    assert_eq!(s(&item_of(d, "garlic")["display_text"]), "4–5 cloves garlic");
    assert_eq!(d["recipes"].as_array().unwrap().len(), 5);

    // 1 cup flour + the 1.5 kg there: combined through the table's density, as an estimate
    let p = w.preview(json!({"recipes": [{"recipe": "cake"}]})).await;
    let fl = pline(&p, "flour");
    assert_eq!(s(&fl["effect"]), "merge");
    assert!(s(&fl["after_text"]).starts_with("≈ 1."), "{fl}");

    // "apart" is remembered: the line does not ask again
    let body = json!({"recipes": [{"recipe": "leek-soup", "if_present": "again"}, {"recipe": "onion-stew", "if_present": "again"}]});
    w.ok("PATCH", &format!("/api/shopping/items/{}", s(&on["id"])), json!({"reset_override": true})).await;
    let p = w.preview(body.clone()).await;
    assert_eq!(p["questions"].as_array().unwrap().len(), 1, "{}", p["questions"]);
    let (st, v) = w.commit(&body, &p, json!({"answers": {"q1": {"use": "apart"}}})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let on = item_of(&v["detail"], "onion");
    assert_eq!((on["question"].clone(), s(&on["apart"])), (Value::Null, "needs_conversion".into()), "{on}");
    // an answer to no question, or of no kind, is refused
    let p = w.preview(body.clone()).await;
    let (st, _) = w.commit(&body, &p, json!({"answers": {"q7": {"use": "apart"}}})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = w.commit(&body, &p, json!({"answers": {"q1": {"use": "maybe"}}})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn staples_are_skipped_unless_included_or_the_switch_is_off() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let body = json!({"recipes": [{"recipe": "onion-stew"}]});
    let p = w.preview(body.clone()).await;
    let oil = pline(&p, "olive oil");
    assert_eq!((oil["staple"].as_bool(), oil["selected"].as_bool()), (Some(true), Some(false)));
    assert_eq!(p["skipped_staples"].as_array().unwrap().len(), 2, "olive oil and salt: {}", p["skipped_staples"]);
    let (st, v) = w.commit(&body, &p, json!({"include": [oil["id"]]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let d = &v["detail"];
    assert_eq!(s(&item_of(d, "olive oil")["display_text"]), "2 tbsp olive oil");
    assert!(items_of(d, "salt").is_empty());
    let skipped: Vec<String> = d["skipped_staples"].as_array().unwrap().iter().map(|x| s(&x["food_key"])).collect();
    assert_eq!(skipped, vec!["salt"], "an included staple is not listed as skipped");

    // the request may switch skipping off, and so may the household
    assert_eq!(p["skip_staples_default"], json!(true), "the household's setting");
    let p = w.preview(json!({"recipes": [{"recipe": "leek-soup"}], "skip_staples": false})).await;
    assert_eq!(pline(&p, "salt")["selected"], json!(true));
    assert_eq!(p["skipped_staples"], json!([]));
    assert_eq!(p["skip_staples_default"], json!(true), "the household's setting, whatever the request says");
    w.ok("PUT", "/api/shopping/settings", json!({"skip_staples": false})).await;
    let p = w.preview(json!({"recipes": [{"recipe": "leek-soup"}]})).await;
    assert_eq!(pline(&p, "salt")["selected"], json!(true));
    assert_eq!(p["skip_staples_default"], json!(false));
    let p = w.preview(json!({"recipes": [{"recipe": "leek-soup"}], "skip_staples": true})).await;
    assert_eq!((pline(&p, "salt")["selected"].clone(), p["skip_staples_default"].clone()), (json!(false), json!(false)));
}

// ----- references ------------------------------------------------------------------------------

#[tokio::test]
async fn a_reference_is_a_line_or_an_entry_of_its_own() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    // not expanded: a line named after the recipe
    let p = w.preview(json!({"recipes": [{"recipe": "pesto-pasta"}]})).await;
    let r = pline(&p, "pesto");
    assert_eq!(r["reference"], json!({"path": "sauces/pesto.cook", "title": "Pesto", "expanded": false, "needs_servings": false}));
    assert_eq!((r["selected"].as_bool(), s(&r["after_text"])), (Some(true), "1/4 cup Pesto".to_string()), "{r}");

    // expanded: its ingredients are an entry with a parent, scaled by asked over made, times the parent
    let body = json!({"recipes": [{"recipe": "pesto-pasta", "servings": 4, "expand": ["./sauces/pesto"]}]});
    let p = w.preview(body.clone()).await;
    assert_eq!(p["recipes"].as_array().unwrap().len(), 2);
    let child = &p["recipes"][1];
    assert_eq!((child["parent"].as_u64(), child["title"].as_str(), child["needs_servings"].as_bool()), (Some(0), Some("Pesto"), Some(false)), "{child}");
    assert!((child["factor"].as_f64().unwrap() - 0.5).abs() < 1e-3, "4 tbsp of a recipe that makes 1 cup, for twice the servings: {child}");
    assert_eq!(s(&pline(&p, "basil")["after_text"]), "1 cup basil");
    let r = pline(&p, "pesto");
    assert_eq!((r["reference"]["expanded"].as_bool(), r["selected"].as_bool()), (Some(true), Some(false)));
    let (st, v) = w.commit(&body, &p, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let d = &v["detail"];
    let parent = d["recipes"].as_array().unwrap().iter().find(|r| r["recipe_title"] == "Pesto pasta").unwrap().clone();
    let sub = d["recipes"].as_array().unwrap().iter().find(|r| r["recipe_title"] == "Pesto").unwrap().clone();
    assert_eq!(sub["parent_id"], parent["id"]);
    assert_eq!(v["added"].as_array().unwrap().len(), 2);
    assert!(items_of(d, "pesto").is_empty(), "an expanded reference is not a line");
    assert_eq!(s(&item_of(d, "basil")["display_text"]), "1 cup basil");
    // the parent's rescale takes the sub-recipe along, and removing it removes both
    let rev = d["list"]["revision"].as_i64().unwrap();
    let v = w.ok("PATCH", &format!("/api/shopping/lists/default/recipes/{}", s(&parent["id"])), json!({"servings": 8, "expected_revision": rev})).await;
    assert_eq!(v["rescaled"].as_array().unwrap().len(), 2);
    assert_eq!(s(&item_of(&v["detail"], "basil")["display_text"]), "2 cups basil");
    let v = w.ok("DELETE", &format!("/api/shopping/lists/default/recipes/{}", s(&parent["id"])), Value::Null).await;
    assert_eq!(v["removed"].as_array().unwrap().len(), 2);
    assert_eq!(v["detail"]["recipes"], json!([]));
    assert_eq!(v["detail"]["items"], json!([]));

    // an amount that cannot be compared needs servings: the preview says so, the commit refuses
    let body = json!({"recipes": [{"recipe": "gnocchi", "expand": ["sauces/pesto.cook"]}]});
    let p = w.preview(body.clone()).await;
    assert_eq!(p["recipes"][1]["needs_servings"], json!(true));
    assert_eq!(pline(&p, "pesto")["reference"]["needs_servings"], json!(true));
    let (st, v) = w.commit(&body, &p, json!({})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let body = json!({"recipes": [{"recipe": "gnocchi", "expand": [{"path": "sauces/pesto.cook", "servings": 2}]}]});
    let p = w.preview(body.clone()).await;
    assert_eq!((p["recipes"][1]["factor"].as_f64(), p["recipes"][1]["needs_servings"].as_bool()), (Some(2.0), Some(false)));
    let (st, v) = w.commit(&body, &p, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
}

// ----- a recipe that is there already ----------------------------------------------------------

#[tokio::test]
async fn a_recipe_on_the_list_is_raised_or_added_again() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    w.add_recipes(json!({"recipes": [{"recipe": "leek-soup", "servings": 4}]})).await;
    let body = json!({"recipes": [{"recipe": "leek-soup", "servings": 2}]});
    let p = w.preview(body.clone()).await;
    let r = &p["recipes"][0];
    assert_eq!((s(&r["action"]), r["present"]["servings"].as_f64(), r["servings"].as_f64(), r["factor"].as_f64()), ("raise".into(), Some(4.0), Some(6.0), Some(1.5)), "{r}");
    let leeks = pline(&p, "leek");
    assert!(s(&leeks["id"]).contains("-s"), "{leeks}");
    assert_eq!((s(&leeks["effect"]), s(&leeks["before_text"]), s(&leeks["after_text"]), s(&leeks["amount_text"])), ("merge".into(), "3 leeks".into(), "4 1/2 leeks".into(), "1 1/2".into()), "{leeks}");
    let (st, v) = w.commit(&body, &p, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let d = &v["detail"];
    assert_eq!(d["recipes"].as_array().unwrap().len(), 1, "raised, not added");
    assert_eq!((d["recipes"][0]["servings"].as_f64(), v["raised"].as_array().unwrap().len(), v["added"].as_array().unwrap().len()), (Some(6.0), 1, 0));
    assert_eq!(s(&item_of(d, "leek")["display_text"]), "4 1/2 leeks");

    let v = w.add_recipes(json!({"recipes": [{"recipe": "leek-soup", "servings": 2, "if_present": "again"}]})).await;
    assert_eq!(v["detail"]["recipes"].as_array().unwrap().len(), 2);
    assert_eq!(s(&item_of(&v["detail"], "leek")["display_text"]), "6 leeks");
}

// ----- the token -------------------------------------------------------------------------------

#[tokio::test]
async fn a_token_expires_and_is_spoiled_by_what_the_preview_showed_but_not_by_a_tick() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    w.add("2 leeks").await;
    let body = json!({"recipes": [{"recipe": "leek-soup"}]});

    // missing, malformed, expired, forged
    let p = w.preview(body.clone()).await;
    let (st, _) = w.call("POST", "/api/shopping/lists/default/recipes", body.clone()).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = w.commit(&body, &json!({"preview_token": "nonsense"}), json!({})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let tok = s(&p["preview_token"]);
    let parts: Vec<&str> = tok.split('.').collect();
    let (st, v) = w.commit(&body, &json!({"preview_token": format!("sp1.1000.{}", parts[2])}), json!({})).await;
    assert_eq!((st, s(&v["error"]["code"]), s(&v["error"]["reason"])), (StatusCode::CONFLICT, "preview_expired".into(), "expired".into()), "{v}");
    assert!(v["error"]["preview"]["preview_token"].is_string(), "a fresh preview comes with it");
    let later = parts[1].parse::<i64>().unwrap() + 60;
    let (st, v) = w.commit(&body, &json!({"preview_token": format!("sp1.{later}.{}", parts[2])}), json!({})).await;
    assert_eq!((st, s(&v["error"]["reason"])), (StatusCode::CONFLICT, "changed".into()), "a stretched expiry is a forged token: {v}");
    let other = json!({"recipes": [{"recipe": "leek-soup", "servings": 8}]});
    let (st, _) = w.commit(&other, &p, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "the token is of another request");
    assert_eq!(count(&fx.svc.pool, "list_recipe", "").await, 0);

    // a hand-added line of another food does not spoil it; a change to a touched line does
    let p = w.preview(body.clone()).await;
    w.add("milk").await;
    w.add("1 leek").await;
    let (st, v) = w.commit(&body, &p, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    let fresh = v["error"]["preview"].clone();
    assert_eq!(s(&pline(&fresh, "leek")["before_text"]), "3 leeks", "the fresh preview shows the list as it is");
    assert_eq!((fresh["suggesting"].clone(), fresh["skip_staples_default"].clone()), (json!(false), json!(true)), "{fresh}");
    let (st, v) = w.commit(&body, &fresh, json!({})).await;
    assert_eq!(st, StatusCode::OK, "the fresh preview's token is good: {v}");

    // a tick does not spoil it: the amount goes on an extra line instead
    let p = w.preview(json!({"recipes": [{"recipe": "leek-soup", "if_present": "again"}]})).await;
    let leek_id = s(&item_of(&w.detail().await, "leek")["id"]);
    w.tick(&leek_id, true).await;
    let (st, v) = w.commit(&json!({"recipes": [{"recipe": "leek-soup", "if_present": "again"}]}), &p, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let extra = items_of(&v["detail"], "leek").into_iter().find(|i| !i["extra_of"].is_null()).expect("an extra line");
    assert_eq!((s(&extra["extra_of"]), s(&extra["display_text"])), (leek_id, "3 leeks".into()));

    // the staples, or the recipe, changed
    let body = json!({"recipes": [{"recipe": "onion-stew"}]});
    let p = w.preview(body.clone()).await;
    w.ok("DELETE", "/api/shopping/staples/salt", Value::Null).await;
    let (st, _) = w.commit(&body, &p, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "a staple changed");
    let p = w.preview(body.clone()).await;
    fx.svc.update_recipe_opts("onion-stew", cook(&STEW.replace("@flour{500%g}", "@flour{600%g}")), rev(&fx.remote_blob("onion-stew.cook"))).await.unwrap();
    let (st, v) = w.commit(&body, &p, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "the recipe changed: {v}");
    assert_eq!(s(&pline(&v["error"]["preview"], "flour")["amount_text"]), "600 g");
}

// ----- rescale, remove, refresh (section 4.4) --------------------------------------------------

#[tokio::test]
async fn rescale_and_remove_follow_the_table_of_ticked_changed_and_removed_lines() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let v = w.add_recipes(json!({"recipes": [{"recipe": "leek-soup", "servings": 4}]})).await;
    let d = &v["detail"];
    let entry = s(&d["recipes"][0]["id"]);
    let (butter, onion, cream) = (s(&item_of(d, "butter")["id"]), s(&item_of(d, "onion")["id"]), s(&item_of(d, "cream")["id"]));
    w.tick(&butter, true).await;
    w.ok("PATCH", &format!("/api/shopping/items/{onion}"), json!({"amount": "5"})).await;
    w.ok("DELETE", &format!("/api/shopping/items/{cream}"), Value::Null).await;
    let rev = w.detail().await["list"]["revision"].as_i64().unwrap();
    let uri = format!("/api/shopping/lists/default/recipes/{entry}");

    // a stale revision is a conflict
    let (st, v) = w.call("PATCH", &uri, json!({"servings": 8, "expected_revision": rev - 1})).await;
    assert_eq!((st, s(&v["error"]["code"])), (StatusCode::CONFLICT, "conflict".into()), "{v}");

    // up: the untouched line grows, the ticked one stays and its extra goes on an extra line,
    // the changed one keeps its text, the removed one stays removed
    let v = w.ok("PATCH", &uri, json!({"servings": 8, "expected_revision": rev})).await;
    let d = &v["detail"];
    assert_eq!(s(&item_of(d, "leek")["display_text"]), "6 leeks");
    let b = item_of(d, "butter");
    assert_eq!((b["checked"].as_bool(), s(&b["bought_text"]), s(&b["display_text"])), (Some(true), "30 g".into(), "60 g butter".into()), "the line stays ticked as bought: {b}");
    let extras: Vec<&Value> = items_of(d, "butter").into_iter().filter(|i| !i["extra_of"].is_null()).collect();
    assert_eq!(extras.len(), 1);
    assert_eq!((s(&extras[0]["extra_of"]), s(&extras[0]["display_text"]), extras[0]["checked"].as_bool()), (butter.clone(), "30 g butter".into(), Some(false)));
    let o = item_of(d, "onion");
    assert_eq!((s(&o["display_text"]), s(&o["calculated_text"])), ("5 onions".into(), "4 onions".into()), "{o}");
    assert!(items_of(d, "cream").is_empty());
    assert_eq!(d["recipes"][0]["servings"].as_f64(), Some(8.0));
    assert_eq!(outbox_kinds(&fx.svc.pool).await.last().map(String::as_str), Some("recipe_rescaled"));
    // up again: the one extra line is updated, not doubled
    let v = w.ok("PATCH", &uri, json!({"factor": 3})).await;
    let extras: Vec<&Value> = items_of(&v["detail"], "butter").into_iter().filter(|i| !i["extra_of"].is_null()).collect();
    assert_eq!(extras.len(), 1);
    assert_eq!(s(&extras[0]["display_text"]), "60 g butter");

    // down: the extra line goes, the ticked line says what was bought
    let v = w.ok("PATCH", &uri, json!({"servings": 2})).await;
    let d = &v["detail"];
    assert_eq!(items_of(d, "butter").len(), 1, "the extra line is no longer needed");
    let b = item_of(d, "butter");
    assert_eq!((b["checked"].as_bool(), s(&b["bought_note"])), (Some(true), "bought 30 g, now needed 15 g".into()), "{b}");
    assert_eq!(s(&item_of(d, "leek")["display_text"]), "1 1/2 leeks");

    // remove: the untouched line goes, the ticked one stays as no longer needed, the changed one
    // stays as a hand-added line, the removed one stays removed
    let v = w.ok("DELETE", &format!("{uri}?expected_revision={}", d["list"]["revision"]), Value::Null).await;
    let d = &v["detail"];
    assert!(items_of(d, "leek").is_empty());
    let b = item_of(d, "butter");
    assert_eq!((b["checked"].as_bool(), s(&b["bought_note"])), (Some(true), "bought 30 g, no longer needed".into()), "{b}");
    let o = item_of(d, "onion");
    assert_eq!((s(&o["display_text"]), o["sources"].as_array().unwrap().len()), ("5 onions".into(), 0));
    assert_eq!(count(&fx.svc.pool, "item", &format!("id = '{cream}' AND removed_at IS NOT NULL")).await, 1);
    assert_eq!(d["recipes"], json!([]));
    assert_eq!(d["skipped_staples"], json!([]));
    assert_eq!(outbox_kinds(&fx.svc.pool).await.last().map(String::as_str), Some("recipe_removed"));
    let (st, _) = w.call("DELETE", &uri, Value::Null).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn unticking_after_a_rescale_does_not_count_the_extra_twice() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let v = w.add_recipes(json!({"recipes": [{"recipe": "leek-soup", "servings": 4}]})).await;
    let entry = s(&v["detail"]["recipes"][0]["id"]);
    let butter = s(&item_of(&v["detail"], "butter")["id"]);
    w.tick(&butter, true).await;
    w.ok("PATCH", &format!("/api/shopping/lists/default/recipes/{entry}"), json!({"servings": 8})).await;
    w.tick(&butter, false).await;
    let d = w.detail().await;
    let b = items_of(&d, "butter");
    assert_eq!(b.len(), 1, "the line and its extra line are one again");
    assert_eq!(s(&b[0]["display_text"]), "60 g butter");
}

#[tokio::test]
async fn a_refresh_reads_the_recipe_again_at_the_same_servings() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let v = w.add_recipes(json!({"recipes": [{"recipe": "onion-stew", "servings": 4}]})).await;
    let entry = s(&v["detail"]["recipes"][0]["id"]);
    fx.svc
        .update_recipe_opts("onion-stew", cook(&STEW.replace("@flour{500%g}", "@flour{300%g}").replace("@stock cube{=1}", "@stock cube{=1} and @thyme{2%sprigs}")), rev(&fx.remote_blob("onion-stew.cook")))
        .await
        .unwrap();
    let d = w.detail().await;
    assert_eq!(d["recipes"][0]["recipe_changed"], json!(true));
    assert_eq!(s(&item_of(&d, "flour")["display_text"]), "1 kg flour", "the list does not follow a recipe edit on its own");
    let v = w.ok("POST", &format!("/api/shopping/lists/default/recipes/{entry}/refresh"), Value::Null).await;
    let d = &v["detail"];
    assert_eq!(d["recipes"][0]["recipe_changed"], json!(false));
    assert_eq!(d["recipes"][0]["servings"].as_f64(), Some(4.0));
    assert_eq!(s(&item_of(d, "flour")["display_text"]), "600 g flour");
    assert_eq!(s(&item_of(d, "thyme")["display_text"]), "4 sprigs thyme");
    assert_eq!(s(&item_of(d, "stock cube")["display_text"]), "1 stock cube");
    assert_eq!(outbox_kinds(&fx.svc.pool).await.last().map(String::as_str), Some("recipe_refreshed"));
    // a recipe that is gone cannot be refreshed
    fx.svc.delete_recipe_opts("onion-stew", rev(&fx.remote_blob("onion-stew.cook"))).await.unwrap();
    let (st, v) = w.call("POST", &format!("/api/shopping/lists/default/recipes/{entry}/refresh"), json!({})).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(w.detail().await["recipes"][0]["recipe_exists"], json!(false));
}

// ----- restore, foods, replay -------------------------------------------------------------------

#[tokio::test]
async fn a_removed_line_comes_back_and_foods_list_their_aisles() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    w.add("3 leeks\npaper towels").await;
    let d = w.detail().await;
    let leek = s(&item_of(&d, "leek")["id"]);
    let (st, _) = w.call("POST", &format!("/api/shopping/items/{leek}/restore"), Value::Null).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "a line that is not removed");
    w.ok("DELETE", &format!("/api/shopping/items/{leek}"), Value::Null).await;
    let v = w.ok("POST", &format!("/api/shopping/items/{leek}/restore"), Value::Null).await;
    assert_eq!((s(&v["item"]["id"]), s(&v["item"]["display_text"])), (leek.clone(), "3 leeks".into()));
    assert_eq!(outbox_kinds(&fx.svc.pool).await.last().map(String::as_str), Some("item_restored"));
    // adding the food by hand brings the removed line back on its own: nothing left to restore
    w.ok("DELETE", &format!("/api/shopping/items/{leek}"), Value::Null).await;
    w.add("2 leeks").await;
    assert_eq!(s(&item_of(&w.detail().await, "leek")["id"]), leek);
    let (st, _) = w.call("POST", &format!("/api/shopping/items/{leek}/restore"), Value::Null).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // a ticked line comes back ticked
    w.tick(&leek, true).await;
    w.ok("DELETE", &format!("/api/shopping/items/{leek}"), Value::Null).await;
    let v = w.ok("POST", &format!("/api/shopping/items/{leek}/restore"), Value::Null).await;
    assert_eq!((s(&v["item"]["id"]), v["item"]["checked"].as_bool()), (leek.clone(), Some(true)));

    w.ok("PUT", "/api/shopping/foods/paper%20towels/aisle", json!({"aisle": "Household"})).await;
    let v = w.ok("GET", "/api/shopping/foods", Value::Null).await;
    let foods = v["foods"].as_array().unwrap();
    assert!(foods.iter().any(|f| f == &json!({"food_key": "paper towel", "name": "paper towels", "aisle": "Household", "source": "user"})), "{v}");
    assert!(foods.iter().any(|f| f["food_key"] == "leek" && f["source"] == "rule" && f["aisle"] == "Produce"), "{v}");
    let names: Vec<String> = foods.iter().map(|f| s(&f["name"]).to_lowercase()).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);
}

#[tokio::test]
async fn a_commit_replays_with_its_key() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let body = json!({"recipes": [{"recipe": "leek-soup"}]});
    let p = w.preview(body.clone()).await;
    let mut b = body.clone();
    b["preview_token"] = p["preview_token"].clone();
    let (st, first) = w.send("POST", "/api/shopping/lists/default/recipes", &[("idempotency-key", "add-soup-1")], b.clone()).await;
    assert_eq!(st, StatusCode::OK, "{first}");
    let (st, again) = w.send("POST", "/api/shopping/lists/default/recipes", &[("idempotency-key", "add-soup-1")], b.clone()).await;
    assert_eq!((st, again["replayed"].as_bool()), (StatusCode::OK, Some(true)), "{again}");
    assert_eq!(again["change"], first["change"]);
    assert_eq!(count(&fx.svc.pool, "list_recipe", "").await, 1);
    b["exclude"] = json!(["r0-l1"]);
    let (st, v) = w.send("POST", "/api/shopping/lists/default/recipes", &[("idempotency-key", "add-soup-1")], b).await;
    assert_eq!((st, s(&v["error"]["code"])), (StatusCode::UNPROCESSABLE_ENTITY, "idempotency_key_reused".into()));
}

// ----- a recipe leaves the list with its last line --------------------------------------------

impl Web {
    async fn clear(&self) -> Value {
        self.ok("POST", "/api/shopping/lists/default/clear-checked", Value::Null).await
    }

    async fn remove(&self, id: &str) -> Value {
        self.ok("DELETE", &format!("/api/shopping/items/{id}"), Value::Null).await
    }

    /// Tick every open line whose food is not one of `keep`.
    async fn tick_all_but(&self, keep: &[&str]) {
        let d = self.detail().await;
        for i in d["items"].as_array().unwrap() {
            if i["checked"] == json!(false) && !keep.contains(&i["food_key"].as_str().unwrap()) {
                self.tick(&s(&i["id"]), true).await;
            }
        }
    }
}

/// The titles of the recipes on a list, sorted (those of one add share their time).
fn recipe_titles(detail: &Value) -> Vec<String> {
    let mut t: Vec<String> = detail["recipes"].as_array().unwrap().iter().map(|r| s(&r["recipe_title"])).collect();
    t.sort();
    t
}

fn entry_of(detail: &Value, title: &str) -> String {
    s(&detail["recipes"].as_array().unwrap().iter().find(|r| r["recipe_title"] == title).unwrap_or_else(|| panic!("no recipe {title}: {}", detail["recipes"]))["id"])
}

#[tokio::test]
async fn adding_a_recipe_again_after_its_lines_were_cleared_adds_it_anew() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let v = w.add_recipes(json!({"recipes": [{"recipe": "onion-stew", "servings": 2}]})).await;
    let entry = entry_of(&v["detail"], "Onion stew");
    let first: Vec<String> = lines(&v["detail"]).into_iter().map(|l| l.0).collect();
    assert!(first.len() >= 2, "{first:?}");
    w.tick_all_but(&[]).await;
    let c = w.clear().await;
    assert_eq!((c["removed"].as_u64(), c["recipes_removed"].clone()), (Some(first.len() as u64), json!([entry])), "{c}");
    let d = w.detail().await;
    assert_eq!((d["recipes"].clone(), d["items"].clone(), d["skipped_staples"].clone()), (json!([]), json!([]), json!([])));
    assert_eq!(outbox_kinds(&fx.svc.pool).await.last().map(String::as_str), Some("cleared"), "one row, as before");
    assert_eq!(count(&fx.svc.pool, "list_recipe", "").await, 0);
    // a clear with nothing ticked changes nothing and names no recipe
    let again = w.clear().await;
    assert_eq!((again["removed"].as_u64(), again["recipes_removed"].clone(), again["change"].clone()), (Some(0), json!([]), c["change"].clone()));

    // the next add is an add, at the servings asked, with every line
    let body = json!({"recipes": [{"recipe": "onion-stew", "servings": 2}]});
    let p = w.preview(body.clone()).await;
    let r = &p["recipes"][0];
    assert_eq!((s(&r["action"]), r["present"].clone(), r["factor"].as_f64()), ("add".into(), Value::Null, Some(1.0)), "{r}");
    let (st, v) = w.commit(&body, &p, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["added"].as_array().unwrap().len(), v["raised"].as_array().unwrap().len()), (1, 0), "{v}");
    let d = &v["detail"];
    assert_eq!(d["recipes"][0]["servings"].as_f64(), Some(2.0));
    let again: Vec<String> = lines(d).into_iter().map(|l| l.0).collect();
    assert_eq!(again, first);
}

#[tokio::test]
async fn a_recipe_stays_while_a_line_of_it_is_open_or_ticked() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let v = w.add_recipes(json!({"recipes": [{"recipe": "leek-soup", "servings": 4}]})).await;
    let entry = entry_of(&v["detail"], "Leek soup");
    // one line open: the clear leaves the recipe
    w.tick_all_but(&["leek"]).await;
    let c = w.clear().await;
    assert_eq!(c["recipes_removed"], json!([]), "{c}");
    let d = w.detail().await;
    assert_eq!(recipe_titles(&d), vec!["Leek soup"]);
    let leek = s(&item_of(&d, "leek")["id"]);
    assert_eq!(d["recipes"][0]["item_ids"], json!([leek.clone()]));
    // every line ticked but not cleared: it stays, and unticking still works
    w.tick(&leek, true).await;
    assert_eq!(recipe_titles(&w.detail().await), vec!["Leek soup"]);
    w.tick(&leek, false).await;
    let d = w.detail().await;
    assert_eq!((item_of(&d, "leek")["checked"].clone(), recipe_titles(&d)), (json!(false), vec!["Leek soup".to_string()]));
    w.tick(&leek, true).await;
    let c = w.clear().await;
    assert_eq!(c["recipes_removed"], json!([entry]), "{c}");
    assert_eq!(w.detail().await["recipes"], json!([]));
}

#[tokio::test]
async fn lines_removed_by_hand_go_with_their_recipe_and_come_back_with_the_next_add() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let v = w.add_recipes(json!({"recipes": [{"recipe": "leek-soup", "servings": 4}]})).await;
    let d = &v["detail"];
    let entry = entry_of(d, "Leek soup");
    let first: Vec<String> = lines(d).into_iter().map(|l| l.0).collect();
    let (butter, cream) = (s(&item_of(d, "butter")["id"]), s(&item_of(d, "cream")["id"]));
    // removed by hand while other lines are open: the recipe stays
    assert_eq!(w.remove(&butter).await["recipes_removed"], json!([]));
    assert_eq!(w.remove(&cream).await["recipes_removed"], json!([]));
    assert_eq!(recipe_titles(&w.detail().await), vec!["Leek soup"]);
    let p = w.preview(json!({"recipes": [{"recipe": "leek-soup", "servings": 4, "if_present": "again"}]})).await;
    assert_eq!(s(&pline(&p, "butter")["effect"]), "removed", "a removed line holds its food back while the recipe is there");
    // the rest ticked and cleared: the recipe goes, and its removed lines with it
    w.tick_all_but(&[]).await;
    let c = w.clear().await;
    assert_eq!(c["recipes_removed"], json!([entry]), "{c}");
    assert_eq!(count(pool, "item", "").await, 0, "no removed line is left behind");
    assert_eq!(count(pool, "item_source", "").await, 0);
    // the next add offers and adds every line, those removed before too
    let body = json!({"recipes": [{"recipe": "leek-soup", "servings": 4}]});
    let p = w.preview(body.clone()).await;
    assert_eq!(s(&p["recipes"][0]["action"]), "add");
    for food in ["butter", "cream"] {
        let l = pline(&p, food);
        assert_eq!((s(&l["effect"]), l["selected"].as_bool()), ("new".into(), Some(true)), "{l}");
    }
    let (st, v) = w.commit(&body, &p, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(lines(&v["detail"]).into_iter().map(|l| l.0).collect::<Vec<_>>(), first);
}

#[tokio::test]
async fn removing_the_last_line_by_hand_removes_the_recipe() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let v = w.add_recipes(json!({"recipes": [{"recipe": "garlic-pasta", "servings": 2}]})).await;
    let entry = entry_of(&v["detail"], "Garlic pasta");
    let ids: Vec<String> = v["detail"]["items"].as_array().unwrap().iter().map(|i| s(&i["id"])).collect();
    let (last, rest) = ids.split_last().unwrap();
    // a ticked line keeps it too
    w.tick(&rest[0], true).await;
    for id in rest.iter().skip(1) {
        assert_eq!(w.remove(id).await["recipes_removed"], json!([]));
    }
    w.tick(&rest[0], false).await;
    assert_eq!(w.remove(&rest[0]).await["recipes_removed"], json!([]));
    assert_eq!(recipe_titles(&w.detail().await), vec!["Garlic pasta"]);
    let uri = format!("/api/shopping/items/{last}");
    let (st, v) = w.send("DELETE", &uri, &[("idempotency-key", "rm-last")], Value::Null).await;
    assert_eq!((st, v["recipes_removed"].clone(), s(&v["removed"])), (StatusCode::OK, json!([entry]), last.clone()), "{v}");
    assert_eq!(outbox_kinds(pool).await.last().map(String::as_str), Some("item_removed"));
    let d = w.detail().await;
    assert_eq!((d["recipes"].clone(), d["items"].clone()), (json!([]), json!([])));
    assert_eq!(count(pool, "item", "").await, 0, "the removed lines went with the recipe");
    // a replay answers what it answered
    let (st, again) = w.send("DELETE", &uri, &[("idempotency-key", "rm-last")], Value::Null).await;
    assert_eq!((st, again["replayed"].as_bool(), again["recipes_removed"].clone(), again["change"].clone()), (StatusCode::OK, Some(true), json!([entry]), v["change"].clone()));
    // the line is gone for good: nothing to restore
    let (st, _) = w.call("POST", &format!("/api/shopping/items/{last}/restore"), Value::Null).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_recipe_and_its_sub_recipe_leave_together() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let v = w.add_recipes(json!({"recipes": [{"recipe": "pesto-pasta", "servings": 2, "expand": ["./sauces/pesto"]}]})).await;
    let d = &v["detail"];
    let (parent, sub) = (entry_of(d, "Pesto pasta"), entry_of(d, "Pesto"));
    // the sub-recipe's lines cleared, the parent's open: both stay
    w.tick_all_but(&["spaghetti"]).await;
    assert_eq!(w.clear().await["recipes_removed"], json!([]));
    assert_eq!(recipe_titles(&w.detail().await), vec!["Pesto", "Pesto pasta"]);
    // the parent's last line goes: both go
    w.tick_all_but(&[]).await;
    let c = w.clear().await;
    assert_eq!(c["recipes_removed"], json!([parent, sub]), "{c}");
    assert_eq!(w.detail().await["recipes"], json!([]));

    // the other way round: the parent's line cleared while the sub-recipe has a line
    w.add_recipes(json!({"recipes": [{"recipe": "pesto-pasta", "servings": 2, "expand": ["./sauces/pesto"]}]})).await;
    let d = w.detail().await;
    w.tick(&s(&item_of(&d, "spaghetti")["id"]), true).await;
    assert_eq!(w.clear().await["recipes_removed"], json!([]));
    assert_eq!(recipe_titles(&w.detail().await), vec!["Pesto", "Pesto pasta"], "the parent stays for its sub-recipe");
    // its lines removed by hand, the last one takes both
    let d = w.detail().await;
    let ids: Vec<String> = d["items"].as_array().unwrap().iter().map(|i| s(&i["id"])).collect();
    let (last, rest) = ids.split_last().unwrap();
    for id in rest {
        assert_eq!(w.remove(id).await["recipes_removed"], json!([]));
    }
    assert_eq!(w.remove(last).await["recipes_removed"].as_array().unwrap().len(), 2);
    assert_eq!(count(&fx.svc.pool, "item", "").await, 0);
}

#[tokio::test]
async fn a_line_two_recipes_share_keeps_both_until_each_has_no_line_left() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    w.add_recipes(json!({"recipes": [{"recipe": "garlic-pasta", "servings": 2}, {"recipe": "garlic-toast", "servings": 2}]})).await;
    let d = w.detail().await;
    let (pasta, toast) = (entry_of(&d, "Garlic pasta"), entry_of(&d, "Garlic toast"));
    let garlic = item_of(&d, "garlic");
    assert_eq!(garlic["sources"].as_array().unwrap().len(), 2, "one line for both: {garlic}");
    let garlic = s(&garlic["id"]);
    // the shared line cleared: each recipe has another line
    w.tick(&garlic, true).await;
    assert_eq!(w.clear().await["recipes_removed"], json!([]));
    assert_eq!(recipe_titles(&w.detail().await), vec!["Garlic pasta", "Garlic toast"]);

    // again, with the shared line removed by hand this time
    w.ok("DELETE", &format!("/api/shopping/lists/default/recipes/{pasta}"), Value::Null).await;
    w.ok("DELETE", &format!("/api/shopping/lists/default/recipes/{toast}"), Value::Null).await;
    let v = w.add_recipes(json!({"recipes": [{"recipe": "garlic-pasta", "servings": 2}, {"recipe": "garlic-toast", "servings": 2}]})).await;
    let d = &v["detail"];
    let (pasta, toast) = (entry_of(d, "Garlic pasta"), entry_of(d, "Garlic toast"));
    let garlic = s(&item_of(d, "garlic")["id"]);
    let bread = s(&item_of(d, "bread")["id"]);
    w.remove(&garlic).await;
    // everything but the toast's bread cleared: the pasta goes, the toast stays, and the removed
    // shared line stays for the toast
    w.tick_all_but(&["bread"]).await;
    let c = w.clear().await;
    assert_eq!(c["recipes_removed"], json!([pasta]), "{c}");
    assert_eq!(recipe_titles(&w.detail().await), vec!["Garlic toast"]);
    assert_eq!(count(pool, "item", &format!("id = '{garlic}' AND removed_at IS NOT NULL")).await, 1);
    assert_eq!(count(pool, "item_source", &format!("item_id = '{garlic}'")).await, 1, "the toast's source is left");
    // the toast's last line removed: it goes, and the shared removed line with it
    assert_eq!(w.remove(&bread).await["recipes_removed"], json!([toast]));
    assert_eq!(count(pool, "item", "").await, 0);
}

#[tokio::test]
async fn extra_demand_does_not_keep_a_recipe_and_hand_lines_stay() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let v = w.add_recipes(json!({"recipes": [{"recipe": "leek-soup", "servings": 4}]})).await;
    let entry = entry_of(&v["detail"], "Leek soup");
    w.add("paper towels").await;
    let butter = s(&item_of(&v["detail"], "butter")["id"]);
    w.tick(&butter, true).await;
    // up: the ticked butter needs more, which goes on an extra line
    w.ok("PATCH", &format!("/api/shopping/lists/default/recipes/{entry}"), json!({"servings": 8})).await;
    let d = w.detail().await;
    let extra = items_of(&d, "butter").into_iter().find(|i| !i["extra_of"].is_null()).unwrap().clone();
    // every line of the recipe ticked and cleared, the extra line and the hand line left open
    w.tick_all_but(&["butter", "paper towel"]).await;
    let c = w.clear().await;
    assert_eq!(c["recipes_removed"], json!([entry]), "the extra line holds no source of the recipe: {c}");
    let d = w.detail().await;
    assert_eq!(d["recipes"], json!([]));
    let e = items_of(&d, "butter");
    assert_eq!(e.len(), 1);
    assert_eq!((s(&e[0]["id"]), e[0]["extra_of"].clone(), s(&e[0]["display_text"])), (s(&extra["id"]), Value::Null, s(&extra["display_text"])), "{}", e[0]);
    assert!(!items_of(&d, "paper towel").is_empty());
}

// ----- the AI at add time ----------------------------------------------------------------------

#[derive(Clone)]
enum Answer {
    Json(Value),
    Text(&'static str),
    Slow,
    /// The JSON, after a wait of so many milliseconds.
    Late(u64, Value),
    Status(u16),
}

/// A model on 127.0.0.1 that answers every call as told and counts the calls.
async fn model(answer: Answer) -> (String, Arc<Mutex<Vec<String>>>) {
    let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
    let p = prompts.clone();
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let (p, answer) = (p.clone(), answer.clone());
            async move {
                let user = body["messages"].as_array().and_then(|m| m.last()).and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
                p.lock().unwrap().push(user);
                let content = match answer {
                    Answer::Json(v) => v.to_string(),
                    Answer::Text(t) => t.to_string(),
                    Answer::Slow => {
                        tokio::time::sleep(Duration::from_secs(20)).await;
                        "{}".to_string()
                    }
                    Answer::Late(ms, v) => {
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                        v.to_string()
                    }
                    Answer::Status(code) => {
                        return (axum::http::StatusCode::from_u16(code).unwrap(), [("content-type", "application/json")], "{\"error\": \"busy\"}".to_string());
                    }
                };
                let reply = json!({"choices": [{"message": {"role": "assistant", "content": content}}]});
                (axum::http::StatusCode::OK, [("content-type", "application/json")], reply.to_string())
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/v1"), prompts)
}

fn with_model(url: String, shopping_ai: bool) -> impl FnOnce(&mut Config) {
    move |c: &mut Config| {
        c.shopping.enabled = true;
        c.llm_base_url = url;
        c.llm_base_url_fallback = String::new();
        c.llm_model = "text-test".into();
        c.ai.shopping = shopping_ai;
    }
}

const BODY_AI: &str = r#"{"recipes": [{"recipe": "leek-soup"}, {"recipe": "onion-stew"}, {"recipe": "bread"}]}"#;

#[tokio::test]
async fn the_model_suggests_aisles_and_conversions_and_the_commit_stores_them() {
    let answer = json!({
        "aisles": [{"food": "yuzu kosho", "aisle": "International"}, {"food": "leeks", "aisle": "Bakery"}],
        "conversions": [{"food": "onions", "from_unit": "piece", "factor": 1, "to_unit": "cup"}]
    });
    let (url, prompts) = model(Answer::Json(answer)).await;
    let (fx, _g) = fixture!(with_model(url, true));
    let w = web(&fx.svc);
    let body: Value = serde_json::from_str(BODY_AI).unwrap();
    w.detail().await; // the household's defaults are made on first use
    let before = snapshot(&fx.svc.pool).await;
    let p = w.preview(body.clone()).await;
    assert_eq!(prompts.lock().unwrap().len(), 1, "one call at most");
    let prompt = prompts.lock().unwrap()[0].clone();
    assert!(prompt.contains("yuzu kosho") && prompt.contains("onions: piece, cup") && !prompt.contains("- leeks"), "only what the rules do not know: {prompt}");
    let y = pline(&p, "yuzu kosho");
    assert_eq!((s(&y["aisle"]), s(&y["aisle_source"])), ("International".into(), "ai".into()), "{y}");
    assert_eq!(s(&pline(&p, "leek")["aisle_source"]), "rule", "a rule wins over the model");
    let q = &p["questions"][0];
    assert_eq!(q["suggestion"], json!({"text": "≈ 3 cups onions", "source": "ai"}), "{q}");
    assert_eq!(p["learned"]["aisles"], json!([{"food_key": "yuzu kosho", "aisle": "International"}]));
    assert_eq!(p["learned"]["conversions"], json!([{"food_key": "onion", "from_unit": "", "to_unit": "cup", "factor": 1.0}]));
    assert_eq!(snapshot(&fx.svc.pool).await, before, "the preview stores nothing the model said");

    // a commit that changes what the model said is refused; the right one stores it
    let mut forged = p.clone();
    forged["learned"]["aisles"][0]["aisle"] = json!("Produce");
    let (st, v) = w.commit(&body, &forged, json!({})).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    let (st, v) = w.commit(&body, &p, json!({"answers": {"q1": {"use": "suggestion"}}})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(prompts.lock().unwrap().len(), 1, "the commit never calls the model");
    let d = &v["detail"];
    assert_eq!(s(&item_of(d, "yuzu kosho")["aisle"]), "International");
    assert_eq!(s(&item_of(d, "onion")["display_text"]), "≈ 3 cups onions (chopped)");
    assert_eq!(count(&fx.svc.pool, "food_aisle", "food_key = 'yuzu kosho' AND source = 'ai'").await, 1);
    assert_eq!(count(&fx.svc.pool, "food_conversion", "food_key = 'onion' AND source = 'user'").await, 1, "a taken suggestion is confirmed");
    // the list's own reads never call the model
    w.detail().await;
    assert_eq!(prompts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn without_a_usable_model_the_preview_goes_on_with_the_rules() {
    for (answer, on, what) in [
        (Answer::Json(json!({"aisles": [{"food": "yuzu kosho", "aisle": "International"}]})), false, "switched off"),
        (Answer::Text("I think yuzu kosho is in the spice aisle."), true, "garbage"),
        (Answer::Json(json!({"aisles": [{"food": "yuzu kosho", "aisle": "Moon"}], "conversions": [{"food": "onions", "from_unit": "piece", "factor": -2, "to_unit": "cup"}]})), true, "invalid entries"),
        (Answer::Status(429), true, "busy"),
        (Answer::Slow, true, "slow"),
    ] {
        let (url, prompts) = model(answer).await;
        let (fx, _g) = fixture!(with_model(url, on));
        let w = web(&fx.svc);
        let body: Value = serde_json::from_str(BODY_AI).unwrap();
        let started = Instant::now();
        let p = w.preview(body.clone()).await;
        assert!(started.elapsed() < Duration::from_secs(10), "{what}: the add does not wait long");
        let y = pline(&p, "yuzu kosho");
        assert_eq!((s(&y["aisle"]), s(&y["aisle_source"])), ("Other".into(), "none".into()), "{what}: {y}");
        assert_eq!(p["questions"][0]["suggestion"], Value::Null, "{what}");
        assert_eq!(p["learned"], json!({"aisles": [], "conversions": []}), "{what}");
        assert_eq!(prompts.lock().unwrap().len(), usize::from(on), "{what}");
        let (st, v) = w.commit(&body, &p, json!({})).await;
        assert_eq!(st, StatusCode::OK, "{what}: {v}");
        assert_eq!(count(&fx.svc.pool, "food_conversion", "").await, 0, "{what}");
    }
}

/// The waits of the suggestion memory, short for a test.
fn times(wait_ms: u64, limit_ms: u64, backoff_ms: u64) -> SuggestTimes {
    SuggestTimes { wait: Duration::from_millis(wait_ms), limit: Duration::from_millis(limit_ms), backoff: Duration::from_millis(backoff_ms) }
}

#[tokio::test]
async fn the_model_is_asked_once_about_a_food_and_its_answer_is_remembered() {
    let answer = json!({
        "aisles": [{"food": "yuzu kosho", "aisle": "International"}],
        "conversions": [{"food": "onions", "from_unit": "piece", "factor": 1, "to_unit": "cup"}]
    });
    let (url, prompts) = model(Answer::Json(answer)).await;
    let (fx, _g) = fixture!(with_model(url, true));
    let w = web(&fx.svc);
    let body: Value = serde_json::from_str(BODY_AI).unwrap();
    let first = w.preview(body.clone()).await;
    assert_eq!(first["suggesting"], json!(false), "the answer came in time");
    let second = w.preview(body.clone()).await;
    assert_eq!(prompts.lock().unwrap().len(), 1, "the second preview asks nothing");
    assert_eq!(second["learned"], first["learned"], "what is remembered is sent back as if the model had said it");
    assert_eq!((s(&pline(&second, "yuzu kosho")["aisle"]), s(&pline(&second, "yuzu kosho")["aisle_source"])), ("International".into(), "ai".into()));
    assert_eq!(second["questions"][0]["suggestion"]["source"], json!("ai"));
    assert_eq!(second["suggesting"], json!(false));
    // another servings asks the same questions: still nothing asked
    let more = json!({"recipes": [{"recipe": "leek-soup", "servings": 8}, {"recipe": "onion-stew"}, {"recipe": "bread"}]});
    let third = w.preview(more.clone()).await;
    assert_eq!(prompts.lock().unwrap().len(), 1);
    let (st, v) = w.commit(&more, &third, json!({})).await;
    assert_eq!(st, StatusCode::OK, "a preview made from memory commits: {v}");
    assert_eq!(count(&fx.svc.pool, "food_aisle", "food_key = 'yuzu kosho' AND source = 'ai'").await, 1);
}

#[tokio::test]
async fn what_the_model_did_not_know_is_remembered_too() {
    let (url, prompts) = model(Answer::Json(json!({"aisles": [], "conversions": []}))).await;
    let (fx, _g) = fixture!(with_model(url, true));
    let w = web(&fx.svc);
    let body: Value = serde_json::from_str(BODY_AI).unwrap();
    for _ in 0..2 {
        let p = w.preview(body.clone()).await;
        assert_eq!(s(&pline(&p, "yuzu kosho")["aisle_source"]), "none");
        assert_eq!(p["learned"], json!({"aisles": [], "conversions": []}));
        assert_eq!(p["suggesting"], json!(false));
    }
    assert_eq!(prompts.lock().unwrap().len(), 1, "a food the model did not know is not asked again soon");
    // forgetting asks again
    fx.svc.shopping_suggestions.clear();
    w.preview(body).await;
    assert_eq!(prompts.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_slow_model_answers_a_later_preview() {
    let answer = json!({"aisles": [{"food": "yuzu kosho", "aisle": "International"}]});
    let (url, prompts) = model(Answer::Late(800, answer)).await;
    let (fx, _g) = fixture!(with_model(url, true));
    fx.svc.shopping_suggestions.set_times(times(100, 5_000, 60_000));
    let w = web(&fx.svc);
    let body: Value = serde_json::from_str(BODY_AI).unwrap();
    let started = Instant::now();
    let early = w.preview(body.clone()).await;
    assert!(started.elapsed() < Duration::from_millis(700), "the preview waits only briefly: {:?}", started.elapsed());
    assert_eq!(early["suggesting"], json!(true), "{early}");
    assert_eq!(s(&pline(&early, "yuzu kosho")["aisle_source"]), "none");
    // while the call runs, a preview does not start another one
    let meanwhile = w.preview(body.clone()).await;
    assert_eq!(meanwhile["suggesting"], json!(true));
    assert_eq!(prompts.lock().unwrap().len(), 1);
    let until = Instant::now() + Duration::from_secs(5);
    while fx.svc.shopping_suggestions.in_flight() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let late = w.preview(body.clone()).await;
    assert_eq!((s(&pline(&late, "yuzu kosho")["aisle"]), s(&pline(&late, "yuzu kosho")["aisle_source"])), ("International".into(), "ai".into()), "{late}");
    assert_eq!(late["suggesting"], json!(false));
    assert_eq!(prompts.lock().unwrap().len(), 1, "the late answer came from the first call");
    // the early preview's token stays good: the commit never asks the model or its memory
    let (st, v) = w.commit(&body, &early, json!({})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(s(&item_of(&v["detail"], "yuzu kosho")["aisle"]), "Other", "the early preview's learned had no aisle");
}

#[tokio::test]
async fn after_a_failed_call_the_model_rests() {
    let (url, prompts) = model(Answer::Status(500)).await;
    let (fx, _g) = fixture!(with_model(url, true));
    fx.svc.shopping_suggestions.set_times(times(2_000, 5_000, 400));
    let w = web(&fx.svc);
    let body: Value = serde_json::from_str(BODY_AI).unwrap();
    let p = w.preview(body.clone()).await;
    assert_eq!((p["suggesting"].clone(), p["learned"].clone()), (json!(false), json!({"aisles": [], "conversions": []})));
    let p = w.preview(body.clone()).await;
    assert_eq!(p["suggesting"], json!(false), "resting is not suggesting");
    assert_eq!(prompts.lock().unwrap().len(), 1, "no call while resting");
    tokio::time::sleep(Duration::from_millis(500)).await;
    w.preview(body.clone()).await;
    assert_eq!(prompts.lock().unwrap().len(), 2, "asked again after the rest");
    // a call cut off by the limit makes it rest too
    let (url, prompts) = model(Answer::Late(2_000, json!({}))).await;
    drop((fx, _g));
    let (fx, _g) = fixture!(with_model(url, true));
    fx.svc.shopping_suggestions.set_times(times(50, 200, 60_000));
    let w = web(&fx.svc);
    assert_eq!(w.preview(body.clone()).await["suggesting"], json!(true));
    let until = Instant::now() + Duration::from_secs(5);
    while fx.svc.shopping_suggestions.in_flight() && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!fx.svc.shopping_suggestions.in_flight(), "the call ends at its limit");
    assert_eq!(w.preview(body).await["suggesting"], json!(false));
    assert_eq!(prompts.lock().unwrap().len(), 1);
}
