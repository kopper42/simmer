//! Import from web addresses (docs/BACKUP.md, "From web addresses"): a batch of recipe page
//! addresses is read in the background by the drafter (schema.org data without AI, else the
//! stub AI model) and staged in the Import staging area, so the preview, the matches and the
//! one apply commit are those of every other Import. Also: the checks before a batch starts,
//! cancelling, the sweep, a restart, addresses read side by side (in the list's order, at most
//! two per host, one AI request at a time), and retries while the AI is busy. Local stubs
//! only: page servers on 127.0.0.1-3 and an OpenAI-style model on 127.0.0.1.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use common::*;
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::draft::fetch::FetchSettings;
use simmer::error::AppError;
use simmer::service::{AppService, UrlProgress};
use tokio::net::TcpListener;

macro_rules! fixture_with {
    ($tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("soup.cook", "---\ntitle: Soup\n---\n\nBoil @water{1%l}.\n")], $tweak).await {
            Some(f) => (f, guard),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

// ----- stubs ----------------------------------------------------------------------------------

const LD_PAGE: &str = r#"<!doctype html><html><head><title>Pancakes</title>
<script type="application/ld+json">{"@context":"https://schema.org","@type":"Recipe","name":"Weekend Pancakes","image":"/pic.jpg",
 "recipeYield":"4 servings","recipeIngredient":["2 cups flour","2 eggs","1 cup milk"],
 "recipeInstructions":[{"@type":"HowToStep","text":"Whisk the flour, eggs and milk."},{"@type":"HowToStep","text":"Fry for 3 minutes per side."}]}
</script></head><body><p>Story</p></body></html>"#;

const SOUP_PAGE: &str = r#"<html><head><title>Granny's Soup</title></head><body><article><h1>Granny's Soup</h1>
<ul><li>1 onion</li><li>2 carrots</li><li>1 l stock</li></ul><p>Chop the onion and carrots, simmer in the stock for 20 minutes.</p></article></body></html>"#;

const STEW_PAGE: &str = r#"<html><head><title>Bean Stew</title></head><body><article><h1>Bean Stew</h1>
<ul><li>400 g beans</li><li>1 onion</li></ul><p>Fry the onion, add the beans and simmer for 30 minutes until thick.</p></article></body></html>"#;

struct Pages {
    base: String,
    hits: Arc<AtomicUsize>,
    /// The most requests answered at the same time by this server.
    max_at_once: Arc<AtomicUsize>,
}

/// A recipe page with schema.org data named `name` (and the picture `/pic.jpg`).
fn ld_page(name: &str) -> String {
    format!(
        r#"<!doctype html><html><head><title>{name}</title><script type="application/ld+json">{{"@context":"https://schema.org","@type":"Recipe","name":"{name}","image":"/pic.jpg","recipeYield":"2","recipeIngredient":["2 cups flour","1 egg"],"recipeInstructions":[{{"@type":"HowToStep","text":"Mix the flour and the egg."}},{{"@type":"HowToStep","text":"Bake for 20 minutes."}}]}}</script></head><body>x</body></html>"#
    )
}

async fn page_server() -> Pages {
    page_server_on("127.0.0.1").await
}

/// The page server on `ip` (any of 127.0.0.0/8 on Linux): fixed pages, `/ld/{name}?ms=N` (a
/// recipe page named `name`, answered after N ms), `/slow` (10 s).
async fn page_server_on(ip: &str) -> Pages {
    use axum::routing::get;
    let hits: Arc<AtomicUsize> = Arc::default();
    let now: Arc<AtomicUsize> = Arc::default();
    let max_at_once: Arc<AtomicUsize> = Arc::default();
    let listener = TcpListener::bind(format!("{ip}:0")).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (h, n, m) = (hits.clone(), now.clone(), max_at_once.clone());
    let html = |s: &'static str| move || async move { ([("content-type", "text/html; charset=utf-8")], s) };
    let jpg = std::fs::read(format!("{}/tests/fixtures/images/a.jpg", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let app = axum::Router::new()
        .route("/pancakes", get(html(LD_PAGE)))
        .route("/soup", get(html(SOUP_PAGE)))
        .route("/stew", get(html(STEW_PAGE)))
        .route("/pic.jpg", get(move || async move { ([("content-type", "image/jpeg")], jpg.clone()) }))
        .route(
            "/ld/{name}",
            get(|axum::extract::Path(name): axum::extract::Path<String>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, u64>>| async move {
                tokio::time::sleep(Duration::from_millis(q.get("ms").copied().unwrap_or(0))).await;
                ([("content-type", "text/html; charset=utf-8")], ld_page(&name))
            }),
        )
        .route("/missing", get(|| async { (StatusCode::NOT_FOUND, [("content-type", "text/html")], "<p>nope</p>") }))
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                ([("content-type", "text/html")], SOUP_PAGE)
            }),
        )
        .layer(axum::middleware::from_fn(move |req: axum::extract::Request, next: axum::middleware::Next| {
            let (h, n, m) = (h.clone(), n.clone(), m.clone());
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                let at = n.fetch_add(1, Ordering::SeqCst) + 1;
                m.fetch_max(at, Ordering::SeqCst);
                // counted down however the request ends (also when the client goes away)
                struct Down(Arc<AtomicUsize>);
                impl Drop for Down {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                let _down = Down(n);
                next.run(req).await
            }
        }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Pages { base: format!("http://{ip}:{port}"), hits, max_at_once }
}

/// The stub model: every request is answered after a pause with a recipe named after the
/// page it was given; `calls` counts the requests and `max_at_once` the most answered at
/// the same time.
struct Model {
    url: String,
    calls: Arc<AtomicUsize>,
    max_at_once: Arc<AtomicUsize>,
}

async fn model_server() -> Model {
    let calls: Arc<AtomicUsize> = Arc::default();
    let now: Arc<AtomicUsize> = Arc::default();
    let max_at_once: Arc<AtomicUsize> = Arc::default();
    let (c, n, m) = (calls.clone(), now.clone(), max_at_once.clone());
    let app = axum::Router::new()
        .route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let (c, n, m) = (c.clone(), n.clone(), m.clone());
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    let at = n.fetch_add(1, Ordering::SeqCst) + 1;
                    m.fetch_max(at, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    n.fetch_sub(1, Ordering::SeqCst);
                    let text = body.to_string();
                    let recipe = if text.contains("Bean Stew") {
                        json!({"title": "Bean Stew", "servings": null, "source": null, "tags": [], "categories": [],
                            "body": "Fry the @onion{1}, add the @beans{400%g} and simmer for ~{30%minutes}.\n"})
                    } else {
                        json!({"title": "Granny's Soup", "servings": null, "source": "somewhere else", "tags": [], "categories": [],
                            "body": "Chop the @onion{1} and @carrots{2}, simmer in the @stock{1%l} for ~{20%minutes}.\n"})
                    };
                    let content = json!({"recipe": recipe, "warnings": []}).to_string();
                    let answer = json!({"choices": [{"message": {"role": "assistant", "content": content}}]}).to_string();
                    (StatusCode::OK, [("content-type", "application/json")], answer)
                }
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { url: format!("http://{addr}/v1"), calls, max_at_once }
}

fn with_model(model: &Model) -> impl FnOnce(&mut Config) {
    let url = model.url.clone();
    move |c| {
        c.drafts.url_allow_private = true;
        c.llm_base_url = url;
        c.llm_base_url_fallback = String::new();
    }
}

/// A service without a database (the pool is lazy and never connects), with its own data
/// directory.
fn offline_service(dir: &std::path::Path, f: impl FnOnce(&mut Config)) -> AppService {
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(200)).connect_lazy(url).unwrap().into();
    let mut cfg = Config::for_tests(url);
    cfg.data_dir = dir.to_path_buf();
    cfg.repo_dir = dir.join("repo");
    f(&mut cfg);
    AppService::from_parts(pool, cfg)
}

fn local_only() -> FetchSettings {
    FetchSettings {
        max_bytes: 2 * 1024 * 1024,
        timeout: Duration::from_secs(5),
        allow_private: false,
        extra_allowed: ["127.0.0.1", "127.0.0.2", "127.0.0.3"].iter().map(|a| a.parse().unwrap()).collect(),
    }
}

/// The batch's `progress.json` as it is on disk (what another process sees).
fn on_disk(svc: &AppService, id: &str) -> Option<Value> {
    std::fs::read(svc.import_staging().progress_path(id)?).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// Wait until the batch's `progress.json` on disk satisfies `until`.
async fn wait_disk(svc: &AppService, id: &str, until: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..300 {
        if let Some(v) = on_disk(svc, id)
            && until(&v)
        {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("progress.json of {id} did not get there in 6 s: {:?}", on_disk(svc, id));
}

fn id_of(v: &Value) -> String {
    v["upload"]["id"].as_str().unwrap().to_string()
}

/// Poll the progress (over HTTP) until the batch is no longer `reading`.
async fn wait_http(app: &axum::Router, id: &str) -> Value {
    for _ in 0..300 {
        let (s, v) = http(app, "GET", &format!("/api/backup/import/{id}/progress"), &[], Value::Null).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        if v["state"] != "reading" {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the batch {id} was still being read after 30 s");
}

async fn wait_svc(svc: &AppService, id: &str, until: impl Fn(&UrlProgress) -> bool) -> UrlProgress {
    for _ in 0..300 {
        let p = svc.url_import_progress(id).unwrap();
        if until(&p) {
            return p;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the batch {id} did not get there in 15 s: {:?}", svc.url_import_progress(id));
}

fn staging_entries(svc: &AppService) -> usize {
    std::fs::read_dir(svc.import_staging().dir()).map(|d| d.count()).unwrap_or(0)
}

fn item<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["items"].as_array().unwrap().iter().find(|i| i["name"] == name || i["converted"]["entry"] == name).unwrap_or_else(|| panic!("no item {name} in {report}"))
}

// ----- a batch, end to end ----------------------------------------------------------------------

#[tokio::test]
async fn a_batch_is_read_staged_previewed_and_applied_in_one_commit() {
    let pages = page_server().await;
    let model = model_server().await;
    let (fx, _guard) = fixture_with!(with_model(&model));
    let app = app(&fx.svc);
    let (pancakes, soup, missing) = (format!("{}/pancakes", pages.base), format!("{}/soup", pages.base), format!("{}/missing", pages.base));
    let urls = json!([pancakes, soup, missing, format!("  {pancakes}  ")]);

    let (s, v) = http(&app, "POST", "/api/backup/import/urls", &[], json!({ "urls": urls })).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["upload"]["kind"], "urls");
    assert!(v["upload"]["expires_at"].is_string());
    assert_eq!(v["progress"]["total"], 3, "the duplicate is read once: {v}");
    assert_eq!(v["progress"]["duplicates"], json!([pancakes.clone()]));
    let id = v["upload"]["id"].as_str().unwrap().to_string();

    let p = wait_http(&app, &id).await;
    assert_eq!(p["state"], "ready", "{p}");
    assert_eq!((p["done"].as_u64(), p["total"].as_u64(), &p["current"]), (Some(3), Some(3), &Value::Null), "{p}");
    assert!(p["finished_at"].is_string());
    let st: Vec<&str> = p["items"].as_array().unwrap().iter().map(|i| i["status"].as_str().unwrap()).collect();
    assert_eq!(st, ["done", "done", "failed"], "{p}");
    assert_eq!(p["items"][0]["method"], "structured_data");
    assert_eq!(p["items"][0]["title"], "Weekend Pancakes");
    assert_eq!(p["items"][1]["method"], "ai");
    assert_eq!(p["items"][1]["title"], "Granny's Soup");
    assert!(p["items"][2]["reason"].as_str().unwrap().contains("404"), "{p}");
    assert_eq!(model.calls.load(Ordering::SeqCst), 1, "only the page without recipe data goes to the model");

    // the ordinary preview
    let (s, r) = http(&app, "POST", &format!("/api/backup/import/{id}"), &[], json!({ "preview": true })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["upload"]["kind"], "urls");
    assert_eq!(r["upload"]["origin"], json!({ "urls": 3 }));
    assert_eq!((r["summary"]["added"].as_u64(), r["summary"]["failed"].as_u64(), r["summary"]["skipped"].as_u64()), (Some(2), Some(1), Some(1)), "{r}");
    assert_eq!(r["summary"]["formats"], json!({ "web-page": 2 }));
    let pc = item(&r, &pancakes);
    assert_eq!(pc["name"], "weekend-pancakes.cook");
    assert_eq!(pc["converted"]["format"], "web-page");
    assert_eq!(pc["converted"]["entry"], pancakes.as_str());
    let w = pc["converted"]["warnings"].as_array().unwrap();
    assert_eq!(w.last().unwrap(), "Read from the page's recipe data without AI.", "{w:?}");
    let sp = item(&r, &soup);
    assert_eq!(sp["name"], "granny-s-soup.cook");
    assert_eq!(sp["converted"]["warnings"].as_array().unwrap().last().unwrap(), "Read with the AI model.");
    let failed = r["items"].as_array().unwrap().iter().find(|i| i["name"] == missing.as_str()).unwrap();
    assert_eq!(failed["result"], "failed");
    assert!(failed["reason"].as_str().unwrap().contains("404"), "{failed}");
    let dup = r["items"].as_array().unwrap().iter().find(|i| i["result"] == "skipped").unwrap();
    assert!(dup["reason"].as_str().unwrap().contains("more than once"), "{dup}");
    assert_eq!(r["pictures"]["added"], 1, "{r}");
    let pending = std::fs::read_dir(fx.cfg.pending_dir()).map(|d| d.flatten().filter(|e| e.path().is_file()).count()).unwrap_or(0);
    assert_eq!(pending, 0, "the picture went straight to the batch, not through the pending area");

    // the staged text: the page as `source`, the picture staged
    let idx = pc["index"].as_u64().unwrap();
    let (s, text) = http_text(&app, "GET", &format!("/api/backup/import/{id}/recipes/{idx}")).await;
    assert_eq!(s, StatusCode::OK, "{text}");
    assert!(text.contains(&format!("source: {pancakes}")), "{text}");
    assert!(text.contains("image: images/"), "{text}");

    // apply: one commit
    let before = fx.commit_count();
    let (s, done) = http(&app, "POST", &format!("/api/backup/import/{id}"), &[], json!({ "preview_token": r["preview_token"] })).await;
    assert_eq!(s, StatusCode::OK, "{done}");
    assert_eq!((done["summary"]["added"].as_u64(), done["summary"]["failed"].as_u64()), (Some(2), Some(1)), "{done}");
    assert_eq!(fx.commit_count(), before + 1);
    assert!(fx.last_message().contains("Imported from 3 web addresses"), "{}", fx.last_message());
    let tree = git(&fx.bare, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(tree.lines().any(|l| l == "weekend-pancakes.cook") && tree.lines().any(|l| l == "granny-s-soup.cook"), "{tree}");
    assert_eq!(tree.lines().filter(|l| l.starts_with("images/")).count(), 1, "{tree}");
    let saved = fx.remote_file("weekend-pancakes.cook").unwrap();
    assert!(saved.contains(&format!("source: {pancakes}")), "{saved}");

    // the same batch again: everything is there already
    let (s, v) = http(&app, "POST", "/api/backup/import/urls", &[], json!({ "urls": [pancakes, soup] })).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let id2 = v["upload"]["id"].as_str().unwrap().to_string();
    assert_eq!(wait_http(&app, &id2).await["state"], "ready");
    let (_, r2) = http(&app, "POST", &format!("/api/backup/import/{id2}"), &[], json!({ "preview": true })).await;
    let kinds: Vec<&str> = r2["items"].as_array().unwrap().iter().map(|i| i["match"].as_str().unwrap_or("")).collect();
    assert_eq!(kinds, ["identical", "identical"], "{r2}");
    assert_eq!(r2["summary"]["added"], 0);
    assert_eq!(model.max_at_once.load(Ordering::SeqCst), 1);
}

// ----- checks before anything starts ------------------------------------------------------------

#[tokio::test]
async fn too_many_invalid_or_private_addresses_are_refused_before_anything_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |c| c.security.import_urls_max = 2);
    let code = |e: AppError| error_json(&e)["code"].as_str().unwrap_or("").to_string();
    let start = |urls: &[&str]| svc.start_url_import(urls.iter().map(|s| s.to_string()).collect());

    assert_eq!(code(start(&[]).await.unwrap_err()), "bad_request");
    assert_eq!(code(start(&["", "  "]).await.unwrap_err()), "bad_request");
    let e = start(&["https://example.org/a", "https://example.org/b", "https://example.org/c"]).await.unwrap_err();
    assert!(e.to_string().contains("IMPORT_URLS_MAX"), "{e}");
    assert_eq!(code(e), "bad_request");
    assert_eq!(code(start(&["not an address"]).await.unwrap_err()), "bad_request");
    assert_eq!(code(start(&["https://user:pw@example.org/a"]).await.unwrap_err()), "bad_request");
    assert_eq!(code(start(&["ftp://example.org/a"]).await.unwrap_err()), "url_not_allowed");
    let e = start(&["https://example.org/a", "http://10.1.2.3/recipe"]).await.unwrap_err();
    assert!(e.to_string().contains("10.1.2.3"), "the address is named: {e}");
    assert_eq!(code(e), "url_not_allowed");
    assert_eq!(code(start(&["http://127.0.0.1:9/recipe"]).await.unwrap_err()), "url_not_allowed");
    // IMPORT_MAX_FILES caps it too
    let svc2 = offline_service(tmp.path(), |c| c.security.import_max_files = 1);
    assert_eq!(svc2.import_urls_max(), 1);
    assert!(svc2.start_url_import(vec!["https://example.org/a".into(), "https://example.org/b".into()]).await.is_err());
    assert_eq!(staging_entries(&svc), 0, "nothing was started");

    // and over HTTP: 400 and 422
    let app = simmer::routes::api_router(svc.clone());
    let (s, _) = http(&app, "POST", "/api/backup/import/urls", &[], json!({ "urls": ["a", "b", "c"] })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = http(&app, "POST", "/api/backup/import/urls", &[], json!({ "urls": ["http://192.168.1.1/x"] })).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let (s, _) = http(&app, "POST", "/api/backup/import/urls", &[], json!({ "addresses": [] })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(staging_entries(&svc), 0);
}

// ----- cancel, sweep, one at a time, busy ------------------------------------------------------

#[tokio::test]
async fn cancel_while_reading_stops_the_reader_and_removes_the_directory() {
    let pages = page_server().await;
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |_| {});
    // two slow pages take both places of the host; the third address waits for one
    let slow = format!("{}/slow?a", pages.base);
    let v = svc.start_url_import_with(vec![slow.clone(), format!("{}/slow?b", pages.base), format!("{}/pancakes", pages.base)], local_only()).await.unwrap();
    let id = v["upload"]["id"].as_str().unwrap().to_string();
    let p = wait_svc(&svc, &id, |p| p.items[1].status == "reading").await;
    assert_eq!(p.state, "reading");
    assert_eq!(p.current.as_deref(), Some(slow.as_str()));
    assert_eq!(p.items[0].status, "reading");
    assert_eq!(p.items[2].status, "waiting");
    let dir = svc.import_staging().dir().join(&id);
    assert!(dir.join("progress.json").exists());
    // "reading" is set before the request goes out: on a slow machine the two slow pages reach
    // the server only after it, so wait for both before counting what comes later
    let t0 = std::time::Instant::now();
    while pages.hits.load(Ordering::SeqCst) < 2 {
        assert!(t0.elapsed() < Duration::from_secs(10), "the two slow pages were never requested");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    svc.discard_import(&id).unwrap();
    assert!(!dir.exists(), "the directory is removed");
    assert!(matches!(svc.url_import_progress(&id), Err(AppError::NotFound(_))));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(pages.hits.load(Ordering::SeqCst), 2, "the third address is never read");
    assert!(!dir.exists(), "and nothing writes the directory again");
    // a second discard: gone
    assert!(matches!(svc.discard_import(&id), Err(AppError::NotFound(_))));
}

#[tokio::test]
async fn the_sweep_removes_batches_past_their_time_or_without_a_reader() {
    let pages = page_server().await;
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |_| {});
    let staging = svc.import_staging();

    // a batch left by a server that stopped: progress.json, no reader
    let orphan = "0123456789abcdef0123456789abcdef";
    std::fs::create_dir_all(staging.dir().join(orphan)).unwrap();
    let p = json!({ "principal": svc.caller.principal, "state": "reading", "done": 0, "total": 1, "current": null,
        "items": [{ "url": "https://example.org/a", "status": "waiting" }], "started_at": chrono::Utc::now() });
    std::fs::write(staging.dir().join(orphan).join("progress.json"), p.to_string()).unwrap();
    let shown = svc.url_import_progress(orphan).unwrap();
    assert_eq!(shown.state, "failed", "no reader: reported as failed");
    assert!(shown.error.unwrap().contains("stopped"));
    assert_eq!(staging.sweep(), 0, "the plain sweep does not know the readers and keeps a fresh batch");
    assert_eq!(svc.sweep_import_staging(), 0, "no reader here, but the file was touched just now: the reader may be another process's");
    // untouched for longer than the grace period: the reader is gone
    let file = staging.dir().join(orphan).join("progress.json");
    std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_modified(std::time::SystemTime::now() - simmer::backup::READER_GRACE - std::time::Duration::from_secs(1)).unwrap();
    assert_eq!(svc.sweep_import_staging(), 1, "the service's sweep knows there is no reader");
    assert!(!staging.dir().join(orphan).exists());

    // a live batch past IMPORT_STAGING_TTL_SECS since its start
    let v = svc.start_url_import_with(vec![format!("{}/slow", pages.base)], local_only()).await.unwrap();
    let id = v["upload"]["id"].as_str().unwrap().to_string();
    wait_svc(&svc, &id, |p| p.current.is_some()).await;
    // the progress reaches the file within a second; nothing changes after it while the page loads
    wait_disk(&svc, &id, |v| v["current"].is_string()).await;
    assert_eq!(svc.sweep_import_staging(), 0, "a live batch within its time stays");
    assert!(staging.dir().join(&id).exists());
    let file = staging.dir().join(&id).join("progress.json");
    let mut p: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    p["started_at"] = json!(chrono::Utc::now() - chrono::Duration::hours(2));
    std::fs::write(&file, p.to_string()).unwrap();
    assert_eq!(svc.sweep_import_staging(), 1);
    assert!(!staging.dir().join(&id).exists());
    assert!(svc.url_import_progress(&id).is_err());
}

#[tokio::test]
async fn one_ai_request_at_a_time_even_across_batches() {
    let pages = page_server().await;
    let model = model_server().await;
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), with_model(&model));
    let (soup, stew) = (format!("{}/soup", pages.base), format!("{}/stew", pages.base));
    let a = svc.start_url_import_with(vec![soup.clone(), stew.clone()], local_only()).await.unwrap();
    let b = svc.start_url_import_with(vec![stew, soup], local_only()).await.unwrap();
    for v in [a, b] {
        let id = v["upload"]["id"].as_str().unwrap().to_string();
        let p = wait_svc(&svc, &id, |p| p.state != "reading").await;
        // both addresses were read (without a database a draft may still fail later on;
        // what counts here is that the model was asked one request at a time)
        assert_eq!(p.done, 2, "{p:?}");
    }
    assert_eq!(model.calls.load(Ordering::SeqCst), 4);
    assert_eq!(model.max_at_once.load(Ordering::SeqCst), 1, "never two model requests at once");
}

#[tokio::test]
async fn an_address_is_tried_again_while_the_ai_is_busy() {
    let pages = page_server().await;
    let model = model_server().await;
    let (fx, _guard) = fixture_with!(with_model(&model));
    let held = fx.svc.llm.take_slot().unwrap();
    let v = fx.svc.start_url_import_with(vec![format!("{}/soup", pages.base)], local_only()).await.unwrap();
    let id = v["upload"]["id"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(fx.svc.url_import_progress(&id).unwrap().state, "reading", "waiting for the AI");
    drop(held);
    let p = wait_svc(&fx.svc, &id, |p| p.state != "reading").await;
    assert_eq!(p.state, "ready", "{p:?}");
    assert_eq!(p.items[0].status, "done", "{p:?}");
    assert_eq!(model.calls.load(Ordering::SeqCst), 1);
}

// ----- side by side: order, progress, hosts, failures, the disk ----------------------------------

#[tokio::test]
async fn addresses_ending_out_of_order_keep_the_lists_order_and_a_truthful_progress() {
    let pages = page_server().await;
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |_| {});
    let (slow, fast) = (format!("{}/ld/Slow%20Cake?ms=1500", pages.base), format!("{}/ld/Fast%20Cake", pages.base));
    let v = svc.start_url_import_with(vec![slow.clone(), fast.clone()], local_only()).await.unwrap();
    let id = id_of(&v);
    // the second address ends first: one done, and the one still being read is named
    let p = wait_svc(&svc, &id, |p| p.items[1].status != "waiting" && p.items[1].status != "reading").await;
    assert_eq!(p.state, "reading", "{p:?}");
    assert_eq!((p.done, p.items[0].status.as_str(), p.items[1].status.as_str()), (1, "reading", "done"), "{p:?}");
    assert_eq!(p.current.as_deref(), Some(slow.as_str()));
    assert_eq!(p.items[1].title.as_deref(), Some("Fast Cake"));
    let p = wait_svc(&svc, &id, |p| p.state != "reading").await;
    assert_eq!((p.state.as_str(), p.done, p.current.as_deref()), ("ready", 2, None), "{p:?}");
    // staged in the list's order
    let staged = svc.import_staging().load(&id, &svc.caller.principal).unwrap();
    let names: Vec<&str> = staged.recipes.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["slow-cake.cook", "fast-cake.cook"], "{names:?}");

    // `simmer import --urls`: told about each address as it ends, with that address
    let told: std::sync::Mutex<Vec<(String, usize, usize, Option<String>)>> = Default::default();
    let staged = svc
        .stage_url_import_now_with(vec![slow.clone(), fast.clone()], local_only(), |item, done, total| {
            told.lock().unwrap().push((item.url.clone(), done, total, item.title.clone()));
        })
        .await
        .unwrap();
    let told = told.into_inner().unwrap();
    assert_eq!(told, vec![(fast, 1, 2, Some("Fast Cake".into())), (slow, 2, 2, Some("Slow Cake".into()))]);
    let names: Vec<&str> = staged.recipes.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["slow-cake.cook", "fast-cake.cook"]);
}

#[tokio::test]
async fn never_more_than_two_requests_to_one_host_and_five_addresses_at_once() {
    let hosts = [page_server_on("127.0.0.1").await, page_server_on("127.0.0.2").await, page_server_on("127.0.0.3").await];
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |_| {});
    let mut urls = vec![];
    for i in 0..12 {
        for h in &hosts {
            urls.push(format!("{}/ld/Dish%20{i}?ms=150", h.base));
        }
    }
    let n = urls.len();
    let v = svc.start_url_import_with(urls, local_only()).await.unwrap();
    let id = id_of(&v);
    let p = wait_svc(&svc, &id, |p| p.state != "reading").await;
    assert_eq!((p.state.as_str(), p.done), ("ready", n), "{p:?}");
    assert!(p.items.iter().all(|i| i.status == "done"), "{p:?}");
    for h in &hosts {
        let m = h.max_at_once.load(Ordering::SeqCst);
        assert!(m <= 2, "{}: {m} requests at once (at most two per host)", h.base);
    }
    let all: usize = hosts.iter().map(|h| h.max_at_once.load(Ordering::SeqCst)).sum();
    assert!(all >= 3, "the hosts were read side by side: {all}");
    // pages and pictures: 2 requests per address
    assert_eq!(hosts.iter().map(|h| h.hits.load(Ordering::SeqCst)).sum::<usize>(), 2 * n);
}

#[tokio::test]
async fn a_host_that_hangs_holds_up_only_its_own_addresses() {
    let (good, hanging) = (page_server_on("127.0.0.1").await, page_server_on("127.0.0.2").await);
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |_| {});
    let fetch = FetchSettings { timeout: Duration::from_secs(8), ..local_only() };
    let mut urls = vec![format!("{}/slow", hanging.base)];
    urls.extend((0..4).map(|i| format!("{}/ld/Good%20{i}", good.base)));
    let v = svc.start_url_import_with(urls, fetch).await.unwrap();
    let id = id_of(&v);
    let p = wait_svc(&svc, &id, |p| p.done == 4).await;
    assert_eq!(p.items[0].status, "reading", "the other host's addresses are done first: {p:?}");
    assert!(p.items[1..].iter().all(|i| i.status == "done"), "{p:?}");
    let p = wait_svc(&svc, &id, |p| p.state != "reading").await;
    assert_eq!(p.state, "ready", "one address failing does not fail the batch: {p:?}");
    assert_eq!(p.items[0].status, "failed");
    assert!(p.items[0].reason.as_deref().unwrap_or("").contains("did not load within 8 s"), "{p:?}");
}

