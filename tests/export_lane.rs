//! The export lane (src/export_lane.rs, docs/BACKUP.md "Limits of the export"): every export
//! route takes a slot (anonymous requests at most a few), is refused at once with 503 and
//! `Retry-After` when none is free, reserves the bytes of its temporary file, and is ended
//! by a producer task when the client stops reading (idle timeout), reads too slowly
//! (deadline) or goes away. Also the cap of a selection export (S9b).
//!
//! The timeouts are set in milliseconds through `Limits`; the downloads go through a real
//! listener on 127.0.0.1 so a client can really stop reading.

mod common;

use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use simmer::export_lane::{ExportLane, Limits};
use simmer::service::AppService;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

// ----- fixtures ---------------------------------------------------------------------------------

/// A "picture" of bytes that do not compress (xorshift), so the archive is as large as its
/// pictures. It starts like a JPEG, which is all the index checks.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    let mut out = Vec::with_capacity(len + 8);
    out.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0]);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

fn picture_path(bytes: &[u8]) -> String {
    let hash = hex::encode(Sha256::digest(bytes));
    format!("images/{}/{hash}.jpg", &hash[..2])
}

fn id_of(n: usize) -> String {
    format!("{:08x}-0000-4000-8000-{:012x}", n, n)
}

/// `recipes` small recipes; the first `pictures` of them use a picture of `picture_bytes`
/// bytes of noise each.
fn collection(recipes: usize, pictures: usize, picture_bytes: usize) -> Vec<(String, Vec<u8>)> {
    let mut files = vec![];
    for n in 0..recipes {
        let image = if n < pictures {
            let bytes = noise(picture_bytes, 2 * n as u64 + 7);
            let path = picture_path(&bytes);
            files.push((path.clone(), bytes));
            format!("image: {path}\n")
        } else {
            String::new()
        };
        let text = format!("---\nid: {}\ntitle: Dish {n}\n{image}---\n\nStir @water{{{n}%ml}} for ~{{{n}%minutes}}.\n", id_of(n));
        files.push((format!("dish-{n:04}.cook"), text.into_bytes()));
    }
    files
}

/// Small timeouts for the tests; the rest as in production unless changed.
fn quick() -> Limits {
    Limits { idle: Duration::from_millis(300), deadline: Duration::from_secs(20), retry_after_secs: 7, ..Limits::default() }
}

macro_rules! fixture_of {
    ($files:expr, $limits:expr) => {
        fixture_of!($files, $limits, |_| {})
    };
    ($files:expr, $limits:expr, $tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        let files: Vec<(String, Vec<u8>)> = $files;
        let refs: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (p.as_str(), b.as_slice())).collect();
        match Fx::with(&refs, $tweak).await {
            Some(mut f) => {
                f.svc.export_lane = Arc::new(ExportLane::new($limits));
                (f, guard)
            }
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

fn lane(svc: &AppService) -> Arc<ExportLane> {
    svc.export_lane.clone()
}

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("a valid zip archive");
    let mut v: Vec<String> = z.file_names().map(|n| n.unwrap().to_string()).collect();
    v.sort();
    v
}

/// Every entry of a zip with its bytes, sorted by name.
fn zip_entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("a valid zip archive");
    let mut v = vec![];
    for i in 0..z.len() {
        let mut e = z.by_index(i).unwrap();
        let mut b = vec![];
        e.read_to_end(&mut b).unwrap();
        v.push((e.name().unwrap().to_string(), b));
    }
    v.sort();
    v
}

/// Wait (at most `within`) until every slot is free and no byte is reserved.
async fn all_back(lane: &ExportLane, within: Duration) -> Option<Duration> {
    let start = Instant::now();
    let l = lane.limits();
    let full = (l.max_exports, l.max_anonymous.min(l.max_exports));
    while start.elapsed() < within {
        if lane.free_slots() == full && lane.reserved_bytes() == 0 {
            return Some(start.elapsed());
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    None
}

// ----- a real listener and a client that can stop reading --------------------------------------

async fn serve(svc: AppService) -> SocketAddr {
    let app = simmer::routes::app(svc);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap();
    });
    addr
}

/// A connection whose response head has been read.
struct Download {
    stream: tokio::net::TcpStream,
    status: u16,
    length: Option<u64>,
    /// Body bytes read together with the head.
    body: Vec<u8>,
}

