//! The limits on the search text (finding S4 of the security review of 2026-12-21; src/db/fts.rs,
//! "Limits"): search is open to anonymous visitors, so a text longer than
//! `fts::MAX_QUERY_CHARS` characters, or with more than `MAX_TERMS` terms or more than
//! `MAX_ALTERNATIVES` alternatives, is refused with a 400 that names the limit, on every entry
//! (the recipe list, the facets, the MCP tool `recipes_search`), on both backends
//! (`TEST_DATABASE_URL`; skipped when it is unset). A text at each limit is answered.
//!
//! Also: a search made of negation-only alternatives answers a correct result (SQLite answered
//! more than 1,000 of them with "Expression tree is too large", a 500).

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::db;
use simmer::models::ListQuery;
use tower::ServiceExt;

use common::{Fx, DB_LOCK};

// the limits of src/db/fts.rs, written out: a change there must be a change here too
const MAX_QUERY_CHARS: usize = 256;
const MAX_TERMS: usize = 32;
const MAX_ALTERNATIVES: usize = 8;

const FILES: &[(&str, &str)] = &[
    ("soup.cook", "---\ntitle: Tomato Soup\n---\n\nSimmer @tomatoes{4} with @basil{1%bunch}.\n"),
    ("stew.cook", "---\ntitle: Beef Stew\n---\n\nBrown @beef{500%g}, add @carrots{3}.\n"),
    ("salad.cook", "---\ntitle: Green Salad\n---\n\nToss @lettuce{1} with @basil{4%leaves}.\n"),
];

/// Percent-encode everything but letters and digits.
fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let resp = app.clone().oneshot(Request::builder().method("GET").uri(uri).body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// `n` distinct words that are not stop words and match nothing: `w001 w002 ..`.
fn words(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("w{i:03}")).collect()
}

/// The texts at each limit (answered) and one past it (refused), with a word the 400 must name.
fn cases() -> Vec<(String, String, &'static str)> {
    let neg = |n: usize| words(n).iter().map(|w| format!("-{w}")).collect::<Vec<_>>().join(" or ");
    vec![
        ("a".repeat(MAX_QUERY_CHARS), "a".repeat(MAX_QUERY_CHARS + 1), "256 characters"),
        // characters, not bytes
        ("é".repeat(MAX_QUERY_CHARS), "é".repeat(MAX_QUERY_CHARS + 1), "256 characters"),
        (words(MAX_TERMS).join(" "), words(MAX_TERMS + 1).join(" "), "32"),
        (words(MAX_ALTERNATIVES).join(" or "), words(MAX_ALTERNATIVES + 1).join(" or "), "8"),
        (neg(MAX_ALTERNATIVES), neg(MAX_ALTERNATIVES + 1), "8"),
    ]
}

macro_rules! fx {
    () => {{
        let g = DB_LOCK.lock().await;
        let Some(fx) = Fx::new(FILES).await else {
            eprintln!("TEST_DATABASE_URL not set; skipping");
            return;
        };
        (g, fx)
    }};
}