#[tokio::test]
async fn a_cancelled_batch_stops_its_readers_at_once() {
    let pages = page_server().await;
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |_| {});
    let urls: Vec<String> = (0..20).map(|i| format!("{}/ld/Dish%20{i}?ms=300", pages.base)).collect();
    let v = svc.start_url_import_with(urls, local_only()).await.unwrap();
    let id = id_of(&v);
    wait_svc(&svc, &id, |p| p.done >= 2).await;
    svc.discard_import(&id).unwrap();
    let at_cancel = pages.hits.load(Ordering::SeqCst);
    // a request already on its way when the batch was cancelled may still arrive (this
    // server runs on the test's own thread); nothing is sent after that
    tokio::time::sleep(Duration::from_millis(300)).await;
    let hits = pages.hits.load(Ordering::SeqCst);
    assert!(hits <= at_cancel + 2, "{at_cancel} requests at the cancel, {hits} just after");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(pages.hits.load(Ordering::SeqCst), hits, "no request after the cancel");
    assert!(pages.max_at_once.load(Ordering::SeqCst) <= 2);
    assert!(!svc.import_staging().dir().join(&id).exists());
    assert!(matches!(svc.url_import_progress(&id), Err(AppError::NotFound(_))));
}

#[tokio::test]
async fn a_batch_removed_by_another_process_stops_at_the_next_address() {
    let pages = page_server().await;
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |_| {});
    let urls: Vec<String> = (0..20).map(|i| format!("{}/ld/Dish%20{i}?ms=200", pages.base)).collect();
    let v = svc.start_url_import_with(urls, local_only()).await.unwrap();
    let id = id_of(&v);
    wait_svc(&svc, &id, |p| p.done >= 2).await;
    // another process's discard (or sweep): the directory goes, this process's reader is not told
    let dir = svc.import_staging().dir().join(&id);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(matches!(svc.url_import_progress(&id), Err(AppError::NotFound(_))), "gone here too");
    let at_removal = pages.hits.load(Ordering::SeqCst);
    // no address starts any more; the (at most two) addresses in flight may still ask for
    // their page and picture before the next one ends and the reader sees the directory gone
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let hits = pages.hits.load(Ordering::SeqCst);
    assert!(hits <= at_removal + 4, "{at_removal} requests at the removal, {hits} after");
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(pages.hits.load(Ordering::SeqCst), hits, "the reader stopped");
    assert!(hits < 40, "far from all 20 addresses were read: {hits} requests");
    assert!(!dir.exists(), "and nothing wrote the directory again");
}

