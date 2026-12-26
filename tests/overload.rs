//! Overload behaviour (src/overload.rs): the request timeout and its list of long routes, the
//! limits on requests in flight (with a part for requests without a session), the webhook's
//! body handling and the body limit of `/mcp`.
//!
//! No Postgres is needed: the pool is lazy and points at a closed port; logins go to an
//! in-memory directory. No test waits real seconds: the limits are injected small.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use axum::{middleware, Router};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::auth::{AuthState, MemEpochStore};
use simmer::config::Config;
use simmer::features::McpMode;
use simmer::ldap::fake::FakeDirectory;
use simmer::ldap::AuthzPolicy;
use simmer::overload::{self, Limits};
use simmer::routes;
use simmer::service::live::Live;
use simmer::service::AppService;
use tower::ServiceExt;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";
const TOKEN: &str = "a-shared-mcp-token-for-the-overload-tests-0123456789";

fn service(edit: impl FnOnce(&mut Config)) -> (AppService, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(DEAD_DB).unwrap().into();
    let mut cfg = Config::for_tests(DEAD_DB);
    cfg.repo_dir = tmp.path().join("repo");
    cfg.data_dir = tmp.path().join("data");
    cfg.mcp_token = Some(TOKEN.into());
    cfg.mcp.mode = McpMode::ReadWrite;
    edit(&mut cfg);
    let mut svc = AppService::from_parts(pool, cfg);
    let dir = Arc::new(FakeDirectory::new());
    dir.add_user("alice", "pw");
    svc.auth = Arc::new(AuthState::with_parts(AuthzPolicy::default(), 900, dir, Arc::new(MemEpochStore::new(7))));
    (svc, tmp)
}

struct Resp {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Value,
}

fn request(method: &str, uri: &str, headers: &[(&str, &str)], body: Body) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let mut req = b.body(body).unwrap();
    req.extensions_mut().insert(ConnectInfo("192.168.1.20:50000".parse::<SocketAddr>().unwrap()));
    req
}

async fn send_req(app: &Router, req: Request<Body>) -> Resp {
    let resp = tokio::time::timeout(Duration::from_secs(20), app.clone().oneshot(req)).await.expect("no answer").unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    Resp { status, headers, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null) }
}

async fn send(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)]) -> Resp {
    send_req(app, request(method, uri, headers, Body::empty())).await
}

fn code(r: &Resp) -> &str {
    r.body["error"]["code"].as_str().unwrap_or("")
}

async fn login(app: &Router) -> String {
    let body = json!({ "uid": "alice", "password": "pw" }).to_string();
    let r = send_req(app, request("POST", "/api/login", &[("content-type", "application/json")], Body::from(body))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    r.headers.get("set-cookie").unwrap().to_str().unwrap().split(';').next().unwrap().to_string()
}

fn mcp_list(headers: &[(&str, &str)]) -> Request<Body> {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }).to_string();
    let mut h = vec![("content-type", "application/json"), ("accept", "application/json, text/event-stream"), ("host", "localhost")];
    h.extend_from_slice(headers);
    request("POST", "/mcp", &h, Body::from(body))
}

// ----- the request timeout -------------------------------------------------------------------

fn method_paths() -> Vec<(String, String, String)> {
    routes::table().into_iter().map(|(e, _)| (e.method.to_string(), e.path.to_string(), format!("{} {}", e.ui_action, e.note).to_lowercase())).collect()
}

