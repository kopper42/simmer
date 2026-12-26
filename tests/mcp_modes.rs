//! MCP modes (`[mcp] mode` = off, read-only, read-write), over HTTP and over stdio, and the
//! Origin check of `/mcp` (src/mcp.rs, src/features.rs), and how the shopping tools follow the
//! switch `[shopping] enabled` and the meal plan's tools `[meal_plan] enabled` in each mode.
//! Most tests need no database (the pool is lazy); the one that proves nothing is written uses
//! `TEST_DATABASE_URL`. tests/shopping_mcp.rs and tests/meal_plan_mcp.rs run the tools
//! themselves.

use std::collections::BTreeSet;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Extension;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::auth::Actor;
use simmer::config::Config;
use simmer::features::{McpMode, McpSettings};
use simmer::mcp::RecipeMcp;
use simmer::routes::{self, CurrentUser};
use simmer::service::AppService;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tower::ServiceExt;

mod common;
use common::Fx;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";

/// The tools that change nothing on the server. Everything else writes: to the repository, to
/// the index (`repo_sync`), or a pending picture (`images_upload`, `images_generate`, and
/// `recipes_draft`, which keeps the picture of the page or video it read). `recipes_scale` is
/// read-only except with `lookup: true`, which is refused in read-only mode. The shopping reads
/// are here too: a preview writes nothing (the first shopping call of all makes the household's
/// defaults, as the web pages do; that is not a change anybody asked for).
const READ_ONLY: &[&str] = &[
    "aisles_list",
    "ingredients_list",
    "labels_list",
    "meal_plan_get",
    "operations_get",
    "recipes_deleted",
    "recipes_export",
    "recipes_get",
    "recipes_history",
    "recipes_history_get",
    "recipes_preview",
    "recipes_scale",
    "recipes_search",
    "repo_sync_status",
    "server_version",
    "shopping_lists_get",
    "shopping_lists_list",
    "shopping_lists_preview_add",
    "shopping_lists_text",
    "staples_list",
];

/// The shopping tools, the reads and the writes: they are listed only while shopping lists are
/// switched on.
const SHOPPING: &[&str] = &[
    "aisles_list",
    "aisles_update",
    "shopping_lists_add_items",
    "shopping_lists_add_recipes",
    "shopping_lists_answer_item",
    "shopping_lists_check",
    "shopping_lists_clear_checked",
    "shopping_lists_create",
    "shopping_lists_delete",
    "shopping_lists_delete_item",
    "shopping_lists_get",
    "shopping_lists_list",
    "shopping_lists_preview_add",
    "shopping_lists_refresh_recipe",
    "shopping_lists_remove_recipe",
    "shopping_lists_rescale_recipe",
    "shopping_lists_restore_item",
    "shopping_lists_text",
    "shopping_lists_update",
    "shopping_lists_update_item",
    "staples_list",
    "staples_update",
];

/// The meal plan's tools: listed only while the plan is switched on.
const MEAL_PLAN: &[&str] = &["meal_plan_get", "meal_plan_set", "meal_plan_shift"];

/// Shopping lists and the meal plan both on: every tool is listed.
fn switched_on(c: &mut Config) {
    c.shopping.enabled = true;
    c.meal_plan.enabled = true;
}

fn service(mode: McpMode, tweak: impl FnOnce(&mut Config)) -> AppService {
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(DEAD_DB).unwrap().into();
    let mut cfg = Config::for_tests(DEAD_DB);
    cfg.mcp.mode = mode;
    tweak(&mut cfg);
    AppService::from_parts(pool, cfg)
}

