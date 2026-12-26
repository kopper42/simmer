//! Limits on syncs, imports and reads of the repository: a full sync needs the administrator
//! role and runs one at a time, webhook deliveries coalesce, uploads and clones reserve the
//! room they may fill, imports from a git repository are limited per user and in all, every
//! blob read has a cap, and the recipe size check is part of the write itself.
//!
//! The limits are checked by counting runs, places and bytes; the tests that need a database
//! skip when TEST_DATABASE_URL is unset.

mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::export_lane::{ExportLane, Limits};
use simmer::models::{RecipeInput, SyncRequest, WriteOptions};
use simmer::service::{AppService, GitSource, ImportSource, OverCap, SourceRules};
use tower::ServiceExt;

macro_rules! fixture {
    ($files:expr, $tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with($files, $tweak).await {
            Some(f) => (f, guard),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

const SOUP: &str = "---\ntitle: Soup\n---\n\nBoil @water{1%l}.\n";

/// Wait for `cond`, checking often (synchronisation only: nothing is asserted about time).
async fn until(mut cond: impl FnMut() -> bool) {
    for _ in 0..2000 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("the condition was not reached");
}

struct Web {
    app: axum::Router,
    login: session::Login,
}

fn web(svc: &AppService, uid: &str, admin: bool) -> Web {
    let (svc, login) = session::offline(svc, uid, admin);
    Web { app: simmer::routes::app(svc), login }
}

impl Web {
    fn request(&self, method: &str, uri: &str, content_type: &str) -> axum::http::request::Builder {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", content_type);
        for (k, v) in self.login.headers() {
            b = b.header(k, v);
        }
        b
    }

    async fn send(&self, req: Request<Body>) -> (StatusCode, Value) {
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn json(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let req = self.request(method, uri, "application/json").body(Body::from(body.to_string())).unwrap();
        self.send(req).await
    }
}

fn push_payload(after: &str) -> Value {
    json!({"ref": "refs/heads/main", "after": after, "repository": {"full_name": "alex/recipes"}})
}

// ----- S24: webhook deliveries coalesce -------------------------------------------------------------

#[tokio::test]
async fn ten_deliveries_during_one_webhook_sync_cause_exactly_one_more() {
    let (fx, _g) = fixture!(&[("soup.cook", SOUP)], |c| c.repo_full_name = "alex/recipes".into());
    let head = fx.external_commit(&[("stew.cook", Some("---\ntitle: Stew\n---\n\nStir.\n"))], "foreign");
    let before = fx.svc.webhook_sync_runs();
    // the seam: holding the repository lock keeps the webhook's sync from planning
    let held = fx.svc.git.lock().await.unwrap();
    assert_eq!(fx.svc.handle_push_webhook(&push_payload(&head)).await.unwrap(), "accepted: sync started");
    for _ in 0..10 {
        assert_eq!(fx.svc.handle_push_webhook(&push_payload(&head)).await.unwrap(), simmer::service::WEBHOOK_QUEUED);
    }
    until(|| fx.svc.webhook_sync_runs() == before + 1).await;
    drop(held);
    fx.svc.webhook_syncs_idle().await;
    assert_eq!(fx.svc.webhook_sync_runs() - before, 2, "the first run and exactly one more");
    assert_eq!(fx.indexed_head().await.as_deref(), Some(head.as_str()));
    // nothing is left due: a delivery of the indexed commit is ignored, a new push starts a run
    assert_eq!(fx.svc.handle_push_webhook(&push_payload(&head)).await.unwrap(), "ignored: own push or already indexed");
    let next = fx.external_commit(&[("pie.cook", Some("---\ntitle: Pie\n---\n\nBake.\n"))], "foreign");
    assert_eq!(fx.svc.handle_push_webhook(&push_payload(&next)).await.unwrap(), "accepted: sync started");
    fx.svc.webhook_syncs_idle().await;
    assert_eq!(fx.svc.webhook_sync_runs() - before, 3);
}

// ----- S25: a full sync -------------------------------------------------------------------------------

#[tokio::test]
async fn a_full_sync_runs_one_at_a_time() {
    let (fx, _g) = fixture!(&[("soup.cook", SOUP)], |_| {});
    let held = fx.svc.git.lock().await.unwrap();
    let first = {
        let svc = fx.svc.clone();
        tokio::spawn(async move { svc.sync(SyncRequest { full: true }).await })
    };
    until(|| fx.svc.full_sync_running()).await;
    let e = fx.svc.sync(SyncRequest { full: true }).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    assert_eq!(e.to_string(), simmer::service::FULL_SYNC_RUNNING);
    drop(held);
    assert!(first.await.unwrap().unwrap().full);
    assert!(!fx.svc.full_sync_running());
    // once it is done, the next one runs
    assert!(fx.svc.sync(SyncRequest { full: true }).await.unwrap().full);
}

#[tokio::test]
async fn a_full_sync_over_the_web_needs_the_administrator_role() {
    let (fx, _g) = fixture!(&[("soup.cook", SOUP)], |_| {});
    let user = web(&fx.svc, "tester", false);
    let admin = web(&fx.svc, "boss", true);
    let (s, b) = user.json("POST", "/api/sync", json!({"full": true})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["error"]["code"], "forbidden", "{b}");
    // without `full` the modify group is enough
    let (s, b) = user.json("POST", "/api/sync", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["full"], false);
    let (s, b) = admin.json("POST", "/api/sync", json!({"full": true})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["full"], true);
}

// ----- S16 (a): an upload reserves the room it may still fill ------------------------------------------

/// The start of a multipart upload of one file, and its end.
fn multipart_parts(name: &str) -> (String, Vec<u8>, Vec<u8>) {
    let boundary = "simmer-test-boundary-w7".to_string();
    let head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
    let tail = format!("\r\n--{boundary}--\r\n").into_bytes();
    (boundary, head, tail)
}

#[tokio::test]
async fn a_chunked_upload_reserves_the_routes_cap_and_a_second_one_is_refused() {
    const CAP: u64 = 4 * 1024 * 1024;
    let (mut fx, _g) = fixture!(&[("soup.cook", SOUP)], |c| {
        c.security.import_upload_max_bytes = CAP;
        // the staging area holds twice this: 6 MiB, room for one upload of the cap
        c.security.import_unpacked_max_bytes = 3 * 1024 * 1024;
    });
    fx.svc.export_lane = Arc::new(ExportLane::new(Limits { min_free_bytes: 0, ..Limits::default() }));
    let lane = fx.svc.export_lane.clone();
    let user = web(&fx.svc, "tester", false);

    // a body without Content-Length, fed by hand
    let (boundary, head, tail) = multipart_parts("soup.cook");
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(4);
    let body = Body::from_stream(tokio_stream_of(rx));
    let req = user.request("POST", "/api/backup/import", &format!("multipart/form-data; boundary={boundary}")).body(body).unwrap();
    let app = user.app.clone();
    let first = tokio::spawn(async move { app.oneshot(req).await.unwrap() });
    tx.send(Ok(head.clone())).await.unwrap();
    until(|| lane.reserved_bytes() > 0).await;
    assert_eq!(lane.reserved_bytes(), CAP, "the whole cap, before anything is on the disk");

    // a second chunked upload finds no room: 503 with the fixed sentence, nothing reserved for it
    let (b2, h2, t2) = multipart_parts("other.cook");
    let mut whole = h2;
    whole.extend_from_slice(SOUP.as_bytes());
    whole.extend_from_slice(&t2);
    let (tx2, rx2) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(1);
    tx2.send(Ok(whole.clone())).await.unwrap();
    drop(tx2);
    let req = user.request("POST", "/api/backup/import", &format!("multipart/form-data; boundary={b2}")).body(Body::from_stream(tokio_stream_of(rx2))).unwrap();
    let (s, b) = user.send(req).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    assert!(b["error"]["message"].as_str().unwrap().starts_with("there is not enough room on the server for this upload"), "{b}");
    assert_eq!(lane.reserved_bytes(), CAP);
    // a small upload that declares its length reserves only that and fits
    let req = user.request("POST", "/api/backup/import", &format!("multipart/form-data; boundary={b2}")).header("content-length", whole.len()).body(Body::from(whole)).unwrap();
    let (s, b) = user.send(req).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");

    // the first one ends: everything is given back
    tx.send(Ok(SOUP.as_bytes().to_vec())).await.unwrap();
    tx.send(Ok(tail)).await.unwrap();
    drop(tx);
    let resp = first.await.unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    assert_eq!(lane.reserved_bytes(), 0);
}

#[tokio::test]
async fn an_upload_that_fails_gives_its_reservation_back() {
    const CAP: u64 = 64 * 1024;
    let (mut fx, _g) = fixture!(&[("soup.cook", SOUP)], |c| c.security.import_upload_max_bytes = CAP);
    fx.svc.export_lane = Arc::new(ExportLane::new(Limits { min_free_bytes: 0, ..Limits::default() }));
    let lane = fx.svc.export_lane.clone();
    let user = web(&fx.svc, "tester", false);
    let (boundary, mut whole, tail) = multipart_parts("big.cook");
    whole.extend(std::iter::repeat_n(b'x', CAP as usize + 10));
    whole.extend_from_slice(&tail);
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(1);
    tx.send(Ok(whole)).await.unwrap();
    drop(tx);
    let req = user.request("POST", "/api/backup/import", &format!("multipart/form-data; boundary={boundary}")).body(Body::from_stream(tokio_stream_of(rx))).unwrap();
    let (s, b) = user.send(req).await;
    assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE, "{b}");
    assert_eq!(lane.reserved_bytes(), 0);
}

/// The receiving end of a channel as a stream of body chunks.
fn tokio_stream_of(mut rx: tokio::sync::mpsc::Receiver<Result<Vec<u8>, std::io::Error>>) -> impl futures_util::Stream<Item = Result<Vec<u8>, std::io::Error>> {
    futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))
}

// ----- S16 (b): imports from a git repository --------------------------------------------------------------

/// The fixture's own remote as a git source (read with the operator's rules: any local path).
fn own_remote(fx: &Fx) -> ImportSource {
    ImportSource::Git(GitSource { url: format!("file://{}", fx.bare.display()), ..Default::default() })
}

const OPERATOR: SourceRules = SourceRules { allow_private: true, any_path: true };

#[tokio::test]
async fn git_imports_are_one_per_user_and_a_few_in_all() {
    let (mut fx, _g) = fixture!(&[("soup.cook", SOUP)], |_| {});
    fx.svc.export_lane = Arc::new(ExportLane::new(Limits { min_free_bytes: 0, ..Limits::default() }));
    fx.svc.git_imports = Arc::new(simmer::service::GitImports::new(1, 2));
    let imports = fx.svc.git_imports.clone();
    // one of this caller's imports is running: the next one is refused at once
    let mine = imports.enter(&fx.svc.caller.principal).unwrap();
    let e = fx.svc.stage_import_source(own_remote(&fx), OPERATOR).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(e.to_string(), simmer::service::GIT_IMPORT_RUNNING);
    drop(mine);
    // two others run: the server's total is reached, for this caller too
    let a = imports.enter("user:a").unwrap();
    let b = imports.enter("user:b").unwrap();
    let e = fx.svc.stage_import_source(own_remote(&fx), OPERATOR).await.unwrap_err();
    assert_eq!(e.to_string(), simmer::service::GIT_IMPORTS_BUSY);
    drop((a, b));
    // free again: the import runs, and gives its place and its room back
    let staged = fx.svc.stage_import_source(own_remote(&fx), OPERATOR).await.unwrap();
    assert_eq!(imports.running(), 0);
    assert_eq!(fx.svc.export_lane.reserved_bytes(), 0);
    fx.svc.import_staging().remove_async(&staged.id).await;
}

#[tokio::test]
async fn a_clone_needs_room_for_its_size_limit() {
    let (mut fx, _g) = fixture!(&[("soup.cook", SOUP)], |c| c.security.import_unpacked_max_bytes = 3 * 1024 * 1024);
    fx.svc.export_lane = Arc::new(ExportLane::new(Limits { min_free_bytes: 0, ..Limits::default() }));
    // an export (or an upload) holds most of the staging area's 6 MiB
    let staging = fx.svc.import_staging();
    let held = fx.svc.export_lane.reserve_incoming(&staging, 4 * 1024 * 1024).unwrap();
    let e = fx.svc.stage_import_source(own_remote(&fx), OPERATOR).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(e.to_string(), simmer::service::NO_ROOM_FOR_CLONE);
    assert_eq!(fx.svc.git_imports.running(), 0, "the place is given back");
    assert_eq!(fx.svc.export_lane.reserved_bytes(), 4 * 1024 * 1024);
    drop(held);
    let staged = fx.svc.stage_import_source(own_remote(&fx), OPERATOR).await.unwrap();
    fx.svc.import_staging().remove_async(&staged.id).await;
}

// ----- D6: every blob read has a cap -------------------------------------------------------------------

/// `git hash-object -w` of `bytes` in `dir`.
fn store(dir: &std::path::Path, bytes: &[u8]) -> String {
    let p = dir.join(".blob");
    std::fs::write(&p, bytes).unwrap();
    git(dir, &["hash-object", "-w", p.to_str().unwrap()]).trim().to_string()
}

#[tokio::test]
async fn a_blob_over_the_cap_is_never_read_and_the_others_are() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    git(dir, &["init", "-q"]);
    let small = store(dir, b"small text\n");
    let other = store(dir, b"other text\n");
    // above the cap and small enough to be drained; above the cap and larger than a drain
    let medium = store(dir, &vec![b'm'; 5_000]);
    let huge = store(dir, &vec![b'h'; 3 * 1024 * 1024]);
    let shas = vec![medium.clone(), small.clone(), huge.clone(), other.clone()];
    let over = || simmer::service::BLOBS_OVER_CAP.load(std::sync::atomic::Ordering::SeqCst);

    let before = over();
    let got = simmer::service::read_blobs_capped(dir, &shas, 1_000, OverCap::Skip).await.unwrap();
    assert_eq!(over() - before, 2, "both large blobs met the cap");
    assert_eq!(got.len(), 2);
    assert_eq!(got[&small], b"small text\n");
    assert_eq!(got[&other], b"other text\n");

    let e = simmer::service::read_blobs_capped(dir, &shas, 1_000, OverCap::Fail).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(e.to_string(), "a file in the recipe repository is larger than 1000 bytes, the most this server reads of one file; nothing was changed");
    // within the cap everything is read, as before
    let all = simmer::service::read_blobs_capped(dir, &shas, 4 * 1024 * 1024, OverCap::Fail).await.unwrap();
    assert_eq!(all.len(), 4);
    assert_eq!(all[&huge].len(), 3 * 1024 * 1024);
    // a sha that is not there is still an error
    let missing = "0".repeat(40);
    assert!(simmer::service::read_blobs_capped(dir, &[missing], 1_000, OverCap::Skip).await.is_err());
}