/// Every route of the long list is a route of the table; and a route whose documentation
/// sounds long (the AI, imports, exports, syncs, streams, waits, tests of other services) is
/// either on the long list or named below as ordinary on purpose. A new long route is thus
/// either put on the list or named here; it cannot be forgotten without a test failing.
#[test]
fn the_long_routes_are_routes_of_the_table_and_none_is_forgotten() {
    let table = method_paths();
    for (m, p) in overload::LONG_ROUTES {
        assert!(table.iter().any(|(tm, tp, _)| tm == m && tp == p), "{m} {p} is on the long list but not a route of the table");
        assert_eq!(overload::request_timeout(m, p), None);
    }
    // ordinary on purpose although their documentation speaks of such things
    const ORDINARY: &[(&str, &str)] = &[
        // reads and small changes that only mention the AI, a sync or an export
        ("GET", "/api/me"),
        ("GET", "/api/ai/status"),
        ("GET", "/api/sync/status"),
        ("GET", "/api/settings"),
        ("GET", "/api/settings/yt-dlp"),
        ("GET", "/api/settings/logs"),
        ("GET", "/api/backup/import/{id}/progress"),
        ("GET", "/api/backup/import/{id}/recipes/{index}"),
        ("DELETE", "/api/backup/import/{id}"),
        ("DELETE", "/api/images/generate/{job}"),
        ("GET", "/api/shopping/destination"),
        ("PUT", "/api/shopping/lists/{list}/destination"),
        ("DELETE", "/api/shopping/lists/{list}/destination"),
        ("GET", "/api/shopping/lists/{list}/changes"),
        ("GET", "/api/meal-plan/changes"),
        ("GET", "/api/meal-plan"),
        ("PATCH", "/api/meal-plan/entries/{id}"),
        ("POST", "/api/meal-plan/batch"),
        ("POST", "/api/webhooks/forgejo"),
        ("GET", "/api/operations/{id}"),
        ("PUT", "/api/recipes/{id}"),
        ("POST", "/api/recipes"),
        ("POST", "/api/shopping/lists/{list}/items"),
        ("POST", "/api/shopping/lists/{list}/preview"),
        ("POST", "/api/shopping/lists/{list}/recipes"),
        ("PATCH", "/api/shopping/items/{item}"),
        ("POST", "/api/shopping/items/{item}/answer"),
        ("PUT", "/api/shopping/foods/{name}/aisle"),
        ("GET", "/api/shopping/lists/{list}/text"),
        ("GET", "/api/recipes/{id}/cook"),
        ("GET", "/api/recipes/{id}"),
        ("GET", "/api/recipes/draft"),
        ("GET", "/api/recipes"),
        ("POST", "/api/recipes/preview"),
        ("GET", "/api/mcp/connection"),
        ("POST", "/api/mcp/token"),
        ("POST", "/api/mcp/token/replace"),
        ("GET", "/api/mcp/oidc/recent"),
        ("GET", "/api/version"),
        ("GET", "/sw.js"),
        ("GET", "/"),
        ("GET", "/api/setup/state"),
        ("POST", "/api/setup/finish"),
        ("POST", "/api/setup/test/database"),
        ("POST", "/api/setup/test/store"),
        ("POST", "/api/setup/test/ai"),
        ("POST", "/api/setup/test/ldap"),
        ("GET", "/api/admin/densities"),
        ("PUT", "/api/admin/densities/{name}"),
        ("DELETE", "/api/admin/densities/{name}"),
        ("GET", "/.well-known/oauth-protected-resource/mcp"),
        ("GET", "/.well-known/oauth-protected-resource"),
        ("PUT", "/api/tag-groups"),
        ("GET", "/api/tags"),
        ("GET", "/api/categories"),
    ];
    const SOUNDS_LONG: &[&str] =
        &[" ai ", "ai model", "the model", "import", "export", "sync", "stream", "wait=", "minute", "yt-dlp", "destination", "test the", "tries "];
    let mut forgotten = vec![];
    for (m, p, doc) in &table {
        let doc = format!(" {doc} ");
        if overload::request_timeout(m, p).is_some() && SOUNDS_LONG.iter().any(|w| doc.contains(w)) && !ORDINARY.iter().any(|(om, op)| om == m && op == p) {
            forgotten.push(format!("(\"{m}\", \"{p}\")"));
        }
    }
    assert!(forgotten.is_empty(), "routes that sound long: put them on overload::LONG_ROUTES or on ORDINARY here:\n{}", forgotten.join(",\n"));
    // the ordinary list names routes of the table, too
    for (m, p) in ORDINARY {
        assert!(table.iter().any(|(tm, tp, _)| tm == m && tp == p), "{m} {p} is not a route of the table");
        assert_eq!(overload::request_timeout(m, p), Some(overload::REQUEST_TIMEOUT));
    }
}

fn timed(limit: Duration, router: Router) -> Router {
    router.layer(middleware::from_fn_with_state(limit, overload::cut_off))
}

#[tokio::test]
async fn a_slow_read_is_cut_off_and_a_route_without_a_timeout_is_not() {
    assert_eq!(overload::request_timeout("GET", "/api/recipes"), Some(overload::REQUEST_TIMEOUT));
    assert_eq!(overload::request_timeout("POST", "/api/recipes/draft"), None);
    let slow = || async {
        tokio::time::sleep(Duration::from_secs(30)).await;
        "late"
    };
    // as table_router does it: the layer for an ordinary route, none for a long one
    let app = Router::new().merge(timed(Duration::from_millis(50), Router::new().route("/ordinary", get(slow)))).route(
        "/long",
        get(|| async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            "done"
        }),
    );
    let started = Instant::now();
    let r = send(&app, "GET", "/ordinary", &[]).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(code(&r), "timed_out", "{}", r.body);
    assert!(r.headers.contains_key("retry-after"));
    assert!(started.elapsed() < Duration::from_secs(5));
    let r = send_req(&app, request("GET", "/long", &[], Body::empty())).await;
    assert_eq!(r.status, StatusCode::OK);
}