/// One JSON-RPC request to `/mcp`. `headers` replace the defaults of the same name (a value
/// of "" leaves the header out). Returns the HTTP status and the JSON body (the JSON-RPC
/// message, or the server's error object).
async fn rpc(app: &axum::Router, headers: &[(&str, &str)], method: &str, params: Value) -> (StatusCode, Value) {
    let mut all: Vec<(&str, &str)> = vec![
        ("content-type", "application/json"),
        ("accept", "application/json, text/event-stream"),
        ("host", "localhost"),
        ("authorization", "Bearer test-token"),
    ];
    for (k, v) in headers {
        all.retain(|(name, _)| !name.eq_ignore_ascii_case(k));
        if !v.is_empty() {
            all.push((k, v));
        }
    }
    let mut b = Request::builder().method("POST").uri("/mcp");
    for (k, v) in all {
        b = b.header(k, v);
    }
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let resp = app.clone().oneshot(b.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = resp.status();
    let text = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).to_string();
    let json_text = if text.trim_start().starts_with('{') {
        text.clone()
    } else {
        text.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim).find(|l| l.starts_with('{')).unwrap_or_default().to_string()
    };
    (status, serde_json::from_str(&json_text).unwrap_or(Value::Null))
}

fn names(list: &Value) -> BTreeSet<String> {
    list["result"]["tools"].as_array().unwrap_or_else(|| panic!("no tools in {list}")).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|s| s.to_string()).collect()
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

// ----- the marks --------------------------------------------------------------------------------

#[test]
fn the_read_only_marks_are_the_reviewed_list() {
    let marked: BTreeSet<String> = RecipeMcp::tools().into_iter().filter(|(_, ro)| *ro).map(|(n, _)| n).collect();
    assert_eq!(marked, set(READ_ONLY), "a tool's read-only mark changed: review that it writes nothing (not even a pending picture) and update this list and docs/MCP.md");
    let all: BTreeSet<String> = RecipeMcp::tools().into_iter().map(|(n, _)| n).collect();
    assert!(all.len() > marked.len() + 10, "the write tools are still there in read-write mode");
    // every tool whose name says it changes something is unmarked
    for (name, read_only) in RecipeMcp::tools() {
        let writes = ["_create", "_update", "_delete", "_delete_many", "_import", "_rename", "_merge", "_assign", "_unassign", "_set", "_add_", "_upload", "_generate", "_draft", "_undelete", "_restore"]
            .iter()
            .any(|w| name.contains(w))
            // `recipes_deleted` lists deleted recipes: "_delete" in its name is not a write
            && name != "recipes_deleted"
            || name == "repo_sync";
        assert!(!(writes && read_only), "{name} is marked read-only");
    }
}

#[test]
fn the_mode_is_a_setting_and_read_write_when_it_is_not_set() {
    let dir = tempfile::tempdir().unwrap();
    let load = |pairs: &[(&str, &str)]| {
        let mut env: std::collections::HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        env.insert("DATABASE_URL".into(), "postgres://x".into());
        simmer::config::load_from(&simmer::config::load::Options { data_dir: Some(dir.path().to_path_buf()), config: None }, &env).map(|l| l.config)
    };
    // not set: what the server did before the setting existed
    assert_eq!(load(&[]).unwrap().mcp, McpSettings { mode: McpMode::ReadWrite, allowed_origins: vec![] });
    assert_eq!(load(&[("SIMMER_MCP_MODE", "off")]).unwrap().mcp.mode, McpMode::Off);
    assert_eq!(load(&[("SIMMER_MCP_MODE", "read-only")]).unwrap().mcp.mode, McpMode::ReadOnly);
    let e = load(&[("SIMMER_MCP_MODE", "on")]).unwrap_err().to_string();
    assert!(e.contains("off, read-only, read-write"), "{e}");
    std::fs::write(dir.path().join("config.toml"), "version = 1\n[mcp]\nmode = \"read-only\"\nallowed_origins = [\"http://LOCALHOST:6274/\"]\n").unwrap();
    let c = load(&[]).unwrap();
    assert_eq!(c.mcp, McpSettings { mode: McpMode::ReadOnly, allowed_origins: vec!["http://localhost:6274".into()] });
    assert_eq!(load(&[("SIMMER_MCP_MODE", "read-write")]).unwrap().mcp.mode, McpMode::ReadWrite, "a variable wins over the file");
    assert!(load(&[("SIMMER_MCP_ALLOWED_ORIGINS", "localhost")]).is_err(), "an origin needs its scheme");
}

// ----- HTTP -------------------------------------------------------------------------------------