/// The receive buffer of a client that is to stall: small, so the server's buffers fill.
const STALLING_RCVBUF: u32 = 4096;
/// The receive buffer of a client that reads steadily: far above loopback's MSS of 64 KiB, so
/// the window keeps opening (a buffer below the MSS opens it only now and then), and fixed, so
/// the kernel does not grow it to megabytes.
const STEADY_RCVBUF: u32 = 1024 * 1024;

async fn start_download(addr: SocketAddr, path: &str) -> Download {
    start_download_with(addr, path, STALLING_RCVBUF).await
}

async fn start_download_with(addr: SocketAddr, path: &str, rcvbuf: u32) -> Download {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(rcvbuf).unwrap();
    let mut stream = socket.connect(addr).await.unwrap();
    stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
    let mut buf = vec![];
    let mut chunk = [0u8; 512];
    let end = loop {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0, "the connection closed before the response head");
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).to_string();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let field = |name: &str| {
        head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
        })
    };
    Download { status, length: field("content-length").and_then(|v| v.parse().ok()), body: buf[end..].to_vec(), stream }
}

impl Download {
    /// Read to the end (or until the connection breaks), `step` bytes at a time with `pause`
    /// between reads. Returns whether the body was complete.
    async fn read_rest(&mut self, step: usize, pause: Duration) -> bool {
        let mut chunk = vec![0u8; step];
        loop {
            match self.stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => self.body.extend_from_slice(&chunk[..n]),
            }
            if !pause.is_zero() {
                tokio::time::sleep(pause).await;
            }
        }
        Some(self.body.len() as u64) == self.length
    }
}

/// A request through the app without a listener; `headers` as a logged-in user or none.
async fn call(app: &axum::Router, method: &str, uri: &str, headers: &[(&'static str, String)], body: Option<Value>) -> (StatusCode, Option<String>, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let body = body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty);
    let resp = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let retry = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_string);
    (status, retry, resp.into_body().collect().await.map(|c| c.to_bytes().to_vec()).unwrap_or_default())
}

// ----- stalled, slow and vanished clients -------------------------------------------------------

/// 4 pictures of 4 MiB: an archive of 16 MiB, far more than the socket buffers hold.
fn big() -> Vec<(String, Vec<u8>)> {
    collection(20, 4, 4 * 1024 * 1024)
}

#[tokio::test]
async fn a_client_that_stops_reading_loses_its_slot_and_bytes_after_the_idle_timeout() {
    let (fx, _g) = fixture_of!(big(), quick());
    let lane = lane(&fx.svc);
    let addr = serve(fx.svc.clone()).await;

    let started = Instant::now();
    let mut stalled = start_download(addr, "/api/backup/export").await;
    assert_eq!(stalled.status, 200);
    let length = stalled.length.expect("a Content-Length");
    assert!(length > 16 * 1024 * 1024, "{length}");
    // the client reads nothing more: the producer is stuck on a full channel
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(lane.free_slots().0, lane.limits().max_exports - 1, "the stalled download holds its slot while it is not idle long enough");
    assert!(lane.reserved_bytes() >= length, "the temporary file's bytes are reserved: {} of {length}", lane.reserved_bytes());

    let freed = all_back(&lane, Duration::from_secs(5)).await.expect("the slot and the bytes come back after the idle timeout");
    assert!(started.elapsed() >= lane.limits().idle, "not before the idle timeout ({:?})", started.elapsed());
    assert!(freed < Duration::from_secs(3), "{freed:?}");
    // what the stalled client gets now ends short of its length
    assert!(!stalled.read_rest(64 * 1024, Duration::ZERO).await, "the stalled download is cut off");

    // a second export is complete and a valid archive
    let mut second = start_download(addr, "/api/backup/export").await;
    assert_eq!(second.status, 200);
    assert!(second.read_rest(256 * 1024, Duration::ZERO).await, "the second export is complete");
    let names = zip_names(&second.body);
    assert!(names.contains(&"simmer-backup.json".to_string()) && names.iter().filter(|n| n.ends_with(".jpg")).count() == 4, "{names:?}");
    assert!(all_back(&lane, Duration::from_secs(2)).await.is_some(), "the finished export gives everything back");
}

#[tokio::test]
async fn a_client_that_reads_slowly_is_cut_off_at_the_deadline() {
    // The idle timeout is above the deadline here, so only the deadline can end the download.
    // It cannot be much shorter: once the server's socket buffer is full, the kernel wakes the
    // writer only after about a third of it has drained, which with the megabytes loopback
    // gives it takes seconds at this rate, and the producer counts that wait as idle.
    let limits = Limits { idle: Duration::from_secs(3), deadline: Duration::from_millis(1500), chunk_bytes: 1024, ..quick() };
    let (fx, _g) = fixture_of!(big(), limits);
    let lane = lane(&fx.svc);
    let addr = serve(fx.svc.clone()).await;

    let started = Instant::now();
    let mut slow = start_download_with(addr, "/api/export", STEADY_RCVBUF).await;
    assert_eq!(slow.status, 200);
    // 16 KiB every 20 ms in a task of its own: a 1 KiB chunk leaves the channel every
    // millisecond or so, far inside the idle timeout, and 16 MiB would take 20 seconds
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let reader = tokio::spawn(async move {
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                r = slow.stream.read(&mut chunk) => match r {
                    Ok(0) | Err(_) => break,
                    Ok(n) => slow.body.extend_from_slice(&chunk[..n]),
                },
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        slow
    });
    let freed = all_back(&lane, Duration::from_secs(10)).await.expect("the slot and the bytes come back at the deadline");
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(1500), "not before the deadline: {took:?}");
    assert!(took < Duration::from_millis(2900), "at the deadline, before any idle timeout could end it: {took:?} ({freed:?} of waiting)");
    assert!(!reader.is_finished(), "the client was still reading when the export was ended");
    // what the kernel's socket buffers still hold reaches the client; then the body ends short
    let _ = stop_tx.send(());
    let mut slow = reader.await.unwrap();
    assert!(slow.body.len() > 64 * 1024, "the client did receive a steady stream: {} bytes", slow.body.len());
    assert!(!slow.read_rest(256 * 1024, Duration::ZERO).await, "the slow download is cut off: {} of {:?} bytes", slow.body.len(), slow.length);
}