// ----- D7: the recipe size check is part of the write -------------------------------------------------

#[tokio::test]
async fn the_service_write_itself_refuses_an_oversized_recipe() {
    let (fx, _g) = fixture!(&[("soup.cook", SOUP)], |c| c.security.max_recipe_bytes = 2_000);
    let big = format!("---\ntitle: Big\n---\n\n{}\n", "Stir @water{1%l}. ".repeat(200));
    let n = fx.commit_count();
    let e = fx.svc.create_recipe_opts(RecipeInput { cook: Some(big.clone()), ..Default::default() }, WriteOptions::default()).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::BAD_REQUEST);
    assert!(e.to_string().ends_with("the limit is 2000 bytes (MAX_RECIPE_BYTES)"), "{e}");
    let rev = fx.remote_blob("soup.cook");
    let opts = WriteOptions { expected_revision: Some(rev), ..Default::default() };
    let e = fx.svc.update_recipe_labelled("soup.cook", RecipeInput { cook: Some(big.clone()), ..Default::default() }, None, false, opts).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::BAD_REQUEST);
    assert!(e.to_string().ends_with("the limit is 2000 bytes (MAX_RECIPE_BYTES)"), "{e}");
    assert_eq!(fx.commit_count(), n, "nothing written");
    // the web answers the same, from the same check
    let user = web(&fx.svc, "tester", false);
    let (s, b) = user.json("POST", "/api/recipes", json!({"cook": big})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(b["error"]["message"].as_str().unwrap().ends_with("the limit is 2000 bytes (MAX_RECIPE_BYTES)"), "{b}");
}