#[tokio::test]
async fn http_read_write_lists_and_accepts_every_tool() {
    let app = routes::app(service(McpMode::ReadWrite, switched_on));
    let (st, list) = rpc(&app, &[], "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(names(&list), RecipeMcp::tool_names().into_iter().collect::<BTreeSet<_>>());
    // a write tool is run (it fails further down, on the database that is not there)
    let (st, v) = rpc(&app, &[], "tools/call", json!({"name": "labels_assign", "arguments": {"kind": "tag", "id": "x", "name": "t"}})).await;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(code(&v["result"]["structuredContent"]), "mcp_read_only", "{v}");
    assert_eq!(v["result"]["isError"], true, "{v}");
}

#[tokio::test]
async fn http_read_only_lists_and_accepts_only_the_read_only_tools() {
    let app = routes::app(service(McpMode::ReadOnly, switched_on));
    let (st, list) = rpc(&app, &[], "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::OK, "{list}");
    assert_eq!(names(&list), set(READ_ONLY));
    for t in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(t["annotations"]["readOnlyHint"], true, "{t}");
    }
    // a read-only tool works
    let (st, v) = rpc(&app, &[], "tools/call", json!({"name": "server_version", "arguments": {}})).await;
    assert_eq!((st, v["result"]["isError"].as_bool().unwrap_or(false)), (StatusCode::OK, false), "{v}");
    assert_eq!(v["result"]["structuredContent"]["name"], "simmer", "{v}");
    // every other tool is refused with a clear message, before it does anything
    for (name, read_only) in RecipeMcp::tools() {
        if read_only {
            continue;
        }
        let (st, v) = rpc(&app, &[], "tools/call", json!({"name": name, "arguments": {}})).await;
        assert_eq!(st, StatusCode::OK, "{name}: {v}");
        let r = &v["result"];
        assert_eq!((r["isError"].as_bool(), code(&r["structuredContent"])), (Some(true), "mcp_read_only"), "{name}: {v}");
        let msg = r["structuredContent"]["error"]["message"].as_str().unwrap();
        assert!(msg.contains("read-only") && msg.contains(&name) && msg.contains("recipes_search"), "{msg}");
    }
    // a tool that does not exist is still the protocol's own error
    let (_, v) = rpc(&app, &[], "tools/call", json!({"name": "no_such_tool", "arguments": {}})).await;
    assert!(v["error"].is_object() && v["result"].is_null(), "{v}");
}

#[tokio::test]
async fn http_read_only_writes_nothing_and_reads_work() {
    let Some(fx) = Fx::with(&[("soup.cook", "---\ntitle: Soup\n---\n\nBoil @water{1%l}.\n")], |c| c.mcp.mode = McpMode::ReadOnly).await else { return };
    let app = routes::app(fx.svc.clone());
    let commits = fx.commit_count();
    let pending = || std::fs::read_dir(fx.cfg.pending_dir()).map(|d| d.count()).unwrap_or(0);
    let attempts = [
        ("recipes_create", json!({"title": "Toast", "steps": ["Toast the @bread{2%slices}."]})),
        ("recipes_delete", json!({"id": "soup", "expected_revision": fx.remote_blob("soup.cook")})),
        ("recipes_add_note", json!({"id": "soup", "text": "more salt"})),
        ("labels_assign", json!({"kind": "tag", "id": "soup", "name": "quick"})),
        ("recipes_scale", json!({"id": "soup", "factor": 2, "weights": "all", "lookup": true})),
        ("recipes_import", json!({"files": [{"name": "tea.cook", "content": "Steep @tea{1%tsp}.\n"}], "preview": true})),
        ("images_upload", json!({"media_type": "image/png", "data": "iVBORw0KGgo="})),
        ("recipes_draft", json!({"source": "text", "text": "Soup: boil 1 onion."})),
        ("repo_sync", json!({"full": true})),
    ];
    for (tool, args) in attempts {
        let (is_error, v) = common::mcp(&app, tool, args).await;
        assert!(is_error && code(&v) == "mcp_read_only", "{tool}: {v}");
    }
    assert_eq!(fx.commit_count(), commits, "nothing was committed");
    assert_eq!(pending(), 0, "no pending picture was stored");
    assert!(fx.remote_file("soup.cook").is_some());
    // reading works
    let (is_error, v) = common::mcp(&app, "recipes_search", json!({"q": "soup"})).await;
    assert!(!is_error && v.to_string().contains("Soup"), "{v}");
    let (is_error, v) = common::mcp(&app, "recipes_get", json!({"id": "soup"})).await;
    assert!(!is_error && v["title"] == "Soup", "{v}");
    let (is_error, v) = common::mcp(&app, "recipes_scale", json!({"id": "soup", "ingredient": "water", "quantity": "2", "unit": "l"})).await;
    assert!(!is_error, "{v}");
}

/// `recipes_scale` is read-only, but `lookup: true` stores the model's answers in the density
/// cache: in read-only mode that call is refused before it runs; without `lookup`, and in
/// read-write mode, it runs (and fails further down, on the database that is not there).
#[tokio::test]
async fn http_read_only_refuses_scale_with_lookup() {
    let ro = routes::app(service(McpMode::ReadOnly, |_| {}));
    let call = |lookup: bool| json!({"name": "recipes_scale", "arguments": {"id": "soup", "weights": "dry", "lookup": lookup}});
    let (st, v) = rpc(&ro, &[], "tools/call", call(true)).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let r = &v["result"];
    assert_eq!((r["isError"].as_bool(), code(&r["structuredContent"])), (Some(true), "mcp_read_only"), "{v}");
    let msg = r["structuredContent"]["error"]["message"].as_str().unwrap();
    assert!(msg.contains("lookup") && msg.contains("read-only") && msg.contains("without `lookup`"), "{msg}");
    let (_, v) = rpc(&ro, &[], "tools/call", call(false)).await;
    assert_ne!(code(&v["result"]["structuredContent"]), "mcp_read_only", "{v}");
    let rw = routes::app(service(McpMode::ReadWrite, |_| {}));
    let (_, v) = rpc(&rw, &[], "tools/call", call(true)).await;
    assert_ne!(code(&v["result"]["structuredContent"]), "mcp_read_only", "{v}");
}

#[tokio::test]
async fn http_off_answers_that_mcp_is_switched_off() {
    let app = routes::app(service(McpMode::Off, |_| {}));
    for (method, params) in [("initialize", json!({})), ("tools/list", json!({})), ("tools/call", json!({"name": "server_version", "arguments": {}}))] {
        let (st, v) = rpc(&app, &[], method, params).await;
        assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "mcp_off"), "{method}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains("MCP is switched off"), "{v}");
    }
    // GET (the stream) and DELETE (ending a session) as well
    for method in ["GET", "DELETE"] {
        let req = Request::builder().method(method).uri("/mcp").header("authorization", "Bearer test-token").header("accept", "text/event-stream").body(Body::empty()).unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method}");
    }
    // the rest of the server is not affected
    let resp = app.clone().oneshot(Request::builder().uri("/api/version").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_token_is_required_over_http_in_every_mode() {
    for mode in [McpMode::Off, McpMode::ReadOnly, McpMode::ReadWrite] {
        let app = routes::app(service(mode, |_| {}));
        for auth in ["", "Bearer wrong", "Basic dGVzdC10b2tlbg=="] {
            let (st, v) = rpc(&app, &[("authorization", auth)], "tools/list", json!({})).await;
            assert_eq!((st, code(&v)), (StatusCode::UNAUTHORIZED, "unauthorized"), "{mode:?} {auth:?}: {v}");
        }
        // no token configured: nobody gets in, whatever the mode
        let app = routes::app(service(mode, |c| c.mcp_token = None));
        let (st, _) = rpc(&app, &[], "tools/list", json!({})).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{mode:?}");
    }
}

// ----- the shopping switch ----------------------------------------------------------------------

fn without_shopping(all: Vec<String>) -> BTreeSet<String> {
    all.into_iter().filter(|n| !SHOPPING.contains(&n.as_str())).collect()
}

fn without_meal_plan(all: Vec<String>) -> BTreeSet<String> {
    all.into_iter().filter(|n| !MEAL_PLAN.contains(&n.as_str())).collect()
}

/// Without the tools of both switches (both are off by default).
fn without_switched(all: Vec<String>) -> BTreeSet<String> {
    without_meal_plan(without_shopping(all).into_iter().collect())
}

#[test]
fn the_shopping_tools_are_the_reviewed_list() {
    assert_eq!(RecipeMcp::shopping_tool_names().iter().cloned().collect::<BTreeSet<_>>(), set(SHOPPING));
    let all: BTreeSet<String> = RecipeMcp::tool_names().into_iter().collect();
    assert!(set(SHOPPING).is_subset(&all), "tool_names() has every tool, whatever the switch");
}

/// Off: in every mode the shopping tools are not listed, and a call of one, read or write,
/// answers feature_off with feature "shopping" (in read-only mode too: the switch comes first).
#[tokio::test]
async fn http_shopping_off_lists_no_shopping_tool_and_refuses_the_calls() {
    for mode in [McpMode::ReadWrite, McpMode::ReadOnly] {
        let app = routes::app(service(mode, |_| {}));
        let (st, list) = rpc(&app, &[], "tools/list", json!({})).await;
        assert_eq!(st, StatusCode::OK, "{list}");
        let expected = match mode {
            McpMode::ReadOnly => without_switched(READ_ONLY.iter().map(|s| s.to_string()).collect()),
            _ => without_switched(RecipeMcp::tool_names()),
        };
        assert_eq!(names(&list), expected, "{mode:?}");
        for tool in SHOPPING {
            let (st, v) = rpc(&app, &[], "tools/call", json!({"name": tool, "arguments": {}})).await;
            assert_eq!(st, StatusCode::OK, "{tool}: {v}");
            let r = &v["result"];
            assert_eq!((r["isError"].as_bool(), code(&r["structuredContent"])), (Some(true), "feature_off"), "{mode:?} {tool}: {v}");
            assert_eq!(r["structuredContent"]["error"]["feature"], "shopping", "{tool}: {v}");
        }
    }
}

/// The switch is live: flipping it in the settings changes what `/mcp` lists, and what an open
/// server (one session) offers, without a restart.
#[tokio::test]
async fn the_shopping_tools_follow_the_switch_without_a_restart() {
    let live = simmer::service::live::Live::new(service(McpMode::ReadWrite, |_| {}));
    let app = routes::app_live(live.clone());
    let session = RecipeMcp::new(live.current().as_caller(simmer::models::Caller::bearer())).following(live.clone());
    // the meal plan stays off here: its tools are never listed
    let all = without_meal_plan(RecipeMcp::tool_names());
    let (_, list) = rpc(&app, &[], "tools/list", json!({})).await;
    assert_eq!(names(&list), without_switched(RecipeMcp::tool_names()));
    assert_eq!(session.offered().into_iter().collect::<BTreeSet<_>>(), without_switched(RecipeMcp::tool_names()));

    let mut cfg = (*live.cfg()).clone();
    cfg.shopping.enabled = true;
    live.apply(cfg.clone());
    let (_, list) = rpc(&app, &[], "tools/list", json!({})).await;
    assert_eq!(names(&list), all, "switched on: listed");
    assert_eq!(session.offered().into_iter().collect::<BTreeSet<_>>(), all, "the open session follows");

    cfg.shopping.enabled = false;
    live.apply(cfg);
    let (_, list) = rpc(&app, &[], "tools/list", json!({})).await;
    assert_eq!(names(&list), without_switched(RecipeMcp::tool_names()), "switched off again");
    assert!(!session.offered().iter().any(|n| n == "shopping_lists_list"));
    let (_, v) = rpc(&app, &[], "tools/call", json!({"name": "shopping_lists_list", "arguments": {}})).await;
    assert_eq!(code(&v["result"]["structuredContent"]), "feature_off", "{v}");

    // a session that does not follow the settings (stdio) keeps those it was made with
    let fixed = RecipeMcp::new(live.current());
    assert!(!fixed.offered().iter().any(|n| n == "shopping_lists_list"));
}

// ----- the meal plan's switch -------------------------------------------------------------------

#[test]
fn the_meal_plan_tools_are_the_reviewed_list() {
    assert_eq!(RecipeMcp::meal_plan_tool_names().iter().cloned().collect::<BTreeSet<_>>(), set(MEAL_PLAN));
    let all: BTreeSet<String> = RecipeMcp::tool_names().into_iter().collect();
    assert!(set(MEAL_PLAN).is_subset(&all), "tool_names() has every tool, whatever the switch");
}

/// Off: in every mode the meal plan's tools are not listed, and a call of either answers
/// feature_off with feature "meal_plan"; the shopping tools do not depend on it.
#[tokio::test]
async fn http_meal_plan_off_lists_no_meal_plan_tool_and_refuses_the_calls() {
    for mode in [McpMode::ReadWrite, McpMode::ReadOnly] {
        let app = routes::app(service(mode, |c| c.shopping.enabled = true));
        let (st, list) = rpc(&app, &[], "tools/list", json!({})).await;
        assert_eq!(st, StatusCode::OK, "{list}");
        let expected = match mode {
            McpMode::ReadOnly => without_meal_plan(READ_ONLY.iter().map(|s| s.to_string()).collect()),
            _ => without_meal_plan(RecipeMcp::tool_names()),
        };
        assert_eq!(names(&list), expected, "{mode:?}");
        for tool in MEAL_PLAN {
            let (_, v) = rpc(&app, &[], "tools/call", json!({"name": tool, "arguments": {}})).await;
            let r = &v["result"];
            assert_eq!((r["isError"].as_bool(), code(&r["structuredContent"])), (Some(true), "feature_off"), "{mode:?} {tool}: {v}");
            assert_eq!(r["structuredContent"]["error"]["feature"], "meal_plan", "{tool}: {v}");
        }
    }
    // on, without shopping lists: the plan's tools are there, the shopping tools are not
    let app = routes::app(service(McpMode::ReadWrite, |c| c.meal_plan.enabled = true));
    let (_, list) = rpc(&app, &[], "tools/list", json!({})).await;
    assert_eq!(names(&list), without_shopping(RecipeMcp::tool_names()));
    // read-only: only meal_plan_get, and meal_plan_set is refused as a write
    let app = routes::app(service(McpMode::ReadOnly, |c| c.meal_plan.enabled = true));
    let (_, list) = rpc(&app, &[], "tools/list", json!({})).await;
    assert!(names(&list).contains("meal_plan_get") && !names(&list).contains("meal_plan_set"), "{list}");
    let (_, v) = rpc(&app, &[], "tools/call", json!({"name": "meal_plan_set", "arguments": {"remove": []}})).await;
    assert_eq!(code(&v["result"]["structuredContent"]), "mcp_read_only", "{v}");
}

/// The plan's switch is live, like the shopping switch.
#[tokio::test]
async fn the_meal_plan_tools_follow_the_switch_without_a_restart() {
    let live = simmer::service::live::Live::new(service(McpMode::ReadWrite, |_| {}));
    let app = routes::app_live(live.clone());
    let session = RecipeMcp::new(live.current().as_caller(simmer::models::Caller::bearer())).following(live.clone());
    assert!(!session.offered().iter().any(|n| n == "meal_plan_get"));

    let mut cfg = (*live.cfg()).clone();
    cfg.meal_plan.enabled = true;
    live.apply(cfg.clone());
    let (_, list) = rpc(&app, &[], "tools/list", json!({})).await;
    assert_eq!(names(&list), without_shopping(RecipeMcp::tool_names()), "switched on: listed");
    assert!(session.offered().iter().any(|n| n == "meal_plan_set"), "the open session follows");

    cfg.meal_plan.enabled = false;
    live.apply(cfg);
    let (_, list) = rpc(&app, &[], "tools/list", json!({})).await;
    assert_eq!(names(&list), without_switched(RecipeMcp::tool_names()), "switched off again");
    let (_, v) = rpc(&app, &[], "tools/call", json!({"name": "meal_plan_get", "arguments": {}})).await;
    assert_eq!(code(&v["result"]["structuredContent"]), "feature_off", "{v}");
}

// ----- Origin and Host --------------------------------------------------------------------------

#[tokio::test]
async fn origin_is_checked_against_the_public_address() {
    let app = routes::app(service(McpMode::ReadWrite, |c| {
        c.security.public_origin = Some("https://recipes.example".into());
        c.mcp.allowed_origins = vec!["http://localhost:6274".into()];
    }));
    let host = ("host", "recipes.example");
    let ok = |st: StatusCode, v: &Value| st == StatusCode::OK && v["result"]["tools"].is_array();
    // an ordinary MCP client sends no Origin
    let (st, v) = rpc(&app, &[host], "tools/list", json!({})).await;
    assert!(ok(st, &v), "{st} {v}");
    // the server's own address, and an address the administrator listed
    for origin in ["https://recipes.example", "HTTPS://Recipes.Example", "http://localhost:6274"] {
        let (st, v) = rpc(&app, &[host, ("origin", origin)], "tools/list", json!({})).await;
        assert!(ok(st, &v), "{origin}: {st} {v}");
    }
    // a web page of any other site, with the valid token: refused, nothing is run
    for origin in ["https://evil.example", "http://recipes.example", "https://recipes.example:8443", "https://recipes.example.evil.example", "http://localhost:3000", "null", "recipes.example", "not a url"] {
        for (method, params) in [("tools/list", json!({})), ("tools/call", json!({"name": "server_version", "arguments": {}}))] {
            let (st, v) = rpc(&app, &[host, ("origin", origin)], method, params).await;
            assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "origin_not_allowed"), "{origin} {method}: {v}");
        }
    }
    // the token is asked for first: a foreign page without it learns nothing about the mode
    let (st, _) = rpc(&app, &[host, ("origin", "https://evil.example"), ("authorization", "")], "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    // Host: a name that is not this server's (DNS rebinding) is refused for /mcp as for every route
    let (st, v) = rpc(&app, &[("host", "evil.example")], "tools/list", json!({})).await;
    assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "forbidden"), "{v}");
    let (st, _) = rpc(&app, &[("host", "evil.example"), ("origin", "https://recipes.example")], "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn without_a_public_address_the_origin_must_be_the_address_the_request_came_to() {
    let app = routes::app(service(McpMode::ReadOnly, |c| c.mcp.allowed_origins = vec!["https://inspector.example".into()]));
    let ok = |st: StatusCode, v: &Value| st == StatusCode::OK && v["result"]["tools"].is_array();
    let (st, v) = rpc(&app, &[("host", "192.168.1.5:8080")], "tools/list", json!({})).await;
    assert!(ok(st, &v), "no Origin: {st} {v}");
    for (host, origin) in [("192.168.1.5:8080", "http://192.168.1.5:8080"), ("recipes.lan", "https://recipes.lan"), ("Recipes.LAN", "http://recipes.lan"), ("recipes.lan", "https://inspector.example")] {
        let (st, v) = rpc(&app, &[("host", host), ("origin", origin)], "tools/list", json!({})).await;
        assert!(ok(st, &v), "{host} {origin}: {st} {v}");
    }
    for (host, origin) in [("192.168.1.5:8080", "https://evil.example"), ("192.168.1.5:8080", "http://192.168.1.5:9090"), ("192.168.1.5:8080", "http://192.168.1.5"), ("recipes.lan", "null")] {
        let (st, v) = rpc(&app, &[("host", host), ("origin", origin)], "tools/list", json!({})).await;
        assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "origin_not_allowed"), "{host} {origin}: {v}");
    }
}