#[tokio::test]
async fn after_a_restart_the_progress_on_disk_says_failed_and_nothing_can_be_applied() {
    let pages = page_server().await;
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |_| {});
    let fast = format!("{}/ld/Fast%20Cake", pages.base);
    let v = svc.start_url_import_with(vec![fast, format!("{}/slow", pages.base)], local_only()).await.unwrap();
    let id = id_of(&v);
    wait_svc(&svc, &id, |p| p.done == 1).await;
    // another process (or this server after a restart) only has the file: at most a second
    // behind, and the batch's reader is not its own
    let other = offline_service(tmp.path(), |_| {});
    let p = other.url_import_progress(&id).unwrap();
    assert_eq!(p.state, "failed", "{p:?}");
    assert!(p.error.as_deref().unwrap().contains("the server stopped"), "{p:?}");
    let disk = wait_disk(&svc, &id, |v| v["done"] == 1).await;
    assert_eq!(disk["state"], "reading");
    assert_eq!(disk["items"][0]["status"], "done");
    assert_eq!(disk["items"][1]["status"], "reading");
    assert_eq!(other.url_import_progress(&id).unwrap().items[0].status, "done");
    // not staged: nothing to apply, so nothing is imported (the user starts again)
    let e = other.import_staging().load(&id, &other.caller.principal).unwrap_err();
    assert!(matches!(e, AppError::NotFound(_)), "{e}");
    // the owner check of the discard reads the file too
    other.discard_import(&id).unwrap();
    assert!(matches!(svc.url_import_progress(&id), Err(AppError::NotFound(_))));
}

