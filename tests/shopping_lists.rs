//! Shopping lists, the service core (docs/SHOPPING_API.md without "Recipes on a list"),
//! through the HTTP router with its gate, on both backends: the switch and the access groups,
//! the defaults (once, also under concurrent first calls), lists, free text and its merges,
//! ticks and extra lines, answers, aisles, staples, conflicts, idempotent replay and the
//! outbox row of every write.
//!
//! Needs TEST_DATABASE_URL (skips without it). The tests share the database, so each holds
//! `DB_LOCK` and starts by emptying the shopping tables.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use common::session::{self, Login};
use common::{Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::access::{AccessConfig, Group, Level, Preset};
use simmer::config::Config;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::AppService;
use tower::ServiceExt;

const SOUP: &str = "---\ntitle: Leek soup\n---\n\nMelt @butter{30%g}. Add @garlic{2%cloves} and @leeks{3}.\n";
const PASTA: &str = "---\ntitle: Garlic pasta\n---\n\nCook @pasta{200%g} with @garlic{4%cloves} and @parmesan{30%g}.\n";
const TOAST: &str = "---\ntitle: Garlic toast\n---\n\nRub @bread{2%slices} with @garlic{1%clove}.\n";

macro_rules! fixture {
    ($tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("leek-soup.cook", SOUP), ("garlic-pasta.cook", PASTA), ("garlic-toast.cook", TOAST)], $tweak).await {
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

/// The app with the gate, and a session of `tester` (an ordinary user).
struct Web {
    app: Router,
    login: Login,
}

fn web(svc: &AppService) -> Web {
    let (svc, login) = session::offline(svc, session::USER, false);
    Web { app: simmer::routes::app(svc), login }
}

impl Web {
    async fn send(&self, logged_in: bool, method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        if logged_in {
            for (k, v) in self.login.headers() {
                b = b.header(k, v);
            }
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
        self.send(true, method, uri, &[], body).await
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
}

/// The open and ticked lines of a list by food key: `(food_key, display_text)`.
fn lines(detail: &Value) -> Vec<(String, String)> {
    detail["items"].as_array().unwrap().iter().map(|i| (i["food_key"].as_str().unwrap().to_string(), i["display_text"].as_str().unwrap().to_string())).collect()
}

fn item_of<'a>(detail: &'a Value, food_key: &str) -> &'a Value {
    detail["items"].as_array().unwrap().iter().find(|i| i["food_key"] == food_key).unwrap_or_else(|| panic!("no line of {food_key}: {detail}"))
}

// ----- the switch and the access groups --------------------------------------------------------

#[tokio::test]
async fn switched_off_every_endpoint_answers_feature_off() {
    let (fx, _g) = fixture!(|_c: &mut Config| {});
    let w = web(&fx.svc);
    for (m, uri, body) in [
        ("GET", "/api/shopping/lists", Value::Null),
        ("POST", "/api/shopping/lists/default/items", json!({"text": "2 lemons"})),
        ("GET", "/api/shopping/staples", Value::Null),
        ("PUT", "/api/shopping/settings", json!({"skip_staples": false})),
        ("GET", "/api/shopping/lists/default/changes?since=0", Value::Null),
    ] {
        let (s, v) = w.call(m, uri, body).await;
        assert_eq!((s, v["error"]["code"].as_str(), v["error"]["feature"].as_str()), (StatusCode::FORBIDDEN, Some("feature_off"), Some("shopping")), "{m} {uri}: {v}");
    }
    assert_eq!(count(&fx.svc.pool, "list", "").await, 0, "nothing is made while the lists are off");
}

#[tokio::test]
async fn a_visitor_is_refused_a_user_may_and_a_kiosk_has_no_lists() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let (s, v) = w.send(false, "GET", "/api/shopping/lists", &[], Value::Null).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{v}");
    let (s, _) = w.send(false, "POST", "/api/shopping/lists/default/items", &[], json!({"text": "milk"})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    w.ok("GET", "/api/shopping/lists", Value::Null).await;
    w.add("milk").await;

    let mut cfg = fx.cfg.clone();
    cfg.shopping.enabled = true;
    cfg.access = AccessConfig::preset(Preset::Kiosk);
    let kiosk = web(&fx.service_with(cfg.clone()));
    let (s, v) = kiosk.call("GET", "/api/shopping/lists", Value::Null).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("switched_off")), "{v}");

    // a kitchen tablet: anyone may, and a visitor's changes are attributed to "visitor"
    cfg.access = AccessConfig::preset(Preset::Kiosk).with(Group::ShoppingRead, Level::Anyone).with(Group::ShoppingWrite, Level::Anyone);
    let tablet = web(&fx.service_with(cfg));
    let (s, v) = tablet.send(false, "POST", "/api/shopping/lists/default/items", &[], json!({"text": "2 lemons"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["added"][0]["added_by"], "visitor");
    let ch: Value = serde_json::from_str(&testing::strings(&fx.svc.pool, &format!("SELECT change FROM {} ORDER BY id DESC", t(&fx.svc.pool, "outbox")), &[]).await[0]).unwrap();
    assert_eq!(ch["by"], "visitor");
}

// ----- the defaults ----------------------------------------------------------------------------

#[tokio::test]
async fn the_defaults_are_made_once_also_when_first_calls_race() {
    let (fx, _g) = fixture!(|c: &mut Config| c.shopping.enabled = true);
    let svc = fx.svc.clone();
    let calls: Vec<_> = (0..8)
        .map(|i| {
            let s = svc.clone();
            tokio::spawn(async move {
                if i % 2 == 0 {
                    s.shopping_lists(false).await.map(|_| ())
                } else {
                    s.shopping_aisles().await.map(|_| ())
                }
            })
        })
        .collect();
    for c in calls {
        c.await.unwrap().unwrap();
    }
    let pool = &fx.svc.pool;
    assert_eq!(count(pool, "store", "").await, 1);
    assert_eq!(count(pool, "aisle", "").await, simmer::shopping::DEFAULT_AISLES.len() as i64);
    assert_eq!(count(pool, "list", "").await, 1);
    assert_eq!(count(pool, "staple", "").await, simmer::shopping::default_staples().len() as i64);
    assert_eq!(testing::strings(pool, &format!("SELECT value FROM {} WHERE key = 'skip_staples'", t(pool, "setting")), &[]).await, vec!["true"]);

    let w = web(&fx.svc);
    let lists = w.ok("GET", "/api/shopping/lists", Value::Null).await;
    assert_eq!(lists["lists"][0]["name"], "Groceries");
    assert_eq!(lists["lists"][0]["is_default"], true);
    assert_eq!(lists["default_id"], lists["lists"][0]["id"]);
    let aisles = w.ok("GET", "/api/shopping/aisles", Value::Null).await;
    assert_eq!(aisles["stores"][0]["name"], "My store");
    let names: Vec<&str> = aisles["aisles"].as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap()).collect();
    assert_eq!(names, simmer::shopping::DEFAULT_AISLES.to_vec());
    assert_eq!(aisles["aisles"][0]["position"], 1);

    // a deleted default staple stays deleted
    w.ok("DELETE", "/api/shopping/staples/salt", Value::Null).await;
    let st = w.ok("GET", "/api/shopping/staples", Value::Null).await;
    assert!(!st["staples"].as_array().unwrap().iter().any(|s| s["food_key"] == "salt"), "{st}");
    let (s, v) = w.call("DELETE", "/api/shopping/staples/salt", Value::Null).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
}

// ----- lists -----------------------------------------------------------------------------------

#[tokio::test]
async fn lists_are_created_renamed_made_default_archived_and_deleted() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let groceries = w.ok("GET", "/api/shopping/lists", Value::Null).await["default_id"].as_str().unwrap().to_string();
    let (s, costco) = w.call("POST", "/api/shopping/lists", json!({"name": "  Costco   run "})).await;
    assert_eq!(s, StatusCode::CREATED, "{costco}");
    assert_eq!((costco["name"].as_str(), costco["is_default"].as_bool(), costco["revision"].as_i64()), (Some("Costco run"), Some(false), Some(1)));
    assert!(costco["change"].as_i64().unwrap() > 0 && costco["destination"].is_null() && costco["counts"] == json!({"open": 0, "checked": 0}));
    let id = costco["id"].as_str().unwrap().to_string();
    let (s, v) = w.call("POST", "/api/shopping/lists", json!({"name": "  "})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request")));

    // rename with the right revision, then a stale one
    let renamed = w.ok("PATCH", &format!("/api/shopping/lists/{id}"), json!({"name": "Costco", "expected_revision": 1})).await;
    assert_eq!((renamed["name"].as_str(), renamed["revision"].as_i64()), (Some("Costco"), Some(2)));
    let (s, v) = w.call("PATCH", &format!("/api/shopping/lists/{id}"), json!({"name": "Old", "expected_revision": 1})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!((v["error"]["code"].as_str(), v["error"]["id"].as_str(), v["error"]["revision"].as_i64()), (Some("conflict"), Some(id.as_str()), Some(2)));

    // the default can be neither archived nor deleted
    let (s, _) = w.call("PATCH", "/api/shopping/lists/default", json!({"archived": true})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = w.call("DELETE", "/api/shopping/lists/default", Value::Null).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = w.call("PATCH", "/api/shopping/lists/default", json!({"is_default": false})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // making Costco the default un-defaults Groceries: exactly one default
    w.ok("PATCH", &format!("/api/shopping/lists/{id}"), json!({"is_default": true})).await;
    let all = w.ok("GET", "/api/shopping/lists", Value::Null).await;
    assert_eq!(all["default_id"].as_str(), Some(id.as_str()));
    assert_eq!(count(pool, "list", "is_default").await, 1);
    // archive Groceries: gone from the list unless asked for
    w.ok("PATCH", &format!("/api/shopping/lists/{groceries}"), json!({"archived": true})).await;
    assert_eq!(w.ok("GET", "/api/shopping/lists", Value::Null).await["lists"].as_array().unwrap().len(), 1);
    let with = w.ok("GET", "/api/shopping/lists?archived=true", Value::Null).await;
    assert_eq!(with["lists"].as_array().unwrap().len(), 2);
    assert!(with["lists"].as_array().unwrap().iter().any(|l| l["archived"] == true));
    // an archived list cannot become the default
    let (s, _) = w.call("PATCH", &format!("/api/shopping/lists/{groceries}"), json!({"is_default": true})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // delete it
    let d = w.ok("DELETE", &format!("/api/shopping/lists/{groceries}"), Value::Null).await;
    assert_eq!(d["deleted"].as_str(), Some(groceries.as_str()));
    let (s, v) = w.call("GET", &format!("/api/shopping/lists/{groceries}"), Value::Null).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")));
    let (s, _) = w.call("GET", "/api/shopping/lists/not-an-id", Value::Null).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    assert_eq!(outbox_kinds(pool).await, vec!["list_created", "list_changed", "list_changed", "list_changed", "list_deleted"]);
}

// ----- free text -------------------------------------------------------------------------------

#[tokio::test]
async fn free_text_merges_by_food_and_keeps_other_text_as_typed() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let before = w.detail().await["list"]["revision"].as_i64().unwrap();
    let r = w.add("- 2 lemons\n* paper towels\n\n1 lemon\n2x AA batteries").await;
    assert_eq!(r["added"].as_array().unwrap().len(), 3, "{r}");
    assert!(r["change"].as_i64().unwrap() > 0);
    let d = w.detail().await;
    assert_eq!(d["list"]["revision"].as_i64().unwrap(), before + 1);
    let lemon = item_of(&d, "lemon");
    assert_eq!(lemon["display_text"], "3 lemons");
    assert_eq!(lemon["total"], json!({"min": 3.0, "max": 3.0, "unit": "", "estimate": false}));
    assert_eq!(lemon["aisle"], "Produce");
    assert_eq!(lemon["added_by"], "tester");
    assert_eq!(lemon["sources"].as_array().unwrap().len(), 2);
    assert_eq!(lemon["sources"][0]["kind"], "hand");
    assert_eq!(lemon["revision"], 2, "the second lemon raised the line's revision");
    let texts: Vec<String> = lines(&d).into_iter().map(|(_, t)| t).collect();
    assert!(texts.contains(&"paper towels".to_string()) && texts.contains(&"2x AA batteries".to_string()), "{texts:?}");
    assert_eq!(item_of(&d, "paper towel")["aisle"], "Household");
    // the rule's guess is learned
    assert_eq!(testing::strings(pool, &format!("SELECT aisle_name || ' ' || source FROM {} WHERE food_key = 'lemon'", t(pool, "food_aisle")), &[]).await, vec!["Produce rule"]);
    // the computed columns are stored for other readers
    assert_eq!(testing::strings(pool, &format!("SELECT display_text FROM {} WHERE food_key = 'lemon'", t(pool, "item")), &[]).await, vec!["3 lemons"]);

    // identical text without an amount adds nothing and answers the line that is there
    let again = w.add("paper towels").await;
    assert_eq!(again["added"][0]["id"], item_of(&d, "paper towel")["id"]);
    assert_eq!(count(pool, "item", "").await, 3);
    // the counts
    assert_eq!(w.detail().await["list"]["counts"], json!({"open": 3, "checked": 0}));
    // the text for copy
    let text = w.ok("GET", "/api/shopping/lists/default/text", Value::Null).await["text"].as_str().unwrap().to_string();
    assert!(text.starts_with("Groceries\n\nProduce\n- [ ] 3 lemons\n"), "{text}");
    assert!(text.contains("Household\n- [ ] paper towels\n- [ ] 2x AA batteries\n"), "{text}");
    let (s, _) = w.call("POST", "/api/shopping/lists/default/items", json!({"text": "  \n "})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(outbox_kinds(pool).await, vec!["items_added", "items_added"]);
}

#[tokio::test]
async fn a_removed_line_stays_removed_until_a_person_adds_the_food_again() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let id = w.add("2 lemons").await["added"][0]["id"].as_str().unwrap().to_string();
    let r = w.ok("DELETE", &format!("/api/shopping/items/{id}"), Value::Null).await;
    assert_eq!(r["removed"].as_str(), Some(id.as_str()));
    assert!(w.detail().await["items"].as_array().unwrap().is_empty());
    assert_eq!(count(&fx.svc.pool, "item", "removed_at IS NOT NULL AND removed_by = 'tester'").await, 1);
    // removing again answers the same
    let again = w.ok("DELETE", &format!("/api/shopping/items/{id}"), Value::Null).await;
    assert_eq!(again["change"], r["change"]);
    // adding the food again brings the line back, without its old hand amount
    let back = w.add("1 lemon").await;
    assert_eq!(back["added"][0]["id"].as_str(), Some(id.as_str()));
    assert_eq!(back["added"][0]["display_text"], "1 lemon");
    let (s, _) = w.call("DELETE", "/api/shopping/items/00000000-0000-4000-8000-000000000000", Value::Null).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ----- ticks -----------------------------------------------------------------------------------

#[tokio::test]
async fn ticks_extra_lines_and_clearing_the_cart() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let lemon = w.add("3 lemons").await["added"][0].clone();
    let id = lemon["id"].as_str().unwrap().to_string();
    let rev = w.detail().await["list"]["revision"].as_i64().unwrap();
    let r = w.ok("POST", "/api/shopping/lists/default/check", json!({"items": [{"id": id, "checked": true}]})).await;
    let a = &r["applied"][0];
    assert_eq!((a["checked"].as_bool(), a["checked_by"].as_str(), a["bought_text"].as_str()), (Some(true), Some("tester"), Some("3")), "{r}");
    assert!(a["checked_at"].is_string());
    let d = w.detail().await;
    assert_eq!(d["list"]["revision"].as_i64(), Some(rev), "a tick does not raise the list's revision");
    assert_eq!(d["list"]["counts"], json!({"open": 0, "checked": 1}));
    // ticking again is the same state, no new change
    let again = w.ok("POST", "/api/shopping/lists/default/check", json!({"items": [{"id": id, "checked": true}]})).await;
    assert_eq!(again["change"], r["change"]);

    // more lemons while the line is ticked: an extra line
    let extra = w.add("2 lemons").await["added"][0].clone();
    assert_ne!(extra["id"], lemon["id"]);
    assert_eq!(extra["extra_of"].as_str(), Some(id.as_str()));
    assert_eq!(extra["display_text"], "2 lemons");
    // unticking joins them
    let r = w.ok("POST", "/api/shopping/lists/default/check", json!({"items": [{"id": id, "checked": false}]})).await;
    assert_eq!(r["applied"][0]["display_text"], "5 lemons");
    assert_eq!(r["applied"][0]["checked"], false);
    assert_eq!(count(pool, "item", "").await, 1);
    assert_eq!(count(pool, "item_source", "").await, 2);

    // by name: one match applies, two are ambiguous, none is not found
    w.add("paper towels\nPaper Towel").await;
    let r = w.ok("POST", "/api/shopping/lists/default/check", json!({"names": ["Lemons", "paper towels", "caviar"], "checked": true})).await;
    assert_eq!(r["applied"].as_array().unwrap().len(), 1, "{r}");
    assert_eq!(r["applied"][0]["food_key"], "lemon");
    assert_eq!(r["ambiguous"][0]["name"], "paper towels");
    assert_eq!(r["ambiguous"][0]["candidates"].as_array().unwrap().len(), 2);
    assert_eq!(r["not_found"], json!(["caviar"]));
    let (s, _) = w.call("POST", "/api/shopping/lists/default/check", json!({"names": ["x"]})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "names need checked");

    // clearing the cart deletes the ticked lines with their sources
    let r = w.ok("POST", "/api/shopping/lists/default/clear-checked", Value::Null).await;
    assert_eq!(r["removed"], 1);
    assert_eq!(count(pool, "item", "food_key = 'lemon'").await, 0);
    assert_eq!(count(pool, "item_source", "").await, 2, "the two paper towel lines' sources stay");
    let kinds = outbox_kinds(pool).await;
    assert_eq!(kinds, vec!["items_added", "checked", "items_added", "checked", "items_added", "checked", "cleared"]);
}

#[tokio::test]
async fn ticks_from_several_phones_at_once_are_all_kept() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let added = w.add("1 lemon\n2 onions\n3 carrots\n1 leek\n2 apples\n1 kg flour").await;
    let ids: Vec<String> = added["added"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_string()).collect();
    assert_eq!(ids.len(), 6);
    let svc = fx.svc.as_caller(simmer::models::Caller::user("phone"));
    let mut calls = vec![];
    for id in ids.clone() {
        let s = svc.clone();
        calls.push(tokio::spawn(async move {
            let req = simmer::service::shopping::CheckRequest { items: Some(vec![simmer::service::shopping::CheckItem { id, checked: true }]), ..Default::default() };
            s.shopping_check("default", &req, None).await
        }));
    }
    for c in calls {
        c.await.unwrap().unwrap();
    }
    let d = w.detail().await;
    assert_eq!(d["list"]["counts"], json!({"open": 0, "checked": 6}));
    assert!(d["items"].as_array().unwrap().iter().all(|i| i["checked_by"] == "phone"));
}

// ----- changing a line, answering it -----------------------------------------------------------

#[tokio::test]
async fn a_line_takes_a_note_an_aisle_and_an_amount_by_hand() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let item = w.add("2 lemons").await["added"][0].clone();
    let id = item["id"].as_str().unwrap();
    let aisles = w.ok("GET", "/api/shopping/aisles", Value::Null).await;
    let drinks = aisles["aisles"].as_array().unwrap().iter().find(|a| a["name"] == "Drinks").unwrap()["id"].as_str().unwrap().to_string();

    let r = w.ok("PATCH", &format!("/api/shopping/items/{id}"), json!({"note": "unwaxed", "aisle_id": drinks, "expected_revision": 1})).await;
    let it = &r["item"];
    assert_eq!((it["note"].as_str(), it["aisle"].as_str(), it["revision"].as_i64()), (Some("unwaxed"), Some("Drinks"), Some(2)));
    assert_eq!(testing::strings(pool, &format!("SELECT aisle_name || ' ' || source FROM {} WHERE food_key = 'lemon'", t(pool, "food_aisle")), &[]).await, vec!["Drinks user"]);
    // a stale revision
    let (s, v) = w.call("PATCH", &format!("/api/shopping/items/{id}"), json!({"note": "x", "expected_revision": 1})).await;
    assert_eq!((s, v["error"]["id"].as_str(), v["error"]["revision"].as_i64()), (StatusCode::CONFLICT, Some(id), Some(2)));
    // an amount by hand: the override, with what the sources add up to beside it
    let r = w.ok("PATCH", &format!("/api/shopping/items/{id}"), json!({"amount": "6"})).await;
    let it = &r["item"];
    assert_eq!((it["display_text"].as_str(), it["override_text"].as_str(), it["calculated_text"].as_str()), (Some("6 lemons"), Some("6 lemons"), Some("2 lemons")));
    // more lemons: the sources grow, the override stays
    let more = w.add("1 lemon").await["added"][0].clone();
    assert_eq!((more["display_text"].as_str(), more["calculated_text"].as_str()), (Some("6 lemons"), Some("3 lemons")));
    // a name by hand keeps the amount
    let r = w.ok("PATCH", &format!("/api/shopping/items/{id}"), json!({"name": "Meyer lemons"})).await;
    assert_eq!(r["item"]["display_text"], "6 Meyer lemons");
    assert_eq!(r["item"]["food_key"], "lemon");
    // and back
    let r = w.ok("PATCH", &format!("/api/shopping/items/{id}"), json!({"reset_override": true})).await;
    assert_eq!((r["item"]["display_text"].as_str(), r["item"]["override_text"].as_str(), r["item"]["name"].as_str()), (Some("3 lemons"), None, Some("lemons")));
    let fields = testing::strings(pool, &format!("SELECT field FROM {} ORDER BY at, field", t(pool, "item_history")), &[]).await;
    for f in ["note", "aisle", "override_text", "name"] {
        assert!(fields.contains(&f.to_string()), "{fields:?}");
    }
    assert!(outbox_kinds(pool).await.iter().filter(|k| *k == "item_changed").count() == 4);
}

#[tokio::test]
async fn a_question_is_answered_apart_by_text_or_by_the_suggestion() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let it = w.add("2 onions\n1 cup chopped onion").await["added"][0].clone();
    let id = it["id"].as_str().unwrap().to_string();
    assert_eq!(it["apart"], "needs_conversion");
    assert_eq!(it["question"]["id"].as_str(), Some(id.as_str()));
    assert_eq!(it["question"]["amounts"], json!(["2", "1 cup"]));
    assert!(it["question"]["suggestion"].is_null());
    // apart: remembered, the line no longer asks
    let r = w.ok("POST", &format!("/api/shopping/items/{id}/answer"), json!({"use": "apart"})).await;
    assert!(r["item"]["question"].is_null() && r["item"]["apart"] == "needs_conversion", "{r}");
    assert!(item_of(&w.detail().await, "onion")["question"].is_null());
    // there is no suggestion to take
    let (s, _) = w.call("POST", &format!("/api/shopping/items/{id}/answer"), json!({"use": "suggestion"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = w.call("POST", &format!("/api/shopping/items/{id}/answer"), json!({"use": "maybe"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // garlic: an AI conversion gives a suggestion; taking it stores the conversion as the user's
    testing::execute(pool, &format!("INSERT INTO {} (food_key, from_unit, to_unit, factor, source) VALUES ('garlic', 'head', 'clove', 10, 'ai')", t(pool, "food_conversion")), &[]).await;
    let g = w.add("3 cloves garlic\n1 head garlic").await["added"][0].clone();
    let gid = g["id"].as_str().unwrap().to_string();
    assert!(g["question"]["suggestion"]["text"].is_string(), "{g}");
    let r = w.ok("POST", &format!("/api/shopping/items/{gid}/answer"), json!({"use": "suggestion", "expected_revision": g["revision"]})).await;
    assert!(r["item"]["question"].is_null() && r["item"]["total"].is_object(), "{r}");
    assert_eq!(testing::strings(pool, &format!("SELECT source FROM {} WHERE food_key = 'garlic'", t(pool, "food_conversion")), &[]).await, vec!["user"]);
    // a stale revision
    let (s, _) = w.call("POST", &format!("/api/shopping/items/{gid}/answer"), json!({"use": "text", "text": "1 head", "expected_revision": 1})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // a text answer is the override
    let r = w.ok("POST", &format!("/api/shopping/items/{id}/answer"), json!({"use": "text", "text": " 4  onions "})).await;
    assert_eq!(r["item"]["display_text"], "4 onions");
}

// ----- idempotency, changes ------------------------------------------------------------------

#[tokio::test]
async fn a_repeated_key_answers_the_first_result_and_another_request_is_refused() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let body = json!({"text": "2 lemons"});
    let (s1, first) = w.send(true, "POST", "/api/shopping/lists/default/items", &[("idempotency-key", "k-1")], body.clone()).await;
    let (s2, second) = w.send(true, "POST", "/api/shopping/lists/default/items", &[("idempotency-key", "k-1")], body).await;
    assert_eq!((s1, s2), (StatusCode::OK, StatusCode::OK));
    assert_eq!(second["replayed"], true);
    assert_eq!(second["change"], first["change"]);
    assert!(first.get("replayed").is_none());
    assert_eq!(count(pool, "item_source", "").await, 1, "the repeat changed nothing");
    assert_eq!(count(pool, "outbox", "").await, 1);
    let (s, v) = w.send(true, "POST", "/api/shopping/lists/default/items", &[("idempotency-key", "k-1")], json!({"text": "3 lemons"})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("idempotency_key_reused")));
    let (s, _) = w.send(true, "POST", "/api/shopping/lists/default/items", &[("idempotency-key", "bad key!")], json!({"text": "3 lemons"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // a list create replays with its 201
    let (s, a) = w.send(true, "POST", "/api/shopping/lists", &[("idempotency-key", "k-2")], json!({"name": "Party"})).await;
    let (s2, b) = w.send(true, "POST", "/api/shopping/lists", &[("idempotency-key", "k-2")], json!({"name": "Party"})).await;
    assert_eq!((s, s2), (StatusCode::CREATED, StatusCode::CREATED));
    assert_eq!(a["id"], b["id"]);
    assert_eq!(count(pool, "list", "").await, 2);
    // pruning keeps what is recent
    assert_eq!(fx.svc.shopping_prune().await.unwrap(), (0, 0));
}

#[tokio::test]
async fn the_changes_endpoint_says_whether_the_list_moved_on() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let c0 = w.ok("GET", "/api/shopping/lists/default/changes?since=0", Value::Null).await;
    assert_eq!(c0, json!({"change": 0, "changed": false}));
    let change = w.add("milk").await["change"].as_i64().unwrap();
    let c = w.ok("GET", "/api/shopping/lists/default/changes?since=0", Value::Null).await;
    assert_eq!(c, json!({"change": change, "changed": true}));
    let c = w.ok("GET", &format!("/api/shopping/lists/default/changes?since={change}"), Value::Null).await;
    assert_eq!(c["changed"], false);
    assert_eq!(w.detail().await["list"]["change"].as_i64(), Some(change));
}

// ----- staples, settings ------------------------------------------------------------------------

#[tokio::test]
async fn staples_running_low_suggestions_and_the_skip_setting() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let st = w.ok("GET", "/api/shopping/staples", Value::Null).await;
    assert_eq!(st["skip_staples"], true);
    assert!(st["staples"].as_array().unwrap().iter().any(|s| s["food_key"] == "salt" && s["synonyms"].as_array().unwrap().len() > 1));
    // garlic is in three recipes: suggested
    assert!(st["suggestions"].as_array().unwrap().iter().any(|s| s["food_key"] == "garlic" && s["recipes"] == 3), "{st}");
    assert_eq!(w.ok("POST", "/api/shopping/staples/dismiss", json!({"name": "Garlic"})).await, json!({"dismissed": "garlic"}));
    let st = w.ok("GET", "/api/shopping/staples", Value::Null).await;
    assert!(!st["suggestions"].as_array().unwrap().iter().any(|s| s["food_key"] == "garlic"), "{st}");
    assert!(!st["staples"].as_array().unwrap().iter().any(|s| s["food_key"] == "garlic"), "a dismissed suggestion is not a staple");

    // a new staple, running low: put on the default list with the next add, cleared by the tick
    let s = w.ok("PUT", "/api/shopping/staples/Milk", json!({"synonyms": ["whole milk", "Whole milk"], "running_low": true})).await;
    assert_eq!(s, json!({"food_key": "milk", "name": "Milk", "synonyms": ["whole milk"], "running_low": true}));
    let added = w.add("2 lemons").await;
    let milk = added["added"].as_array().unwrap().iter().find(|i| i["food_key"] == "milk").expect("milk was put on the list").clone();
    // it is not added twice
    w.add("1 lemon").await;
    assert_eq!(count(pool, "item", "food_key = 'milk'").await, 1);
    w.ok("POST", "/api/shopping/lists/default/check", json!({"items": [{"id": milk["id"], "checked": true}]})).await;
    let st = w.ok("GET", "/api/shopping/staples", Value::Null).await;
    assert_eq!(st["staples"].as_array().unwrap().iter().find(|s| s["food_key"] == "milk").unwrap()["running_low"], false);
    // changing the synonyms only keeps the mark as it is
    let s = w.ok("PUT", "/api/shopping/staples/milk", json!({"synonyms": []})).await;
    assert_eq!((s["running_low"].as_bool(), s["name"].as_str()), (Some(false), Some("Milk")));

    assert_eq!(w.ok("PUT", "/api/shopping/settings", json!({"skip_staples": false})).await, json!({"skip_staples": false}));
    assert_eq!(w.ok("GET", "/api/shopping/staples", Value::Null).await["skip_staples"], false);
    assert_eq!(count(pool, "outbox", "").await, 3, "staples and settings add no outbox row; the adds and the tick do");
}

// ----- aisles -----------------------------------------------------------------------------------

#[tokio::test]
async fn aisles_are_reordered_renamed_and_removed_and_a_food_moves() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    w.add("2 lemons\n1 l milk").await;
    let a = w.ok("GET", "/api/shopping/aisles", Value::Null).await;
    let store = a["stores"][0]["id"].as_str().unwrap().to_string();
    let aisle = |n: &str| a["aisles"].as_array().unwrap().iter().find(|x| x["name"] == n).unwrap()["id"].clone();
    // Dairy first, Produce removed (its lines go to Other), a new aisle, Other kept
    let body = json!({"store_id": store, "aisles": [
        {"id": aisle("Dairy & eggs"), "name": "Dairy"}, {"name": "Wine"}, {"id": aisle("Bakery"), "name": "Bakery"}, {"id": aisle("Other"), "name": "Other"}]});
    let r = w.ok("PUT", "/api/shopping/aisles", body).await;
    let names: Vec<&str> = r["aisles"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Dairy", "Wine", "Bakery", "Other"]);
    let d = w.detail().await;
    assert_eq!(item_of(&d, "lemon")["aisle"], "Other");
    assert_eq!(item_of(&d, "milk")["aisle"], "Dairy");
    // the learned aisle followed the rename
    assert_eq!(testing::strings(pool, &format!("SELECT aisle_name FROM {} WHERE food_key = 'milk'", t(pool, "food_aisle")), &[]).await, vec!["Dairy"]);
    assert_eq!(*outbox_kinds(pool).await.last().unwrap(), "aisles_changed");
    // Other can be neither removed nor renamed; a name twice is refused
    let bad = [
        json!({"store_id": store, "aisles": [{"id": aisle("Bakery"), "name": "Bakery"}]}),
        json!({"store_id": store, "aisles": [{"id": aisle("Other"), "name": "Misc"}]}),
        json!({"store_id": store, "aisles": [{"name": "Wine"}, {"name": "wine"}, {"id": aisle("Other"), "name": "Other"}]}),
        json!({"store_id": "nope", "aisles": []}),
    ];
    for b in bad {
        let (s, v) = w.call("PUT", "/api/shopping/aisles", b.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}: {v}");
    }
    // a food's aisle by name moves its open lines and is learned as the user's
    let r = w.ok("PUT", "/api/shopping/foods/Lemons/aisle", json!({"aisle": "wine"})).await;
    assert_eq!(r, json!({"food_key": "lemon", "aisle": "Wine", "source": "user"}));
    assert_eq!(item_of(&w.detail().await, "lemon")["aisle"], "Wine");
    let (s, _) = w.call("PUT", "/api/shopping/foods/lemons/aisle", json!({"aisle": "Nowhere"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_store_is_renamed_and_removed_while_no_list_uses_it() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let a = w.ok("GET", "/api/shopping/aisles", Value::Null).await;
    let first = a["stores"][0]["id"].as_str().unwrap().to_string();
    // a second store with an aisle, as a restored backup brings one
    let second = "6f3c0a9e-1c1d-4c55-9a40-2b0c4b5d7e11";
    testing::execute(pool, &format!("INSERT INTO {} (id, name, position) VALUES ('{second}', 'Market', 1)", t(pool, "store")), &[]).await;
    testing::execute(pool, &format!("INSERT INTO {} (id, store_id, name, position) VALUES ('7a1b2c3d-0000-4000-8000-000000000001', '{second}', 'Stalls', 1)", t(pool, "aisle")), &[]).await;
    // rename; a name another store has is refused, as is an empty one; an unknown store is 404
    let r = w.ok("PATCH", &format!("/api/shopping/stores/{second}"), json!({"name": "Farmers market"})).await;
    let names: Vec<&str> = r["stores"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["My store", "Farmers market"]);
    assert!(r["aisles"].as_array().unwrap().iter().any(|x| x["name"] == "Stalls"), "answers as GET /api/shopping/aisles: {r}");
    for b in [json!({"name": "my store"}), json!({"name": "  "})] {
        let (s, v) = w.call("PATCH", &format!("/api/shopping/stores/{second}"), b.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{b}: {v}");
    }
    let (s, _) = w.call("PATCH", "/api/shopping/stores/6f3c0a9e-0000-4000-8000-000000000000", json!({"name": "X"})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // the default list is sorted by the first store: it cannot go
    let (s, v) = w.call("DELETE", &format!("/api/shopping/stores/{first}"), Value::Null).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("Groceries"), "{v}");
    // a list that names the second store keeps it; archived lists count too
    let l = w.ok("POST", "/api/shopping/lists", json!({"name": "Saturday"})).await;
    let lid = l["id"].as_str().unwrap().to_string();
    w.ok("PATCH", &format!("/api/shopping/lists/{lid}"), json!({"store_id": second, "archived": true})).await;
    let (s, v) = w.call("DELETE", &format!("/api/shopping/stores/{second}"), Value::Null).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("Saturday"), "{v}");
    w.ok("PATCH", &format!("/api/shopping/lists/{lid}"), json!({"store_id": first})).await;
    // now it goes, with its aisles; nothing on any list changes, so no outbox row
    let before = count(pool, "outbox", "").await;
    let r = w.ok("DELETE", &format!("/api/shopping/stores/{second}"), Value::Null).await;
    assert_eq!(r["stores"].as_array().unwrap().len(), 1);
    assert!(!r["aisles"].as_array().unwrap().iter().any(|x| x["name"] == "Stalls"), "{r}");
    assert_eq!(count(pool, "aisle", &format!("store_id = '{second}'")).await, 0);
    assert_eq!(count(pool, "outbox", "").await, before);
    // the last store stays
    let (s, v) = w.call("DELETE", &format!("/api/shopping/stores/{first}"), Value::Null).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"]["message"].as_str().unwrap().contains("last store"), "{v}");
}

// ----- recipes on a list (read side) --------------------------------------------------------------

#[tokio::test]
async fn the_list_read_shows_its_recipes_and_their_skipped_staples() {
    let (fx, _g) = fixture!();
    let w = web(&fx.svc);
    let pool = &fx.svc.pool;
    let list_id = simmer::db::shopping::default_list_id(&mut simmer::db::acquire(pool).await.unwrap()).await.ok();
    let list_id = match list_id.flatten() {
        Some(id) => id,
        None => {
            w.detail().await;
            simmer::db::shopping::default_list_id(&mut simmer::db::acquire(pool).await.unwrap()).await.unwrap().unwrap()
        }
    };
    let recipes = w.ok("GET", "/api/recipes", Value::Null).await;
    let soup = recipes["recipes"].as_array().unwrap().iter().find(|r| r["title"] == "Leek soup").unwrap().clone();
    let soup_id = soup["id"].as_str().unwrap().to_string();
    let mut tx = simmer::db::begin(pool).await.unwrap();
    let lr = |id: &str, recipe: &str, rev: &str| simmer::db::shopping::ListRecipeRow {
        id: id.parse().unwrap(),
        list_id,
        recipe_id: recipe.into(),
        recipe_title: "Leek soup".into(),
        recipe_revision: rev.into(),
        servings: Some(4.0),
        base_servings: Some(2.0),
        scale_factor: 2.0,
        parent_id: None,
        plan_entry_id: None,
        plan_day: None,
        plan_factor: None,
        added_by: "tester".into(),
        added_at: chrono::Utc::now(),
    };
    let a = lr("11111111-1111-4111-8111-111111111111", &soup_id, "0000");
    let b = lr("22222222-2222-4222-8222-222222222222", "gone-recipe", "1111");
    simmer::db::shopping::insert_list_recipe(&mut tx, &a).await.unwrap();
    simmer::db::shopping::insert_list_recipe(&mut tx, &b).await.unwrap();
    // a line with a recipe source: 3 leeks × 2
    let item = simmer::db::shopping::ItemRow::new(list_id, "leek", "leeks", None, 1.0, "tester");
    simmer::db::shopping::insert_item(&mut tx, &item).await.unwrap();
    let src = simmer::db::shopping::SourceRow {
        id: uuid::Uuid::new_v4(),
        item_id: item.id,
        kind: "recipe".into(),
        list_recipe_id: Some(a.id),
        base_min: Some(3.0),
        base_max: Some(3.0),
        unit: None,
        fixed: false,
        optional: false,
        note: None,
        raw_text: None,
        name: "leeks".into(),
        position: 0,
    };
    simmer::db::shopping::insert_source(&mut tx, &src).await.unwrap();
    let skipped = [simmer::db::shopping::SkippedStaple { food_key: "salt".into(), name: "salt".into(), amount_text: "1 tsp".into() }];
    simmer::db::shopping::set_skipped_staples(&mut tx, a.id, &skipped).await.unwrap();
    simmer::db::commit(tx).await.unwrap();

    let d = w.detail().await;
    let leek = item_of(&d, "leek");
    assert_eq!(leek["display_text"], "6 leeks");
    assert_eq!(leek["sources"][0]["recipe_title"], "Leek soup");
    assert_eq!(leek["sources"][0]["amount_text"], "6");
    let rs = d["recipes"].as_array().unwrap();
    assert_eq!(rs.len(), 2);
    let ra = rs.iter().find(|r| r["id"] == a.id.to_string()).unwrap();
    assert_eq!((ra["recipe_exists"].as_bool(), ra["recipe_changed"].as_bool()), (Some(true), Some(true)), "{ra}");
    assert_eq!(ra["item_ids"], json!([item.id.to_string()]));
    let rb = rs.iter().find(|r| r["id"] == b.id.to_string()).unwrap();
    assert_eq!((rb["recipe_exists"].as_bool(), rb["recipe_changed"].as_bool()), (Some(false), Some(false)));
    assert_eq!(d["skipped_staples"], json!([{"food_key": "salt", "name": "salt", "amount_text": "1 tsp", "list_recipe_id": a.id.to_string()}]));

    // removing the recipe entry takes its sources and its skipped staples with it
    let mut tx = simmer::db::begin(pool).await.unwrap();
    assert!(simmer::db::shopping::delete_list_recipe(&mut tx, a.id).await.unwrap());
    simmer::db::commit(tx).await.unwrap();
    assert_eq!(count(pool, "item_source", "").await, 0);
    assert_eq!(count(pool, "setting", "key LIKE 'skipped_staples:%'").await, 0);
}