// ----- the "Connect an AI assistant" answer ------------------------------------------------------

#[tokio::test]
async fn the_connection_answer_carries_the_mode_and_keeps_its_fields() {
    for (mode, text) in [(McpMode::Off, "off"), (McpMode::ReadOnly, "read-only"), (McpMode::ReadWrite, "read-write")] {
        // as an administrator's session (the login gate is not part of this test)
        let app = routes::api_router(service(mode, |c| c.security.public_origin = Some("https://recipes.example".into())))
            .layer(Extension(Actor::User("admin".into())))
            .layer(Extension(CurrentUser { uid: "admin".into(), admin: true }));
        let resp = app.oneshot(Request::builder().uri("/api/mcp/connection").header("host", "recipes.example").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(v, json!({"url": "https://recipes.example/mcp", "token": "test-token", "mode": text, "token_fixed": true, "token_admin": true, "oidc": {"enabled": false, "issuer": null, "shared_token": true}}));
    }
}

// ----- stdio ------------------------------------------------------------------------------------

/// A client on the other end of `simmer mcp-stdio`'s byte stream.
struct Stdio {
    to_server: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    from_server: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    next_id: u64,
}

impl Stdio {
    async fn start(svc: AppService) -> Self {
        let (client, server) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(server);
        tokio::spawn(async move {
            let _ = simmer::mcp::serve_on(svc, sr, sw).await;
        });
        let (cr, cw) = tokio::io::split(client);
        let mut s = Stdio { to_server: cw, from_server: BufReader::new(cr).lines(), next_id: 1 };
        let init = s.call("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}})).await;
        assert_eq!(init["result"]["serverInfo"]["name"], "simmer", "{init}");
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
            let line = tokio::time::timeout(Duration::from_secs(20), self.from_server.next_line()).await.expect("the server answers").unwrap().expect("the stream is open");
            let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            if v["id"] == json!(id) {
                return v;
            }
        }
    }
}

#[tokio::test]
async fn stdio_follows_the_same_mode() {
    // read-write: every tool
    let mut c = Stdio::start(service(McpMode::ReadWrite, switched_on)).await;
    let list = c.call("tools/list", json!({})).await;
    assert_eq!(names(&list), RecipeMcp::tool_names().into_iter().collect::<BTreeSet<_>>());

    // shopping lists and the meal plan off: the same without their tools, which answer feature_off
    let mut c = Stdio::start(service(McpMode::ReadWrite, |_| {})).await;
    let list = c.call("tools/list", json!({})).await;
    assert_eq!(names(&list), without_switched(RecipeMcp::tool_names()));
    let v = c.call("tools/call", json!({"name": "shopping_lists_add_items", "arguments": {"lines": ["milk"]}})).await;
    assert_eq!(code(&v["result"]["structuredContent"]), "feature_off", "{v}");
    let v = c.call("tools/call", json!({"name": "meal_plan_get", "arguments": {}})).await;
    assert_eq!((code(&v["result"]["structuredContent"]), &v["result"]["structuredContent"]["error"]["feature"]), ("feature_off", &json!("meal_plan")), "{v}");

    // read-only: the read-only tools, and a clear refusal for the others
    let mut c = Stdio::start(service(McpMode::ReadOnly, switched_on)).await;
    let list = c.call("tools/list", json!({})).await;
    assert_eq!(names(&list), set(READ_ONLY));
    let v = c.call("tools/call", json!({"name": "server_version", "arguments": {}})).await;
    assert_eq!(v["result"]["structuredContent"]["name"], "simmer", "{v}");
    for tool in ["recipes_create", "recipes_delete", "labels_rename", "images_upload", "recipes_draft", "recipes_draft_variation", "repo_sync", "shopping_lists_add_items", "staples_update"] {
        let v = c.call("tools/call", json!({"name": tool, "arguments": {}})).await;
        assert_eq!((v["result"]["isError"].as_bool(), code(&v["result"]["structuredContent"])), (Some(true), "mcp_read_only"), "{tool}: {v}");
    }

    // off: it does not start
    let (_client, server) = tokio::io::duplex(1024);
    let (sr, sw) = tokio::io::split(server);
    let e = simmer::mcp::serve_on(service(McpMode::Off, |_| {}), sr, sw).await.unwrap_err().to_string();
    assert!(e.contains("MCP is switched off") && e.contains("mcp.mode"), "{e}");
}

#[test]
fn the_stdio_command_refuses_to_start_when_mcp_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_simmer"))
        .arg("mcp-stdio")
        .env_clear()
        .env("SIMMER_DATA_DIR", &data)
        .env("DATABASE_URL", DEAD_DB)
        .env("SIMMER_MCP_MODE", "off")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("MCP is switched off") && err.contains("mcp-stdio"), "{err}");
    assert!(out.stdout.is_empty(), "nothing on stdout: {}", String::from_utf8_lossy(&out.stdout));
    // refused before anything was touched: no data directory, and the database was never asked
    assert!(!data.exists(), "the data directory was not created");
    assert!(!err.contains("database"), "{err}");
}