#[tokio::test]
async fn the_final_progress_is_always_written() {
    let pages = page_server().await;
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |_| {});
    let urls = vec![format!("{}/ld/One", pages.base), format!("{}/missing", pages.base)];
    let v = svc.start_url_import_with(urls.clone(), local_only()).await.unwrap();
    let id = id_of(&v);
    let p = wait_svc(&svc, &id, |p| p.state != "reading").await;
    assert_eq!(p.state, "ready");
    // the file says the same at once, without waiting for a flush
    let d = on_disk(&svc, &id).unwrap();
    assert_eq!((d["state"].as_str(), d["done"].as_u64(), &d["current"]), (Some("ready"), Some(2), &Value::Null), "{d}");
    assert!(d["finished_at"].is_string());
    assert_eq!(d["items"][0]["status"], "done");
    assert_eq!(d["items"][1]["status"], "failed");
    let p2 = offline_service(tmp.path(), |_| {}).url_import_progress(&id).unwrap();
    assert_eq!(p2, p, "another process sees the final progress");

    // staging fails (the recipes are too large together): `failed` with the reason, on disk
    let svc = offline_service(tmp.path(), |c| c.security.import_max_total_bytes = 20);
    let v = svc.start_url_import_with(urls, local_only()).await.unwrap();
    let id = id_of(&v);
    let p = wait_svc(&svc, &id, |p| p.state != "reading").await;
    assert_eq!(p.state, "failed", "{p:?}");
    assert!(p.error.as_deref().unwrap().contains("IMPORT_MAX_TOTAL_BYTES"), "{p:?}");
    let d = wait_disk(&svc, &id, |_| true).await;
    assert_eq!(d["state"], "failed");
    assert!(d["error"].as_str().unwrap().contains("IMPORT_MAX_TOTAL_BYTES"), "{d}");
}

