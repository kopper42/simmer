//! The MCP tools of the shopping lists (src/mcp/shopping.rs, docs/MCP.md "Shopping lists"),
//! through `/mcp` and through the stdio transport, on both backends: every tool's happy path
//! against the state the web API sees, a list by name (unknown and ambiguous names), the
//! preview-then-commit flow with a question answered, `preview_expired` with its fresh preview,
//! ticking by name (applied, ambiguous, not found), conflicts, idempotent replay, the caller in
//! `added_by` / `checked_by` and in the outbox row (also for the stdio actor), and read-only
//! mode, where every shopping write answers `mcp_read_only` and changes nothing; the preview and
//! the commit with `plan` (a list built from the meal plan), and refused while the plan is off.
//! tests/mcp_modes.rs checks the listing in each mode and with the switch on and off.
//!
//! Needs TEST_DATABASE_URL (skips without it). The tests share the database, so each holds
//! `DB_LOCK` and starts by emptying the shopping tables.

mod common;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use common::session;
use common::{Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::features::McpMode;
use simmer::models::Caller;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tower::ServiceExt;

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @onions{2} and @leeks{3}. Season with @salt{1%tsp}.\n";
const STEW: &str = "---\ntitle: Onion stew\nservings: 2\n---\n\nFry @onion{1%cup}(chopped) in @olive oil{2%tbsp}. Add @flour{500%g}.\n";

fn files() -> Vec<(&'static str, &'static str)> {
    vec![("leek-soup.cook", SOUP), ("onion-stew.cook", STEW)]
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

async fn count(pool: &Pool, table: &str) -> i64 {
    testing::int(pool, &format!("SELECT count(*) FROM {}", t(pool, table)), &[]).await
}

/// The outbox rows, oldest first.
async fn outbox(pool: &Pool) -> Vec<Value> {
    testing::strings(pool, &format!("SELECT change FROM {} ORDER BY id", t(pool, "outbox")), &[]).await.iter().map(|c| serde_json::from_str(c).unwrap()).collect()
}

/// The counts of every table a shopping write could change.
async fn snapshot(pool: &Pool) -> Vec<i64> {
    let mut v = vec![];
    for table in ["list", "item", "item_source", "list_recipe", "outbox", "food_aisle", "food_conversion", "staple", "aisle", "setting", "list_write"] {
        v.push(count(pool, table).await);
    }
    v
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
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

/// One JSON-RPC request to `/mcp`: the whole answer.
async fn rpc(app: &Router, method: &str, params: Value) -> Value {
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .header("host", "localhost")
                .header("authorization", "Bearer test-token")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).to_string();
    let json_text = if text.trim_start().starts_with('{') { text.clone() } else { text.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim).find(|l| l.starts_with('{')).unwrap_or_default().to_string() };
    serde_json::from_str(&json_text).unwrap_or_else(|e| panic!("bad MCP response {text:?}: {e}"))
}

/// A call the server refuses before the tool runs (arguments that do not fit the tool's schema):
/// rmcp answers a tool error with the reason as text and no error object, or a JSON-RPC error.
/// The refusal, whichever it is.
async fn refused(app: &Router, tool: &str, args: Value) -> Value {
    let v = rpc(app, "tools/call", json!({"name": tool, "arguments": args})).await;
    match v.get("result") {
        Some(r) => {
            assert!(r["isError"] == true && r["structuredContent"].is_null(), "{tool} {args} should be refused before it runs: {v}");
            r["content"].clone()
        }
        None => v["error"].clone(),
    }
}

/// The open line of a food in a `ListDetail`.
fn item_of(detail: &Value, food: &str) -> Value {
    detail["items"].as_array().unwrap().iter().find(|i| i["food_key"] == food).cloned().unwrap_or_else(|| panic!("no {food} in {detail}"))
}

/// A web session on the same service, to read what the web API answers.
async fn web_get(app: &Router, login: &session::Login, uri: &str) -> Value {
    let mut b = Request::builder().uri(uri);
    for (k, v) in login.headers() {
        b = b.header(k, v);
    }
    let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

// ----- every tool ------------------------------------------------------------------------------

#[tokio::test]
async fn every_tool_works_and_answers_what_the_web_api_answers() {
    let (fx, _g) = fixture!();
    let (svc, login) = session::offline(&fx.svc, session::USER, false);
    let app = simmer::routes::app(svc);
    let pool = &fx.svc.pool;

    // the lists: the default one is made on the first call
    let v = call(&app, "shopping_lists_list", json!({})).await;
    assert_eq!(v["lists"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!((s(&v["lists"][0]["name"]), v["lists"][0]["is_default"].clone()), ("Groceries".into(), json!(true)));
    let groceries = s(&v["default_id"]);
    assert_eq!(v, web_get(&app, &login, "/api/shopping/lists").await, "the same object as the web API");

    // the life of a list, named by its name
    let party = call(&app, "shopping_lists_create", json!({"name": "Party"})).await;
    assert_eq!((s(&party["name"]), party["is_default"].clone()), ("Party".into(), json!(false)));
    let party_id = s(&party["id"]);
    let v = call(&app, "shopping_lists_update", json!({"list": "party", "name": "Party food", "expected_revision": party["revision"]})).await;
    assert_eq!((s(&v["name"]), s(&v["id"])), ("Party food".into(), party_id.clone()));
    let v = call(&app, "shopping_lists_update", json!({"list": "PARTY  FOOD", "is_default": true})).await;
    assert_eq!(v["is_default"], true, "{v}");
    let v = call(&app, "shopping_lists_list", json!({})).await;
    assert_eq!(s(&v["default_id"]), party_id);
    call(&app, "shopping_lists_update", json!({"list": groceries, "is_default": true})).await;
    let v = call(&app, "shopping_lists_update", json!({"list": "Party food", "archived": true})).await;
    assert_eq!(v["archived"], true, "{v}");
    assert_eq!(call(&app, "shopping_lists_list", json!({})).await["lists"].as_array().unwrap().len(), 1, "archived lists are left out");
    assert_eq!(call(&app, "shopping_lists_list", json!({"archived": true})).await["lists"].as_array().unwrap().len(), 2);
    let e = fail(&app, "shopping_lists_update", json!({"list": "Party food", "is_default": true})).await;
    assert_eq!(s(&e["code"]), "bad_request", "an archived list cannot be the default: {e}");
    // two changes in one call: back, and the default
    let v = call(&app, "shopping_lists_update", json!({"list": "Party food", "archived": false, "is_default": true})).await;
    assert_eq!((v["archived"].clone(), v["is_default"].clone()), (json!(false), json!(true)), "{v}");
    call(&app, "shopping_lists_update", json!({"list": "Groceries", "is_default": true})).await;
    let e = fail(&app, "shopping_lists_update", json!({"list": "Groceries", "archived": true})).await;
    assert_eq!(s(&e["code"]), "bad_request", "the default list cannot be archived: {e}");
    let e = fail(&app, "shopping_lists_update", json!({"list": "Party food", "is_default": false})).await;
    assert_eq!(s(&e["code"]), "bad_request", "a list stops being the default only when another becomes it: {e}");
    let e = fail(&app, "shopping_lists_update", json!({"list": "Party food"})).await;
    assert_eq!(s(&e["code"]), "bad_request", "nothing to change: {e}");
    let e = refused(&app, "shopping_lists_update", json!({"name": "Renamed"})).await;
    assert!(e.to_string().contains("list"), "`list` is required, never the default by accident: {e}");
    assert_eq!(s(&call(&app, "shopping_lists_list", json!({})).await["lists"][0]["name"]), "Groceries", "nothing was renamed");

    // items by hand, on the default list (no `list`)
    let v = call(&app, "shopping_lists_add_items", json!({"lines": ["2 lemons", "paper towels"]})).await;
    let added = v["added"].as_array().unwrap();
    assert_eq!(added.len(), 2, "{v}");
    assert_eq!(s(&added[0]["added_by"]), "bearer", "the MCP caller");
    let towels = s(&added[1]["id"]);
    let d = call(&app, "shopping_lists_get", json!({})).await;
    assert_eq!(d, web_get(&app, &login, "/api/shopping/lists/default").await, "the same list as the web API");
    assert_eq!(call(&app, "shopping_lists_get", json!({"list": "groceries"})).await, d);
    assert_eq!(call(&app, "shopping_lists_get", json!({"list": groceries})).await, d);
    let text = s(&call(&app, "shopping_lists_text", json!({})).await["text"]);
    assert!(text.contains("2 lemons") && text.contains("paper towels"), "{text}");

    // tick by name, change, remove and bring back a line, clear the cart
    let v = call(&app, "shopping_lists_check", json!({"names": ["lemons"], "checked": true})).await;
    assert_eq!(v["applied"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!((v["applied"][0]["checked"].clone(), s(&v["applied"][0]["checked_by"])), (json!(true), "bearer".into()));
    let rev = d["items"].as_array().unwrap().iter().find(|i| s(&i["id"]) == towels).unwrap()["revision"].clone();
    let v = call(&app, "shopping_lists_update_item", json!({"list": "Groceries", "item": towels, "note": "two-ply", "expected_revision": rev})).await;
    assert_eq!(s(&v["item"]["note"]), "two-ply", "{v}");
    let v = call(&app, "shopping_lists_delete_item", json!({"item": towels})).await;
    assert_eq!((s(&v["removed"]), v["recipes_removed"].clone()), (towels.clone(), json!([])));
    let v = call(&app, "shopping_lists_restore_item", json!({"item": towels})).await;
    assert_eq!(s(&v["item"]["id"]), towels);
    let v = call(&app, "shopping_lists_clear_checked", json!({})).await;
    assert_eq!((v["removed"].clone(), v["recipes_removed"].clone()), (json!(1), json!([])), "{v}");

    // an item of another list, when the list is named
    let e = fail(&app, "shopping_lists_update_item", json!({"list": "Party food", "item": towels, "note": "x"})).await;
    assert_eq!(s(&e["code"]), "not_found", "{e}");

    // recipes: preview, commit, rescale, refresh, remove
    let body = json!({"recipes": [{"recipe": "leek-soup"}], "skip_staples": true});
    let before = snapshot(pool).await;
    let mut p = call(&app, "shopping_lists_preview_add", body.clone()).await;
    assert_eq!(snapshot(pool).await, before, "a preview writes nothing");
    assert!(s(&p["preview_token"]).starts_with("sp1."), "{p}");
    let mut commit = body.clone();
    commit["preview_token"] = p["preview_token"].take();
    commit["learned"] = p["learned"].take();
    let v = call(&app, "shopping_lists_add_recipes", commit).await;
    let entry = s(&v["added"][0]);
    assert_eq!(s(&v["detail"]["recipes"][0]["added_by"]), "bearer");
    assert_eq!(s(&item_of(&v["detail"], "leek")["display_text"]), "3 leeks");
    let rev = v["detail"]["list"]["revision"].clone();
    let v = call(&app, "shopping_lists_rescale_recipe", json!({"list_recipe": entry, "servings": 8, "expected_revision": rev})).await;
    assert_eq!(s(&item_of(&v["detail"], "leek")["display_text"]), "6 leeks", "{v}");
    let v = call(&app, "shopping_lists_refresh_recipe", json!({"list_recipe": entry})).await;
    assert_eq!(s(&item_of(&v["detail"], "leek")["display_text"]), "6 leeks", "{v}");
    let v = call(&app, "shopping_lists_remove_recipe", json!({"list_recipe": entry})).await;
    assert_eq!(v["detail"]["recipes"], json!([]), "{v}");
    // a recipe whose last line is cleared leaves the list, and the answer names it
    let mut p = call(&app, "shopping_lists_preview_add", body.clone()).await;
    let mut commit = body.clone();
    commit["preview_token"] = p["preview_token"].take();
    commit["learned"] = p["learned"].take();
    let v = call(&app, "shopping_lists_add_recipes", commit).await;
    let entry = s(&v["added"][0]);
    let mine: Vec<Value> = v["detail"]["items"].as_array().unwrap().iter().filter(|i| !i["sources"].as_array().unwrap().is_empty() && i["sources"][0]["kind"] == "recipe").map(|i| json!({"id": i["id"], "checked": true})).collect();
    call(&app, "shopping_lists_check", json!({"items": mine})).await;
    let v = call(&app, "shopping_lists_clear_checked", json!({})).await;
    assert_eq!(v["recipes_removed"], json!([entry]), "{v}");
    assert_eq!(call(&app, "shopping_lists_get", json!({})).await["recipes"], json!([]));

    // staples
    let v = call(&app, "staples_list", json!({})).await;
    assert_eq!(v, web_get(&app, &login, "/api/shopping/staples").await);
    assert!(v["staples"].as_array().unwrap().iter().any(|st| st["name"] == "salt"), "{v}");
    let v = call(&app, "staples_update", json!({"action": "set", "name": "saffron", "synonyms": ["saffron threads"], "running_low": true})).await;
    assert_eq!((s(&v["food_key"]), v["running_low"].clone()), ("saffron".into(), json!(true)), "{v}");
    let v = call(&app, "staples_update", json!({"action": "remove", "name": "saffron"})).await;
    assert_eq!(s(&v["deleted"]), "saffron");
    let v = call(&app, "staples_update", json!({"action": "dismiss", "name": "butter"})).await;
    assert_eq!(s(&v["dismissed"]), "butter");
    let v = call(&app, "staples_update", json!({"action": "skip_staples", "skip_staples": false})).await;
    assert_eq!(v["skip_staples"], false);
    assert_eq!(call(&app, "staples_list", json!({})).await["skip_staples"], false);
    let e = fail(&app, "staples_update", json!({"action": "set"})).await;
    assert_eq!(s(&e["code"]), "bad_request", "{e}");
    let e = fail(&app, "staples_update", json!({"action": "skip_staples"})).await;
    assert!(s(&e["code"]) == "bad_request" && s(&e["message"]).contains("skip_staples"), "{e}");
    // `action` is an enum: an unknown one is refused before the tool runs, and the schema lists them
    let e = refused(&app, "staples_update", json!({"action": "forget", "name": "salt"})).await;
    assert!(e.to_string().contains("forget"), "{e}");
    let tools = rpc(&app, "tools/list", json!({})).await;
    let schema = &tools["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "staples_update").unwrap()["inputSchema"];
    let text = schema.to_string();
    for action in ["\"set\"", "\"remove\"", "\"dismiss\"", "\"skip_staples\""] {
        assert!(text.contains(action), "{action} in {schema}");
    }
    // the annotations: a write that only adds or changes says it is not destructive
    let hint = |name: &str| tools["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap()["annotations"]["destructiveHint"].clone();
    for name in ["shopping_lists_create", "shopping_lists_update", "shopping_lists_add_recipes", "shopping_lists_add_items", "shopping_lists_check", "shopping_lists_restore_item", "shopping_lists_refresh_recipe", "shopping_lists_rescale_recipe", "shopping_lists_answer_item"] {
        assert_eq!(hint(name), json!(false), "{name}");
    }
    for name in ["shopping_lists_delete", "shopping_lists_remove_recipe", "shopping_lists_delete_item", "shopping_lists_clear_checked"] {
        assert_eq!(hint(name), json!(true), "{name}");
    }

    // aisles and the aisles of foods
    let v = call(&app, "aisles_list", json!({})).await;
    let web_aisles = web_get(&app, &login, "/api/shopping/aisles").await;
    assert_eq!((v["stores"].clone(), v["aisles"].clone()), (web_aisles["stores"].clone(), web_aisles["aisles"].clone()));
    assert_eq!(v["foods"], web_get(&app, &login, "/api/shopping/foods").await["foods"]);
    let v = call(&app, "aisles_update", json!({"food": "lemons", "aisle": "Spices"})).await;
    assert_eq!((s(&v["food_key"]), s(&v["aisle"]), s(&v["source"])), ("lemon".into(), "Spices".into(), "user".into()), "{v}");
    let foods = call(&app, "aisles_list", json!({})).await["foods"].clone();
    assert!(foods.as_array().unwrap().iter().any(|f| f["food_key"] == "lemon" && f["aisle"] == "Spices"), "{foods}");
    // the store's aisles in reverse order, Other kept last (no store_id: there is one store)
    let aisles = call(&app, "aisles_list", json!({})).await["aisles"].clone();
    let mut order: Vec<Value> = aisles.as_array().unwrap().iter().filter(|a| a["name"] != "Other").map(|a| json!({"id": a["id"], "name": a["name"]})).collect();
    order.reverse();
    let other = aisles.as_array().unwrap().iter().find(|a| a["name"] == "Other").unwrap();
    order.push(json!({"id": other["id"], "name": "Other"}));
    let v = call(&app, "aisles_update", json!({"aisles": order})).await;
    assert_eq!(s(&v["aisles"][0]["name"]), "Household", "{v}");
    let e = fail(&app, "aisles_update", json!({"food": "lemons"})).await;
    assert_eq!(s(&e["code"]), "bad_request", "{e}");

    // the end of a list
    let v = call(&app, "shopping_lists_delete", json!({"list": "Party food"})).await;
    assert_eq!(s(&v["deleted"]), party_id);
    let e = fail(&app, "shopping_lists_delete", json!({"list": "Groceries"})).await;
    assert_eq!(s(&e["code"]), "bad_request", "{e}");
}

// ----- a list by name ----------------------------------------------------------------------------

#[tokio::test]
async fn a_list_is_found_by_its_exact_name_and_nothing_is_guessed() {
    let (fx, _g) = fixture!();
    let app = simmer::routes::app(fx.svc.clone());
    call(&app, "shopping_lists_create", json!({"name": "Hardware store"})).await;
    let a = call(&app, "shopping_lists_create", json!({"name": "Camping"})).await;
    let b = call(&app, "shopping_lists_create", json!({"name": "camping"})).await;

    let v = call(&app, "shopping_lists_add_items", json!({"list": "  hardware   STORE ", "lines": ["nails"]})).await;
    assert_eq!(v["added"].as_array().unwrap().len(), 1);
    // part of a name is no match
    let e = fail(&app, "shopping_lists_get", json!({"list": "Hardware"})).await;
    assert_eq!(s(&e["code"]), "not_found", "{e}");
    assert!(s(&e["message"]).contains("Groceries") && s(&e["message"]).contains("Hardware store"), "the lists are named: {e}");
    // two lists of that name: both are named, with their ids
    let e = fail(&app, "shopping_lists_get", json!({"list": "Camping"})).await;
    assert_eq!(s(&e["code"]), "bad_request", "{e}");
    let msg = s(&e["message"]);
    assert!(msg.contains(&s(&a["id"])) && msg.contains(&s(&b["id"])), "{msg}");
    // by id it is plain
    let d = call(&app, "shopping_lists_get", json!({"list": b["id"]})).await;
    assert_eq!(s(&d["list"]["name"]), "camping");
    // an id that is no list
    let e = fail(&app, "shopping_lists_get", json!({"list": "00000000-0000-4000-8000-000000000000"})).await;
    assert_eq!(s(&e["code"]), "not_found", "{e}");
    // `default`, any case
    let d = call(&app, "shopping_lists_get", json!({"list": "Default"})).await;
    assert_eq!(s(&d["list"]["name"]), "Groceries");
}

// ----- preview and commit ----------------------------------------------------------------------

#[tokio::test]
async fn preview_then_commit_with_a_question_answered() {
    let (fx, _g) = fixture!();
    let app = simmer::routes::app(fx.svc.clone());
    let pool = &fx.svc.pool;
    call(&app, "shopping_lists_create", json!({"name": "Dinner"})).await;
    let body = json!({"list": "Dinner", "recipes": [{"recipe": "leek-soup"}, {"recipe": "onion-stew"}], "skip_staples": false});

    let before = snapshot(pool).await;
    let p = call(&app, "shopping_lists_preview_add", body.clone()).await;
    assert_eq!(snapshot(pool).await, before, "the preview wrote nothing");
    assert_eq!(s(&p["list"]["name"]), "Dinner");
    let q = &p["questions"][0];
    assert_eq!((s(&q["id"]), s(&q["food_key"])), ("q1".into(), "onion".into()), "{p}");
    assert_eq!(q["amounts"], json!(["2", "1 cup"]));

    // the commit: the same request, the token, learned unchanged, the answer
    let mut commit = body.clone();
    commit["preview_token"] = p["preview_token"].clone();
    commit["learned"] = p["learned"].clone();
    commit["answers"] = json!({"q1": {"use": "text", "text": "3 onions"}});
    let v = call(&app, "shopping_lists_add_recipes", commit).await;
    assert_eq!(s(&v["detail"]["list"]["name"]), "Dinner");
    let on = item_of(&v["detail"], "onion");
    assert_eq!((s(&on["display_text"]), on["question"].clone()), ("3 onions".into(), Value::Null), "{on}");
    assert_eq!(v["added"].as_array().unwrap().len(), 2);
    let kinds: Vec<String> = outbox(pool).await.iter().map(|r| s(&r["kind"])).collect();
    assert_eq!(kinds, ["list_created", "recipes_added"], "one row for the commit");

    // a question left unanswered stays on the line, and is answered there
    let body = json!({"recipes": [{"recipe": "leek-soup"}, {"recipe": "onion-stew"}]});
    let p = call(&app, "shopping_lists_preview_add", body.clone()).await;
    assert_eq!(p["questions"].as_array().unwrap().len(), 1, "{p}");
    let mut commit = body.clone();
    commit["preview_token"] = p["preview_token"].clone();
    commit["learned"] = p["learned"].clone();
    let v = call(&app, "shopping_lists_add_recipes", commit).await;
    let on = item_of(&v["detail"], "onion");
    let qid = s(&on["question"]["id"]);
    assert_eq!(qid, s(&on["id"]), "the question's id is the item's: {on}");
    let v = call(&app, "shopping_lists_answer_item", json!({"item": qid, "use": "apart", "expected_revision": on["revision"]})).await;
    assert_eq!((v["item"]["question"].clone(), s(&v["item"]["apart"])), (Value::Null, "needs_conversion".into()), "{v}");
    let e = fail(&app, "shopping_lists_answer_item", json!({"item": qid, "use": "maybe"})).await;
    assert_eq!(s(&e["code"]), "bad_request", "{e}");
}

#[tokio::test]
async fn an_expired_preview_answers_with_a_fresh_one() {
    let (fx, _g) = fixture!();
    let app = simmer::routes::app(fx.svc.clone());
    call(&app, "shopping_lists_add_items", json!({"lines": ["2 leeks"]})).await;
    let body = json!({"recipes": [{"recipe": "leek-soup"}]});
    let p = call(&app, "shopping_lists_preview_add", body.clone()).await;
    // the line the preview touches changes meanwhile
    call(&app, "shopping_lists_add_items", json!({"lines": ["1 leek"]})).await;
    let mut commit = body.clone();
    commit["preview_token"] = p["preview_token"].clone();
    commit["learned"] = p["learned"].clone();
    let e = fail(&app, "shopping_lists_add_recipes", commit).await;
    assert_eq!((s(&e["code"]), s(&e["reason"])), ("preview_expired".into(), "changed".into()), "{e}");
    let fresh = e["preview"].clone();
    assert!(fresh["preview_token"].is_string(), "{e}");
    let leek = fresh["recipes"][0]["lines"].as_array().unwrap().iter().find(|l| l["food_key"] == "leek").unwrap().clone();
    assert_eq!(s(&leek["before_text"]), "3 leeks", "the fresh preview shows the list as it is");
    // the fresh preview commits
    let mut commit = body.clone();
    commit["preview_token"] = fresh["preview_token"].clone();
    commit["learned"] = fresh["learned"].clone();
    let v = call(&app, "shopping_lists_add_recipes", commit).await;
    assert_eq!(s(&item_of(&v["detail"], "leek")["display_text"]), "6 leeks");
    // a token past its time
    let tok = s(&fresh["preview_token"]);
    let parts: Vec<&str> = tok.split('.').collect();
    let mut commit = body.clone();
    commit["preview_token"] = json!(format!("sp1.1000.{}", parts[2]));
    let e = fail(&app, "shopping_lists_add_recipes", commit).await;
    assert_eq!((s(&e["code"]), s(&e["reason"])), ("preview_expired".into(), "expired".into()), "{e}");
    assert!(e["preview"]["preview_token"].is_string());
}

// ----- from the meal plan ------------------------------------------------------------------------

#[tokio::test]
async fn the_preview_and_the_commit_build_a_list_from_the_meal_plan() {
    let (fx, _g) = fixture!(|c: &mut Config| {
        c.shopping.enabled = true;
        c.meal_plan.enabled = true;
    });
    let pool = &fx.svc.pool;
    let plan_tables = [pool.pick("user_state.meal_plan_entry", "user_state_meal_plan_entry").to_string()];
    let refs: Vec<&str> = plan_tables.iter().map(String::as_str).collect();
    testing::truncate(pool, &refs, "CASCADE").await;
    let app = simmer::routes::app(fx.svc.clone());
    for (day, recipe) in [("2026-12-21", "leek-soup"), ("2026-12-23", "onion-stew")] {
        let req = serde_json::from_value(json!({"day": day, "recipe": recipe})).unwrap();
        fx.svc.meal_plan_create(&req, None).await.expect("plan");
    }
    // the preview takes `plan` and no `recipes`, and writes nothing
    let body = json!({"plan": {"from": "2026-12-21", "to": "2026-12-27"}});
    call(&app, "shopping_lists_list", json!({})).await; // the defaults are made on first use
    let before = snapshot(pool).await;
    let p = call(&app, "shopping_lists_preview_add", body.clone()).await;
    assert_eq!(snapshot(pool).await, before, "the preview wrote nothing");
    let actions: Vec<(String, String)> = p["plan"]["entries"].as_array().unwrap().iter().map(|e| (s(&e["title"]), s(&e["action"]))).collect();
    assert_eq!(actions, vec![("Leek soup".into(), "add".into()), ("Onion stew".into(), "add".into())], "{p}");
    // the commit takes the same `plan`
    let mut commit = body.clone();
    commit["preview_token"] = p["preview_token"].clone();
    commit["learned"] = p["learned"].clone();
    commit["answers"] = json!({"q1": {"use": "apart"}});
    let v = call(&app, "shopping_lists_add_recipes", commit).await;
    let days: Vec<String> = v["detail"]["recipes"].as_array().unwrap().iter().map(|r| s(&r["plan_day"])).collect();
    assert_eq!(days, ["2026-12-21", "2026-12-23"], "{v}");
    assert_eq!(outbox(pool).await.iter().map(|r| s(&r["kind"])).collect::<Vec<_>>(), ["plan_applied"]);
    // `plan` and `recipes` together are refused
    let e = fail(&app, "shopping_lists_preview_add", json!({"plan": {"from": "2026-12-21", "to": "2026-12-27"}, "recipes": [{"recipe": "leek-soup"}]})).await;
    assert_eq!(s(&e["code"]), "bad_request", "{e}");
}

#[tokio::test]
async fn with_the_plan_switched_off_a_build_from_it_is_refused() {
    let (fx, _g) = fixture!();
    let app = simmer::routes::app(fx.svc.clone());
    let e = fail(&app, "shopping_lists_preview_add", json!({"plan": {"from": "2026-12-21", "to": "2026-12-27"}})).await;
    assert_eq!((s(&e["code"]), s(&e["feature"])), ("feature_off".into(), "meal_plan".into()), "{e}");
    let e = fail(&app, "shopping_lists_add_recipes", json!({"plan": {"from": "2026-12-21", "to": "2026-12-27"}, "preview_token": "sp1.1.00"})).await;
    assert_eq!((s(&e["code"]), s(&e["feature"])), ("feature_off".into(), "meal_plan".into()), "{e}");
    call(&app, "shopping_lists_preview_add", json!({"recipes": [{"recipe": "leek-soup"}]})).await;
}

// ----- ticking by name ---------------------------------------------------------------------------

#[tokio::test]
async fn ticking_by_name_applies_the_clear_names_and_returns_the_rest() {
    let (fx, _g) = fixture!();
    let app = simmer::routes::app(fx.svc.clone());
    call(&app, "shopping_lists_add_items", json!({"text": "3 lemons\npaper towels\nPaper Towel"})).await;
    let v = call(&app, "shopping_lists_check", json!({"names": ["Lemons", "paper towels", "caviar"], "checked": true})).await;
    assert_eq!(v["applied"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(s(&v["applied"][0]["food_key"]), "lemon");
    assert_eq!(s(&v["ambiguous"][0]["name"]), "paper towels");
    let candidates = v["ambiguous"][0]["candidates"].as_array().unwrap().clone();
    assert_eq!(candidates.len(), 2, "{v}");
    assert_eq!(v["not_found"], json!(["caviar"]));
    // the person picks one: by id
    let v = call(&app, "shopping_lists_check", json!({"items": [{"id": candidates[1]["id"], "checked": true}]})).await;
    assert_eq!(v["applied"].as_array().unwrap().len(), 1);
    let e = fail(&app, "shopping_lists_check", json!({"names": ["milk"]})).await;
    assert_eq!(s(&e["code"]), "bad_request", "names need checked: {e}");
}

// ----- revisions and idempotency ----------------------------------------------------------------

#[tokio::test]
async fn conflicts_and_idempotent_replays() {
    let (fx, _g) = fixture!();
    let app = simmer::routes::app(fx.svc.clone());
    let pool = &fx.svc.pool;
    let list = call(&app, "shopping_lists_create", json!({"name": "Week"})).await;
    let e = fail(&app, "shopping_lists_update", json!({"list": "Week", "name": "Next week", "expected_revision": list["revision"].as_i64().unwrap() + 5})).await;
    assert_eq!((s(&e["code"]), s(&e["id"]), e["revision"].clone()), ("conflict".into(), s(&list["id"]), list["revision"].clone()), "{e}");
    let added = call(&app, "shopping_lists_add_items", json!({"list": "Week", "lines": ["milk"]})).await["added"][0].clone();
    let e = fail(&app, "shopping_lists_update_item", json!({"item": added["id"], "note": "oat", "expected_revision": 99})).await;
    assert_eq!((s(&e["code"]), s(&e["id"]), e["revision"].clone()), ("conflict".into(), s(&added["id"]), added["revision"].clone()), "{e}");

    // the same key and request: the first answer, replayed, and one line
    let args = json!({"list": "Week", "lines": ["2 lemons"], "idempotency_key": "add-lemons-1"});
    let first = call(&app, "shopping_lists_add_items", args.clone()).await;
    let items = count(pool, "item").await;
    let rows = outbox(pool).await.len();
    let again = call(&app, "shopping_lists_add_items", args).await;
    assert_eq!(again["replayed"], true, "{again}");
    assert_eq!(again["added"], first["added"]);
    assert_eq!((count(pool, "item").await, outbox(pool).await.len()), (items, rows), "nothing written twice");
    // the same key for another request
    let e = fail(&app, "shopping_lists_add_items", json!({"list": "Week", "lines": ["3 lemons"], "idempotency_key": "add-lemons-1"})).await;
    assert_eq!(s(&e["code"]), "idempotency_key_reused", "{e}");
    // a list named by name or by id is the same request for its key
    let args = json!({"list": "Week", "name": "Next week", "idempotency_key": "rename-1"});
    call(&app, "shopping_lists_update", args).await;
    let again = call(&app, "shopping_lists_update", json!({"list": list["id"], "name": "Next week", "idempotency_key": "rename-1"})).await;
    assert_eq!(again["replayed"], true, "{again}");
}

// ----- read-only mode ----------------------------------------------------------------------------

#[tokio::test]
async fn read_only_mode_refuses_every_shopping_write_and_reads_work() {
    let (fx, _g) = fixture!(|c: &mut Config| {
        c.shopping.enabled = true;
        c.mcp.mode = McpMode::ReadOnly;
    });
    let app = simmer::routes::app(fx.svc.clone());
    let pool = &fx.svc.pool;
    // the reads (the first makes the defaults)
    let v = call(&app, "shopping_lists_list", json!({})).await;
    assert_eq!(v["lists"].as_array().unwrap().len(), 1);
    call(&app, "shopping_lists_get", json!({})).await;
    call(&app, "shopping_lists_text", json!({})).await;
    call(&app, "staples_list", json!({})).await;
    call(&app, "aisles_list", json!({})).await;
    let before = snapshot(pool).await;
    call(&app, "shopping_lists_preview_add", json!({"recipes": [{"recipe": "leek-soup"}]})).await;
    let writes = [
        ("shopping_lists_create", json!({"name": "x"})),
        ("shopping_lists_update", json!({"list": "Groceries", "name": "x"})),
        ("shopping_lists_delete", json!({"list": "Groceries"})),
        ("shopping_lists_add_recipes", json!({"recipes": [{"recipe": "leek-soup"}], "preview_token": "sp1.1.x"})),
        ("shopping_lists_add_items", json!({"lines": ["milk"]})),
        ("shopping_lists_check", json!({"names": ["milk"], "checked": true})),
        ("shopping_lists_update_item", json!({"item": "x", "note": "y"})),
        ("shopping_lists_delete_item", json!({"item": "x"})),
        ("shopping_lists_restore_item", json!({"item": "x"})),
        ("shopping_lists_answer_item", json!({"item": "x", "use": "apart"})),
        ("shopping_lists_rescale_recipe", json!({"list_recipe": "x", "servings": 2})),
        ("shopping_lists_remove_recipe", json!({"list_recipe": "x"})),
        ("shopping_lists_refresh_recipe", json!({"list_recipe": "x"})),
        ("shopping_lists_clear_checked", json!({})),
        ("staples_update", json!({"action": "set", "name": "saffron"})),
        ("aisles_update", json!({"food": "lemons", "aisle": "Spices"})),
    ];
    for (tool, args) in writes {
        let e = fail(&app, tool, args).await;
        assert_eq!(s(&e["code"]), "mcp_read_only", "{tool}: {e}");
    }
    assert_eq!(snapshot(pool).await, before, "nothing was written");
}

// ----- stdio -------------------------------------------------------------------------------------

/// A client on the other end of `simmer mcp-stdio`'s byte stream.
struct Stdio {
    to_server: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    from_server: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    next_id: u64,
}

impl Stdio {
    async fn start(svc: simmer::service::AppService) -> Self {
        let (client, server) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(server);
        tokio::spawn(async move {
            let _ = simmer::mcp::serve_on(svc, sr, sw).await;
        });
        let (cr, cw) = tokio::io::split(client);
        let mut s = Stdio { to_server: cw, from_server: BufReader::new(cr).lines(), next_id: 1 };
        s.call("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}})).await;
        s.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
        s
    }

    async fn send(&mut self, msg: Value) {
        self.to_server.write_all(format!("{msg}\n").as_bytes()).await.unwrap();
        self.to_server.flush().await.unwrap();
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await;
        loop {
            let line = tokio::time::timeout(Duration::from_secs(30), self.from_server.next_line()).await.expect("the server answers").unwrap().expect("the stream is open");
            let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            if v["id"] == json!(id) {
                return v;
            }
        }
    }

    async fn tool(&mut self, name: &str, args: Value) -> Value {
        let v = self.call("tools/call", json!({"name": name, "arguments": args})).await;
        assert_ne!(v["result"]["isError"], true, "{name}: {v}");
        v["result"]["structuredContent"].clone()
    }
}

#[tokio::test]
async fn a_write_over_stdio_is_attributed_to_the_stdio_actor_and_adds_its_outbox_row() {
    let (fx, _g) = fixture!();
    let actor = Caller::stdio(fx.svc.stdio_actor()).principal;
    let mut c = Stdio::start(fx.svc.clone()).await;
    let list = c.call("tools/list", json!({})).await;
    assert!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "shopping_lists_add_items"), "{list}");

    let v = c.tool("shopping_lists_add_items", json!({"lines": ["2 lemons"]})).await;
    assert_eq!(s(&v["added"][0]["added_by"]), actor, "{v}");
    let rows = outbox(&fx.svc.pool).await;
    let last = rows.last().expect("an outbox row");
    assert_eq!((s(&last["kind"]), s(&last["by"])), ("items_added".into(), actor.clone()), "{last}");
    assert_eq!(s(&last["item_ids"][0]), s(&v["added"][0]["id"]));
    let change = v["change"].as_i64().unwrap();
    let max = testing::int(&fx.svc.pool, &format!("SELECT max(id) FROM {}", t(&fx.svc.pool, "outbox")), &[]).await;
    assert_eq!(change, max, "the answer's change is the row's id");

    let v = c.tool("shopping_lists_check", json!({"names": ["lemons"], "checked": true})).await;
    assert_eq!(s(&v["applied"][0]["checked_by"]), actor);
    assert_eq!(s(&outbox(&fx.svc.pool).await.last().unwrap()["kind"]), "checked");
}
