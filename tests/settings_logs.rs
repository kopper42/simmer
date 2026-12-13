//! Settings, Logs (`GET /api/settings/logs`, src/logbuf.rs): who may read the lines, the
//! filters `after`, `level` and `limit`, bad values, the seqs held when old lines are dropped,
//! and that MCP does not offer it. Never the network, never a database.
//!
//! The buffer is the process-wide one, as in `simmer serve`; the tests of this file share it,
//! so they take turns ([`turn`]) and look only at the lines they put in themselves.

#[path = "common/session.rs"]
mod session;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::logbuf::{self, LogBuffer};
use simmer::routes;
use simmer::service::AppService;
use tower::ServiceExt;
use tracing::Level;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";
const PATH: &str = "/api/settings/logs";

/// One test at a time on the shared buffer.
async fn turn() -> tokio::sync::MutexGuard<'static, ()> {
    static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    TURN.lock().await
}

fn service() -> AppService {
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(200)).connect_lazy(DEAD_DB).unwrap().into();
    AppService::from_parts(pool, Config::for_tests(DEAD_DB))
}

fn admin_app() -> (Router, session::Login) {
    let (svc, login) = session::offline(&service(), "boss", true);
    (routes::app(svc), login)
}

async fn call(app: &Router, uri: &str, headers: &[(&str, String)]) -> (StatusCode, Option<String>, Value) {
    let mut b = Request::builder().method("GET").uri(uri);
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let st = resp.status();
    let cache = resp.headers().get("cache-control").and_then(|v| v.to_str().ok()).map(str::to_string);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (st, cache, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn get(app: &Router, login: &session::Login, query: &str) -> Value {
    let (st, cache, v) = call(app, &format!("{PATH}{query}"), &login.headers()).await;
    assert_eq!(st, StatusCode::OK, "{query}: {v}");
    assert_eq!(cache.as_deref(), Some("no-store"));
    v
}

/// Put lines in; the seq of each.
fn put(buf: &LogBuffer, lines: &[(Level, &str)]) -> Vec<u64> {
    lines.iter().map(|(l, m)| buf.push(chrono::Utc::now(), *l, "simmer::test", m.to_string(), vec![("uid".into(), "anna".into())])).collect()
}

fn seqs(v: &Value) -> Vec<u64> {
    v["entries"].as_array().unwrap().iter().map(|e| e["seq"].as_u64().unwrap()).collect()
}

#[tokio::test]
async fn only_an_administrator_reads_the_lines() {
    let _t = turn().await;
    let buf = logbuf::install();
    let svc = service();

    // nobody logged in: 401, as for the other settings
    let (st, _, v) = call(&routes::app(svc.clone()), PATH, &[]).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "{v}");
    // an ordinary user: 403 forbidden
    let (user_svc, user) = session::offline(&svc, "alex", false);
    let (st, _, v) = call(&routes::app(user_svc), PATH, &user.headers()).await;
    assert_eq!((st, v["error"]["code"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden")), "{v}");
    // the same for the yt-dlp section, which these follow
    let (user_svc, user) = session::offline(&svc, "alex", false);
    let (st, _, _) = call(&routes::app(user_svc), "/api/settings/yt-dlp", &user.headers()).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // the administrator, with the cookie only (a GET needs no CSRF token)
    let s = put(&buf, &[(Level::WARN, "text of the line")]);
    let (app, login) = admin_app();
    let (st, cache, v) = call(&app, &format!("{PATH}?after={}", s[0] - 1), &[("cookie", login.cookie.clone())]).await;
    assert_eq!((st, cache.as_deref()), (StatusCode::OK, Some("no-store")), "{v}");
    assert_eq!(v["capturing"], true);
    assert_eq!(v["capacity"], json!({"lines": 2000, "bytes": 1048576}));
    assert!(v["started_at"].as_str().is_some_and(|t| t.ends_with('Z')), "{v}");
    let e = &v["entries"][0];
    assert_eq!((e["seq"].as_u64(), e["level"].as_str(), e["target"].as_str(), e["message"].as_str()), (Some(s[0]), Some("warn"), Some("simmer::test"), Some("text of the line")));
    assert_eq!(e["fields"], json!({"uid": "anna"}));
    // RFC 3339 with milliseconds, UTC
    let at = e["at"].as_str().unwrap();
    assert!(at.len() == 24 && at.ends_with('Z') && at.as_bytes()[19] == b'.', "{at}");
}

#[tokio::test]
async fn after_level_and_limit() {
    let _t = turn().await;
    let buf = logbuf::install();
    let (app, login) = admin_app();
    let s = put(&buf, &[(Level::ERROR, "e1"), (Level::INFO, "i1"), (Level::WARN, "w1"), (Level::DEBUG, "d1"), (Level::WARN, "w2"), (Level::TRACE, "t1")]);
    let before = s[0] - 1;

    let v = get(&app, &login, &format!("?after={before}")).await;
    assert_eq!(seqs(&v), s);
    assert_eq!(v["last_seq"].as_u64(), Some(s[5]));
    assert!(v["first_seq"].as_u64().unwrap() <= s[0] && v["first_seq"].as_u64().unwrap() >= 1);

    // after: only newer
    assert_eq!(seqs(&get(&app, &login, &format!("?after={}", s[3])).await), s[4..].to_vec());
    assert!(seqs(&get(&app, &login, &format!("?after={}", s[5])).await).is_empty());
    // absent or 0: from the oldest held
    let all = get(&app, &login, "?limit=2000").await;
    assert_eq!(seqs(&all).first().copied(), all["first_seq"].as_u64());
    assert_eq!(seqs(&get(&app, &login, "?after=0&limit=2000").await), seqs(&all));

    // level: that level and more severe
    let warn = get(&app, &login, &format!("?after={before}&level=warn")).await;
    assert_eq!(seqs(&warn), vec![s[0], s[2], s[4]]);
    assert_eq!(seqs(&get(&app, &login, &format!("?after={before}&level=error")).await), vec![s[0]]);
    assert_eq!(seqs(&get(&app, &login, &format!("?after={before}&level=debug")).await), s[..5].to_vec());
    assert_eq!(seqs(&get(&app, &login, &format!("?after={before}&level=trace")).await), s);
    // the seqs held, whatever the filter
    assert_eq!((&warn["first_seq"], &warn["last_seq"]), (&all["first_seq"], &json!(s[5])));

    // limit: the newest that match
    assert_eq!(seqs(&get(&app, &login, &format!("?after={before}&limit=2")).await), vec![s[4], s[5]]);
    assert_eq!(seqs(&get(&app, &login, &format!("?after={before}&level=warn&limit=2")).await), vec![s[2], s[4]]);
    assert_eq!(seqs(&get(&app, &login, &format!("?after={before}&limit=1")).await), vec![s[5]]);
}

#[tokio::test]
async fn the_default_limit_is_1000_newest() {
    let _t = turn().await;
    let buf = logbuf::install();
    let (app, login) = admin_app();
    let lines: Vec<(Level, &str)> = vec![(Level::INFO, "many"); 1200];
    let s = put(&buf, &lines);
    let v = get(&app, &login, &format!("?after={}", s[0] - 1)).await;
    assert_eq!(seqs(&v), s[200..].to_vec());
}

#[tokio::test]
async fn bad_values_are_400() {
    let _t = turn().await;
    logbuf::install();
    let (app, login) = admin_app();
    for q in ["after=-1", "after=x", "after=", "level=WARN", "level=fatal", "level=", "limit=0", "limit=2001", "limit=x", "limit="] {
        let (st, _, v) = call(&app, &format!("{PATH}?{q}"), &login.headers()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{q}: {v}");
        assert_eq!(v["error"]["code"], "bad_request", "{q}: {v}");
        assert!(v["error"]["message"].as_str().is_some_and(|m| !m.is_empty()), "{q}: {v}");
    }
    // the bounds themselves are fine, and other parameters are passed over
    for q in ["limit=1", "limit=2000", "after=0", "level=error&other=1"] {
        let (st, _, v) = call(&app, &format!("{PATH}?{q}"), &login.headers()).await;
        assert_eq!(st, StatusCode::OK, "{q}: {v}");
    }
}

#[tokio::test]
async fn first_seq_moves_when_old_lines_are_dropped() {
    let _t = turn().await;
    let buf = logbuf::install();
    let (app, login) = admin_app();
    let first = put(&buf, &[(Level::INFO, "soon gone")])[0];
    let s = put(&buf, &vec![(Level::INFO, "filler"); 2001]);
    let v = get(&app, &login, "?limit=2000").await;
    assert!(v["first_seq"].as_u64().unwrap() > first, "{}", v["first_seq"]);
    assert_eq!(v["last_seq"].as_u64(), Some(*s.last().unwrap()));
    assert_eq!(seqs(&v).len(), 2000);
    assert_eq!(seqs(&v).first().copied(), v["first_seq"].as_u64());
    // asked for lines after one that was dropped: what is held, and first_seq tells the gap
    let v = get(&app, &login, &format!("?after={first}&limit=2000")).await;
    assert!(v["first_seq"].as_u64().unwrap() > first + 1);
}

#[test]
fn not_exposed_over_mcp() {
    let row = routes::table().into_iter().map(|(e, _)| e).find(|e| e.method == "GET" && e.path == PATH).expect("the route is in the table");
    assert_eq!(row.tool, "", "Settings, Logs is not an MCP tool");
    assert!(row.note.contains("not exposed over MCP"));
    assert!(!routes::parity_markdown().lines().any(|l| l.contains(PATH) && l.contains("logs_")), "no tool in the parity table");
}