/// Staging that fails removes the batch's directory and writes the failed progress back
/// into it; a poll in between is told the progress, not that the batch is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_whose_staging_fails_is_never_gone_while_it_ends() {
    let pages = page_server().await;
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |c| c.security.import_max_total_bytes = 20);
    for round in 0..20 {
        let urls = vec![format!("{}/ld/One", pages.base), format!("{}/missing", pages.base)];
        let id = id_of(&svc.start_url_import_with(urls, local_only()).await.unwrap());
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let p = loop {
            let p = svc.url_import_progress(&id).unwrap_or_else(|e| panic!("round {round}: {e}"));
            if p.state != "reading" && on_disk(&svc, &id).is_some_and(|d| d["state"] == "failed") {
                break p;
            }
            assert!(std::time::Instant::now() < deadline, "round {round}: still {p:?}");
            tokio::time::sleep(Duration::from_micros(200)).await;
        };
        assert_eq!(p.state, "failed", "{p:?}");
        assert!(p.error.as_deref().unwrap().contains("IMPORT_MAX_TOTAL_BYTES"), "{p:?}");
    }
}

#[tokio::test]
async fn a_thousand_addresses_on_three_hosts_get_their_verdicts_in_the_lists_order() {
    let tmp = tempfile::tempdir().unwrap();
    let svc = offline_service(tmp.path(), |c| {
        c.security.import_urls_max = 1000;
        c.security.import_max_files = 1000;
    });
    let hosts = ["127.0.0.1", "127.0.0.2", "127.0.0.3"];
    let urls: Vec<String> = (0..1000).map(|i| format!("http://{}/r/{i}", hosts[i % 3])).collect();
    let (ok, dup) = svc.check_import_urls(&urls, &local_only()).await.unwrap();
    assert_eq!(ok, urls, "every address, in order");
    assert!(dup.is_empty());
    // the third host refused: the first of its addresses in the list is named, every time
    let fetch = FetchSettings { extra_allowed: vec!["127.0.0.1".parse().unwrap(), "127.0.0.2".parse().unwrap()], ..local_only() };
    for _ in 0..5 {
        let e = svc.check_import_urls(&urls, &fetch).await.unwrap_err();
        assert!(matches!(e, AppError::UrlNotAllowed(_)), "{e}");
        assert!(e.to_string().starts_with("http://127.0.0.3/r/2: 127.0.0.3 resolves to a private"), "{e}");
    }
}
