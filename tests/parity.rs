//! Parity checks: the routes table, the MCP tool list and docs/MCP.md must agree.
//! No database or git needed (the pool is lazy and never connects).

use std::collections::BTreeSet;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use simmer::config::Config;
use simmer::mcp::RecipeMcp;
use simmer::routes;
use simmer::service::AppService;
use tower::ServiceExt;

fn service() -> AppService {
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(url).unwrap().into();
    AppService::from_parts(pool, Config::for_tests(url))
}

#[test]
fn every_tool_is_in_the_table_and_vice_versa() {
    let tools: BTreeSet<String> = RecipeMcp::tool_names().into_iter().collect();
    // a row may name several tools, separated by ", " (the shopping list's PATCH row)
    let mapped: BTreeSet<String> = routes::table().iter().flat_map(|(e, _)| e.tool.split(", ")).filter(|t| !t.is_empty()).map(|t| t.to_string()).collect();
    let missing_tool: Vec<_> = mapped.difference(&tools).collect();
    let unmapped_tool: Vec<_> = tools.difference(&mapped).collect();
    assert!(missing_tool.is_empty(), "endpoints reference MCP tools that do not exist: {missing_tool:?}");
    assert!(unmapped_tool.is_empty(), "MCP tools without an API endpoint: {unmapped_tool:?}");
    assert!(tools.len() >= 30, "expected the full tool set, got {}", tools.len());
}

/// The table in docs/MCP.md is the output of `simmer parity-table`, between its two marker
/// lines. A route added or reworded without regenerating it fails here.
#[test]
fn the_table_in_the_document_is_current() {
    let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/MCP.md")).unwrap();
    let (start, end) = ("<!-- PARITY:START -->", "<!-- PARITY:END -->");
    let from = doc.find(start).expect("the start marker") + start.len();
    let to = doc.find(end).expect("the end marker");
    assert_eq!(doc[from..to].trim(), routes::parity_markdown().trim(), "docs/MCP.md is stale: replace the table between the markers with the output of `simmer parity-table`");
}

#[tokio::test]
async fn every_table_row_is_really_routed() {
    let app = routes::api_router(service());
    for (e, _) in routes::table() {
        let path = e.path.replace("{id}", "x").replace("{name}", "x");
        let req = Request::builder().method(e.method).uri(&path).body(Body::empty()).unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{} {} is not routed (405)", e.method, e.path);
        assert!(!(status == StatusCode::NOT_FOUND && body.is_empty()), "{} {} is not routed (404)", e.method, e.path);
    }
}