// ----- S25 over MCP: a personal sign-in may not ask for a full sync -------------------------------------

#[tokio::test]
async fn over_mcp_a_signed_in_person_gets_no_full_sync() {
    use common::oidc::MockProvider;
    const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";
    const RESOURCE: &str = "https://simmer.example.org/mcp";
    let p = MockProvider::start().await;
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(DEAD_DB).unwrap().into();
    let mut cfg = simmer::config::Config::for_tests(DEAD_DB);
    cfg.mcp_oidc = p.settings(RESOURCE);
    let app = simmer::routes::app(AppService::from_parts(pool, cfg));
    let call = |token: String, full: bool| {
        let app = app.clone();
        async move {
            let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "repo_sync", "arguments": { "full": full } } });
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .header("host", "simmer.example.org")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(body.to_string()))
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let text = String::from_utf8_lossy(&resp.into_body().collect().await.unwrap().to_bytes()).to_string();
            let json_text = if text.trim_start().starts_with('{') { text } else { text.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim).find(|l| l.starts_with('{')).unwrap_or_default().to_string() };
            let v: Value = serde_json::from_str(&json_text).unwrap_or(Value::Null);
            v["result"].clone()
        }
    };
    let r = call(p.token(json!({})), true).await;
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(r["structuredContent"]["error"]["code"], "forbidden", "{r}");
    assert!(r["structuredContent"]["error"]["message"].as_str().unwrap().starts_with("a full sync is for administrators"), "{r}");
    // the same person without `full`, and the shared token with it, get past the rule (and
    // then meet the database this test does not have)
    for (token, full) in [(p.token(json!({})), false), ("test-token".to_string(), true)] {
        let r = call(token, full).await;
        assert_ne!(r["structuredContent"]["error"]["code"], "forbidden", "{r}");
    }
}