#[tokio::test]
async fn a_client_that_disconnects_frees_its_slot_and_bytes() {
    let limits = Limits { idle: Duration::from_secs(60), ..quick() };
    let (fx, _g) = fixture_of!(big(), limits);
    let lane = lane(&fx.svc);
    let addr = serve(fx.svc.clone()).await;

    let mut d = start_download(addr, "/api/export").await;
    assert_eq!(d.status, 200);
    let mut some = vec![0u8; 8192];
    let _ = d.stream.read(&mut some).await.unwrap();
    assert_eq!(lane.free_slots().0, lane.limits().max_exports - 1);
    drop(d);
    let freed = all_back(&lane, Duration::from_secs(5)).await.expect("the slot and the bytes come back when the client is gone");
    assert!(freed < Duration::from_secs(3), "long before the idle timeout of 60 s: {freed:?}");
}

#[tokio::test]
async fn json_reserves_the_first_file_step_before_writing_even_a_small_result() {
    // The result itself fits, but the first write must reserve a full step like ZIP.
    let limits = Limits { reserve_step: 4 * 1024 * 1024, ..quick() };
    let (fx, _g) = fixture_of!(collection(2, 0, 0), limits, |c: &mut simmer::config::Config| c.security.import_unpacked_max_bytes = 1024 * 1024);
    let lane = lane(&fx.svc);
    let app = simmer::routes::app(fx.svc.clone());
    let (status, retry, body) = call(&app, "GET", "/api/export?format=json", &[], None).await;
    assert_eq!((status, retry.as_deref()), (StatusCode::SERVICE_UNAVAILABLE, Some("7")));
    assert!(String::from_utf8_lossy(&body).contains("not enough room"));
    assert!(all_back(&lane, Duration::from_secs(2)).await.is_some());
}