#[tokio::test]
async fn a_search_over_a_limit_is_refused_through_the_http_routes() {
    let (_g, fx) = fx!();
    let app = common::app(&fx.svc);
    for (at, over, names) in cases() {
        if !names.contains("characters") {
            assert!(over.chars().count() <= MAX_QUERY_CHARS, "{over:?} must be refused for another limit than its length");
        }
        for route in ["/api/recipes", "/api/facets"] {
            let (status, v) = get(&app, &format!("{route}?q={}", enc(&at))).await;
            assert_eq!(status, StatusCode::OK, "{route} {at:?}: {v}");
            let (status, v) = get(&app, &format!("{route}?q={}", enc(&over))).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{route} {over:?}: {v}");
            assert_eq!(v["error"]["code"], "bad_request", "{v}");
            let msg = v["error"]["message"].as_str().unwrap_or_default();
            assert!(msg.contains(names), "{route}: {msg:?} names {names:?}");
        }
    }
    // a pasted text of thousands of distinct words (the review used 16,000 in 64 KB; a URI
    // holds less once encoded)
    let pasted = words(6_000).join(" ");
    let (status, _) = get(&app, &format!("/api/recipes?q={}", enc(&pasted))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // more than 1,000 negation-only alternatives: a 500 before, now refused
    let many = words(1_001).iter().map(|w| format!("-{w}")).collect::<Vec<_>>().join(" or ");
    let (status, v) = get(&app, &format!("/api/recipes?q={}", enc(&many))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    // white space around the text does not count, nor do repeats of a term
    let padded = format!("   {}   ", words(MAX_TERMS).join(" "));
    assert_eq!(get(&app, &format!("/api/recipes?q={}", enc(&padded))).await.0, StatusCode::OK);
}

#[tokio::test]
async fn a_search_over_a_limit_is_refused_through_mcp() {
    let (_g, fx) = fx!();
    let app = common::app(&fx.svc);
    for (at, over, names) in cases() {
        let (is_error, v) = common::mcp(&app, "recipes_search", json!({ "q": at })).await;
        assert!(!is_error, "{at:?}: {v}");
        let (is_error, v) = common::mcp(&app, "recipes_search", json!({ "q": over })).await;
        assert!(is_error, "{over:?}: {v}");
        assert_eq!(v["error"]["code"], "bad_request", "{v}");
        assert!(v.to_string().contains(names), "{v}");
    }
}

#[tokio::test]
async fn a_repeated_term_is_searched_once_and_does_not_count_twice() {
    let (_g, fx) = fx!();
    // 33 words but only 32 distinct ones: within the limit, and the same result as once
    let mut ws = words(MAX_TERMS - 1);
    ws.push("basil".into());
    ws.push("basil".into());
    let text = ws[MAX_TERMS - 1..].join(" ");
    let q = |t: &str| ListQuery { q: Some(t.to_string()), ..Default::default() };
    let twice = db::list_recipes(&fx.svc.pool, &q(&text)).await.unwrap();
    let once = db::list_recipes(&fx.svc.pool, &q("basil")).await.unwrap();
    assert_eq!(twice.total, 2);
    assert_eq!(twice.total, once.total);
    assert!(db::list_recipes(&fx.svc.pool, &q(&ws.join(" "))).await.is_ok(), "33 words, 32 terms");
}

/// The recipes (file stems) a search finds, sorted; the facets must count the same.
async fn found(fx: &Fx, text: &str) -> Vec<String> {
    let q = ListQuery { q: Some(text.to_string()), ..Default::default() };
    let list = db::list_recipes(&fx.svc.pool, &q).await.unwrap_or_else(|e| panic!("{text:?}: {e}"));
    let facets: Value = serde_json::to_value(fx.svc.facets(q).await.unwrap()).unwrap();
    assert_eq!(facets["total"], json!(list.total), "facets of {text:?}");
    let mut v: Vec<String> = list.recipes.into_iter().map(|r| r.path.trim_end_matches(".cook").to_string()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn negation_only_alternatives_answer_a_correct_result() {
    let (_g, fx) = fx!();
    let none: Vec<String> = vec![];
    assert_eq!(found(&fx, "-basil").await, ["stew"]);
    // a recipe is found when it lacks any one of the words
    assert_eq!(found(&fx, "-basil or -tomatoes").await, ["salad", "stew"]);
    assert_eq!(found(&fx, "-basil -beef").await, none);
    // the largest allowed: every alternative leaves out a word one recipe has, or none
    let mut alts: Vec<String> = vec!["-basil".into(), "-beef".into()];
    alts.extend(words(MAX_ALTERNATIVES - 2).iter().map(|w| format!("-{w} -basil -beef")));
    assert_eq!(alts.len(), MAX_ALTERNATIVES);
    assert_eq!(found(&fx, &alts.join(" or ")).await, ["salad", "soup", "stew"]);
    let tight: Vec<String> = (0..MAX_ALTERNATIVES).map(|i| format!("-basil -beef -w{i:03}")).collect();
    assert_eq!(found(&fx, &tight.join(" or ")).await, none);
}