#[tokio::test]
async fn a_slow_change_is_answered_but_runs_to_its_end() {
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let app = timed(
        Duration::from_millis(50),
        Router::new().route(
            "/change",
            post(move || {
                let flag = flag.clone();
                async move {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    flag.store(true, Ordering::SeqCst);
                    "saved"
                }
            }),
        ),
    );
    let r = send(&app, "POST", "/change", &[]).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(code(&r), "timed_out");
    assert!(r.body["error"]["message"].as_str().unwrap().contains("may still be saved"), "{}", r.body);
    assert!(!done.load(Ordering::SeqCst));
    // the change was not dropped with the answer
    tokio::time::timeout(Duration::from_secs(5), async {
        while !done.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the change ran to its end");
}

// ----- requests in flight --------------------------------------------------------------------

struct Full {
    app: Router,
    total: Arc<tokio::sync::Semaphore>,
    anonymous: Arc<tokio::sync::Semaphore>,
    _tmp: tempfile::TempDir,
}

fn limited(total: usize, anonymous: usize) -> Full {
    let (svc, tmp) = service(|_| {});
    let limits = Limits::new(total, anonymous, Duration::from_millis(200));
    let (t, a) = (limits.total.clone(), limits.anonymous.clone());
    Full { app: routes::app_live_with(Live::new(svc), limits), total: t, anonymous: a, _tmp: tmp }
}

#[tokio::test]
async fn with_the_anonymous_part_full_only_requests_without_a_session_are_refused() {
    let f = limited(8, 3);
    let cookie = login(&f.app).await;
    assert_eq!((f.total.available_permits(), f.anonymous.available_permits()), (8, 3), "slots are given back");
    let held = f.anonymous.clone().try_acquire_many_owned(3).unwrap();

    let started = Instant::now();
    let r = send(&f.app, "GET", "/api/me", &[]).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE, "{}", r.body);
    assert_eq!(code(&r), "overloaded");
    assert_eq!(r.headers.get("retry-after").unwrap(), "2");
    assert!(started.elapsed() < Duration::from_secs(1), "refused at once, not queued");

    // a session is served
    let r = send(&f.app, "GET", "/api/me", &[("cookie", &cookie)]).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.body["uid"], "alice");
    // so is the shared token at /mcp
    let r = send_req(&f.app, mcp_list(&[("authorization", &format!("Bearer {TOKEN}"))])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    // a wrong token is anonymous
    let r = send_req(&f.app, mcp_list(&[("authorization", "Bearer wrong")])).await;
    assert_eq!(code(&r), "overloaded");
    // a forged cookie is anonymous
    let r = send(&f.app, "GET", "/api/me", &[("cookie", "simmer_session=eyJ1aWQiOiJhbGljZSJ9.bad")]).await;
    assert_eq!(code(&r), "overloaded");
    // the health checks answer
    assert_eq!(send(&f.app, "GET", "/health", &[]).await.status, StatusCode::OK);
    let r = send(&f.app, "GET", "/ready", &[]).await;
    assert_ne!(code(&r), "overloaded", "{}", r.body);
    assert!(r.body.get("ready").is_some() || r.body.get("checks").is_some(), "{}", r.body);

    drop(held);
    assert_eq!(send(&f.app, "GET", "/api/me", &[]).await.status, StatusCode::OK);
    assert_eq!((f.total.available_permits(), f.anonymous.available_permits()), (8, 3));
}

#[tokio::test]
async fn with_every_slot_taken_a_session_is_refused_too_but_health_answers() {
    let f = limited(4, 2);
    let cookie = login(&f.app).await;
    let held = f.total.clone().try_acquire_many_owned(4).unwrap();
    let r = send(&f.app, "GET", "/api/me", &[("cookie", &cookie)]).await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(code(&r), "overloaded");
    assert_eq!(r.headers.get("retry-after").unwrap(), "2");
    assert_eq!(send(&f.app, "GET", "/health", &[]).await.status, StatusCode::OK);
    assert_ne!(code(&send(&f.app, "GET", "/ready", &[]).await), "overloaded");
    drop(held);
    assert_eq!(send(&f.app, "GET", "/api/me", &[("cookie", &cookie)]).await.status, StatusCode::OK);
}

/// A streamed body keeps its slots until it ends, or for the hold time at most.
#[tokio::test]
async fn a_streamed_answer_keeps_its_slots_for_a_limited_time() {
    let (svc, _tmp) = service(|_| {});
    let limits = Limits::new(4, 2, Duration::from_millis(300));
    let (total, anonymous) = (limits.total.clone(), limits.anonymous.clone());
    let admission = overload::Admission { limits: Arc::new(limits), live: Live::new(svc) };
    let app = Router::new()
        .route(
            "/stream",
            get(|| async {
                // a body that never ends
                Body::from_stream(futures_util::stream::pending::<Result<axum::body::Bytes, std::io::Error>>())
            }),
        )
        .route("/small", get(|| async { "in memory" }))
        .layer(middleware::from_fn_with_state(admission, overload::admit));

    let small = app.clone().oneshot(request("GET", "/small", &[], Body::empty())).await.unwrap();
    assert_eq!((total.available_permits(), anonymous.available_permits()), (4, 2), "an answer in memory gives its slots back with the head");
    drop(small);

    let resp = app.clone().oneshot(request("GET", "/stream", &[], Body::empty())).await.unwrap();
    assert_eq!((total.available_permits(), anonymous.available_permits()), (3, 1), "the stream holds them");
    tokio::time::timeout(Duration::from_secs(5), async {
        while total.available_permits() < 4 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("given back after the hold time although the body is still open");
    assert_eq!(anonymous.available_permits(), 2);
    drop(resp);

    // a body dropped early gives them back at once
    let resp = app.clone().oneshot(request("GET", "/stream", &[], Body::empty())).await.unwrap();
    assert_eq!(total.available_permits(), 3);
    drop(resp);
    assert_eq!(total.available_permits(), 4);
}

// ----- the webhook ---------------------------------------------------------------------------

/// A body that sends one chunk and then nothing more, ever.
fn endless_body() -> Body {
    use futures_util::StreamExt;
    let first = futures_util::stream::iter([Ok::<_, std::io::Error>(axum::body::Bytes::from(vec![b'{'; 1024]))]);
    Body::from_stream(first.chain(futures_util::stream::pending()))
}

#[tokio::test]
async fn the_webhook_without_a_secret_refuses_before_reading_the_body() {
    let (svc, _tmp) = service(|c| c.webhook_secret = None);
    let app = routes::app(svc);
    let req = request("POST", "/api/webhooks/forgejo", &[("content-type", "application/json"), ("x-forgejo-signature", "00ff")], endless_body());
    // the body never ends: an answer proves it was not read to its end
    let r = send_req(&app, req).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
}

#[tokio::test]
async fn the_webhook_with_a_secret_takes_at_most_one_mib() {
    let (svc, _tmp) = service(|_| {});
    let app = routes::app(svc);
    let sig = [("content-type", "application/json"), ("x-forgejo-signature", "00ff")];
    // declared too large: refused before reading
    let mut h = sig.to_vec();
    let len = (overload::WEBHOOK_BODY_LIMIT + 1).to_string();
    h.push(("content-length", &len));
    let r = send_req(&app, request("POST", "/api/webhooks/forgejo", &h, endless_body())).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    // sent without a length, and too large
    let r = send_req(&app, request("POST", "/api/webhooks/forgejo", &sig, Body::from(vec![b' '; overload::WEBHOOK_BODY_LIMIT + 1]))).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert_eq!(code(&r), "payload_too_large");
    // within the limit, the signature decides as before
    let r = send_req(&app, request("POST", "/api/webhooks/forgejo", &sig, Body::from("{}"))).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{}", r.body);
    // no signature header: refused before the body
    let r = send_req(&app, request("POST", "/api/webhooks/forgejo", &[("content-type", "application/json")], endless_body())).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}

// ----- /mcp ----------------------------------------------------------------------------------

#[tokio::test]
async fn mcp_refuses_a_body_over_its_limit_and_serves_a_normal_call() {
    let (svc, _tmp) = service(|_| {});
    let limit = overload::mcp_body_limit(&svc.cfg);
    assert!(limit >= svc.cfg.drafts.body_limit() && limit >= svc.cfg.images.upload_body_limit(), "a draft with pictures and an upload fit");
    let app = routes::app(svc);
    let auth = format!("Bearer {TOKEN}");
    // a normal call
    let r = send_req(&app, mcp_list(&[("authorization", &auth)])).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.body["result"]["tools"].as_array().is_some_and(|t| !t.is_empty()), "{}", r.body);
    // declared over the limit: nothing is read
    let len = (limit + 1).to_string();
    let h = [("content-type", "application/json"), ("accept", "application/json, text/event-stream"), ("host", "localhost"), ("authorization", auth.as_str()), ("content-length", len.as_str())];
    let r = send_req(&app, request("POST", "/mcp", &h, endless_body())).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    // sent without a length, over the limit
    let h = [("content-type", "application/json"), ("accept", "application/json, text/event-stream"), ("host", "localhost"), ("authorization", auth.as_str())];
    let r = send_req(&app, request("POST", "/mcp", &h, Body::from(vec![b' '; limit + 1]))).await;
    assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE, "{}", r.body);
    assert_eq!(code(&r), "payload_too_large");
    // without the token the body is not read at all
    let h = [("content-type", "application/json"), ("accept", "application/json, text/event-stream"), ("host", "localhost")];
    let r = send_req(&app, request("POST", "/mcp", &h, endless_body())).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
}