#[tokio::test]
async fn an_export_that_does_not_fit_the_staging_cap_is_refused_and_gives_everything_back() {
    let limits = Limits { reserve_step: 64 * 1024, ..quick() };
    // the staging area's cap is twice IMPORT_UNPACKED_MAX_BYTES: 2 MiB, less than the archive
    let (fx, _g) = fixture_of!(collection(5, 2, 2 * 1024 * 1024), limits, |c: &mut simmer::config::Config| c.security.import_unpacked_max_bytes = 1024 * 1024);
    let lane = lane(&fx.svc);
    let app = simmer::routes::app(fx.svc.clone());
    for uri in ["/api/backup/export", "/api/export"] {
        let (status, retry, body) = call(&app, "GET", uri, &[], None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {}", String::from_utf8_lossy(&body));
        assert_eq!(retry.as_deref(), Some("7"));
        assert!(String::from_utf8_lossy(&body).contains("not enough room"), "{}", String::from_utf8_lossy(&body));
        assert!(all_back(&lane, Duration::from_secs(2)).await.is_some(), "{uri}: nothing is left reserved");
    }
}

// ----- slots ------------------------------------------------------------------------------------

#[tokio::test]
async fn anonymous_exports_are_refused_when_their_slots_are_taken_and_logged_in_ones_still_run() {
    let (fx, _g) = fixture_of!(collection(3, 1, 1000), quick());
    let lane = lane(&fx.svc);
    let (svc, login) = session::offline(&fx.svc, session::USER, false);
    let app = simmer::routes::app(svc);
    let logged_in = login.headers();

    // both anonymous slots held
    let held: Vec<_> = (0..lane.limits().max_anonymous).map(|_| lane.try_enter(true).unwrap()).collect();
    let t = Instant::now();
    let (status, retry, body) = call(&app, "GET", "/api/backup/export", &[], None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{}", String::from_utf8_lossy(&body));
    assert_eq!(retry.as_deref(), Some("7"));
    assert!(t.elapsed() < Duration::from_secs(2), "refused at once, not queued");
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["error"]["code"], "unavailable");
    assert!(v["error"]["message"].as_str().unwrap().contains("log in"), "{v}");

    // a logged-in export still runs, completely
    let (status, _, body) = call(&app, "GET", "/api/backup/export", &logged_in, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(zip_names(&body).contains(&"simmer-backup.json".to_string()));

    // every slot held: everyone is refused
    let rest: Vec<_> = (0..lane.free_slots().0).map(|_| lane.try_enter(false).unwrap()).collect();
    assert_eq!(lane.free_slots(), (0, 0));
    let (status, retry, _) = call(&app, "GET", "/api/backup/export", &logged_in, None).await;
    assert_eq!((status, retry.as_deref()), (StatusCode::SERVICE_UNAVAILABLE, Some("7")));
    let (status, _, _) = call(&app, "GET", "/api/backup/export", &[], None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    drop((held, rest));
    let (status, _, _) = call(&app, "GET", "/api/backup/export", &[], None).await;
    assert_eq!(status, StatusCode::OK, "free again");
}

#[tokio::test]
async fn every_export_route_takes_a_slot_of_the_lane() {
    let (fx, _g) = fixture_of!(collection(3, 1, 1000), quick());
    let lane = lane(&fx.svc);
    let (svc, login) = session::offline(&fx.svc, session::USER, true);
    let app = simmer::routes::app(svc);
    let admin = login.headers();
    let selection = json!({ "recipes": [id_of(0)] });
    let routes: [(&str, &str, Option<Value>); 5] = [
        ("GET", "/api/export", None),
        ("GET", "/api/export?format=json", None),
        ("GET", "/api/backup/export", None),
        ("POST", "/api/backup/export", Some(selection)),
        ("GET", "/api/backup/export/full", None),
    ];
    for (method, uri, body) in routes {
        let held: Vec<_> = (0..lane.limits().max_exports).map(|_| lane.try_enter(false).unwrap()).collect();
        let (status, retry, text) = call(&app, method, uri, &admin, body.clone()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{method} {uri}: {}", String::from_utf8_lossy(&text));
        assert_eq!(retry.as_deref(), Some("7"), "{method} {uri}");
        drop(held);
        let (status, _, text) = call(&app, method, uri, &admin, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {uri}: {}", String::from_utf8_lossy(&text));
        if uri.ends_with("json") {
            let v: Value = serde_json::from_slice(&text).unwrap();
            assert_eq!(v["count"], 3);
        } else {
            assert!(!zip_names(&text).is_empty(), "{method} {uri}");
        }
        assert!(all_back(&lane, Duration::from_secs(2)).await.is_some(), "{method} {uri} gives its slot back");
    }
    // anonymous: the routes open to anonymous visitors count against the anonymous slots
    let held: Vec<_> = (0..lane.limits().max_anonymous).map(|_| lane.try_enter(true).unwrap()).collect();
    for (method, uri, body) in [("GET", "/api/export", None), ("GET", "/api/export?format=json", None), ("POST", "/api/backup/export", Some(json!({ "recipes": [id_of(1)] })))] {
        let (status, _, _) = call(&app, method, uri, &[], body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "anonymous {method} {uri}");
    }
    drop(held);
}

// ----- the content is what it was ---------------------------------------------------------------

#[tokio::test]
async fn a_larger_collection_exports_completely_with_the_same_entries() {
    let (fx, _g) = fixture_of!(collection(300, 5, 200 * 1024), quick());
    let lane = lane(&fx.svc);
    let addr = serve(fx.svc.clone()).await;

    // the backup: the same entries and bytes as the command's file (the writer without the lane)
    let mut d = start_download(addr, "/api/backup/export").await;
    assert_eq!(d.status, 200);
    assert!(d.read_rest(256 * 1024, Duration::ZERO).await, "complete");
    let file = fx.tmp.path().join("cli.zip");
    fx.svc.export_backup_to_file(&file, false).await.unwrap();
    let mut via_http = zip_entries(&d.body);
    let mut direct = zip_entries(&std::fs::read(&file).unwrap());
    // the manifest carries its creation time, and the shopping and meal plan parts (left by
    // other tests in the shared database) follow the visitor's rights: the repository's files
    via_http.retain(|(n, _)| n.starts_with("recipes/"));
    direct.retain(|(n, _)| n.starts_with("recipes/"));
    assert_eq!(via_http.len(), 305, "300 recipes and 5 pictures");
    assert!(via_http == direct, "the same entries with the same bytes");

    // the zip: the same as the in-memory export
    let mut z = start_download(addr, "/api/export").await;
    assert!(z.read_rest(256 * 1024, Duration::ZERO).await, "complete");
    assert!(zip_entries(&z.body) == zip_entries(&fx.svc.export_zip().await.unwrap()));

    // the JSON form: the same files as before
    let mut j = start_download(addr, "/api/export?format=json").await;
    assert!(j.read_rest(256 * 1024, Duration::ZERO).await, "complete");
    let v: Value = serde_json::from_slice(&j.body).unwrap();
    let files = fx.svc.export_json().await.unwrap();
    assert_eq!(v, json!({ "count": files.len(), "files": files }));
    assert!(all_back(&lane, Duration::from_secs(2)).await.is_some());
}

// ----- the selection list (S9b) -----------------------------------------------------------------

#[tokio::test]
async fn a_selection_is_capped_at_500_and_repeats_are_resolved_once() {
    let (fx, _g) = fixture_of!(collection(3, 0, 0), quick());
    let app = simmer::routes::app(fx.svc.clone());

    let too_many: Vec<String> = (0..501).map(|_| id_of(0)).collect();
    let (status, _, body) = call(&app, "POST", "/api/backup/export", &[], Some(json!({ "recipes": too_many }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert!(v["error"]["message"].as_str().unwrap().contains("at most 500"), "{v}");

    // 500 references, all naming two recipes (by id, by path and padded): two recipes
    let mut many: Vec<String> = (0..498).map(|_| id_of(0)).collect();
    many.push("dish-0001.cook".into());
    many.push(format!("  {}  ", id_of(1)));
    let (status, _, body) = call(&app, "POST", "/api/backup/export", &[], Some(json!({ "recipes": many }))).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let names = zip_names(&body);
    assert_eq!(names, vec!["recipes/dish-0000.cook", "recipes/dish-0001.cook", "simmer-backup.json"]);

    // an unknown reference is still a 404, naming it
    let (status, _, body) = call(&app, "POST", "/api/backup/export", &[], Some(json!({ "recipes": [id_of(0), "no-such-recipe"] }))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{}", String::from_utf8_lossy(&body));
    assert!(String::from_utf8_lossy(&body).contains("no-such-recipe"));

    // the service function behind the MCP tool follows the same cap
    let err = fx.svc.resolve_selection(&(0..501).map(|n| n.to_string()).collect::<Vec<_>>()).await.unwrap_err();
    assert!(err.to_string().contains("at most 500"), "{err}");
}
