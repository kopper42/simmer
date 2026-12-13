//! Measurements of the import from web addresses (plan 5.2), not tests: run by hand with
//! `cargo test --test import_urls_bench -- --ignored --nocapture --test-threads 1`.
//! Local stubs only (pages on 127.0.0.x, names from /etc/hosts and the dev network); the
//! numbers depend on the machine and on whatever else runs there, so they are indicative.

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use simmer::draft::fetch::FetchSettings;
use tokio::net::TcpListener;

fn open_fetch() -> FetchSettings {
    FetchSettings { max_bytes: 2 * 1024 * 1024, timeout: Duration::from_secs(10), allow_private: true, extra_allowed: vec![] }
}

/// `check_import_urls` for 1,000 addresses on three host names that resolve without the
/// public internet.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn bench_check_1000_addresses() {
    let tmp = tempfile::tempdir().unwrap();
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(200)).connect_lazy(url).unwrap().into();
    let mut cfg = simmer::config::Config::for_tests(url);
    cfg.data_dir = tmp.path().to_path_buf();
    cfg.repo_dir = tmp.path().join("repo");
    cfg.security.import_urls_max = 1000;
    cfg.security.import_max_files = 1000;
    let svc = simmer::service::AppService::from_parts(pool, cfg);
    let me = std::fs::read_to_string("/etc/hostname").unwrap_or_default().trim().to_string();
    let mut hosts = vec!["localhost".to_string()];
    for h in [me.as_str(), "recipe-dev-pg"] {
        if !h.is_empty() && tokio::net::lookup_host((h, 80)).await.is_ok() {
            hosts.push(h.to_string());
        }
    }
    let urls: Vec<String> = (0..1000).map(|i| format!("http://{}/recipe/{i}", hosts[i % hosts.len()])).collect();
    let fetch = open_fetch();
    let mut times = vec![];
    for _ in 0..5 {
        let t = Instant::now();
        let (ok, dup) = svc.check_import_urls(&urls, &fetch).await.unwrap();
        times.push(t.elapsed());
        assert_eq!((ok.len(), dup.len()), (1000, 0));
    }
    times.sort();
    println!("BENCH check_import_urls 1000 addresses on {} hosts {:?}: min {:?} median {:?} max {:?}", hosts.len(), hosts, times[0], times[2], times[4]);
}

/// Counts `progress.json` replacements (a rename onto the name) in one directory.
struct WriteCounter {
    n: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl WriteCounter {
    fn watch(dir: &std::path::Path) -> Self {
        let n: Arc<AtomicUsize> = Arc::default();
        let stop: Arc<AtomicBool> = Arc::default();
        let c = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()).unwrap();
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(fd >= 0);
        let wd = unsafe { libc::inotify_add_watch(fd, c.as_ptr(), libc::IN_MOVED_TO) };
        assert!(wd >= 0);
        let (n2, s2) = (n.clone(), stop.clone());
        let th = std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                let r = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                if r > 0 {
                    let mut off = 0usize;
                    while off < r as usize {
                        let ev = unsafe { &*(buf.as_ptr().add(off) as *const libc::inotify_event) };
                        let name_len = ev.len as usize;
                        let name = &buf[off + std::mem::size_of::<libc::inotify_event>()..off + std::mem::size_of::<libc::inotify_event>() + name_len];
                        if name.starts_with(b"progress.json\0") || name == b"progress.json" {
                            n2.fetch_add(1, Ordering::SeqCst);
                        }
                        off += std::mem::size_of::<libc::inotify_event>() + name_len;
                    }
                } else if s2.load(Ordering::SeqCst) {
                    break;
                } else {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            unsafe { libc::close(fd) };
        });
        WriteCounter { n, stop, th: Some(th) }
    }

    fn finish(mut self) -> usize {
        std::thread::sleep(Duration::from_millis(50));
        self.stop.store(true, Ordering::SeqCst);
        self.th.take().unwrap().join().unwrap();
        self.n.load(Ordering::SeqCst)
    }
}

/// A page server on `ip`: `/r/{i}` is a schema.org recipe page named after `i` with a
/// picture, every answer after `delay`. `max_at_once` is the most requests answered at the
/// same time (over all servers sharing it).
async fn bench_server(ip: &str, delay: Duration, now: Arc<AtomicUsize>, max_at_once: Arc<AtomicUsize>) -> Option<String> {
    use axum::routing::get;
    let listener = TcpListener::bind(format!("{ip}:0")).await.ok()?;
    let port = listener.local_addr().unwrap().port();
    let jpg = std::fs::read(format!("{}/tests/fixtures/images/a.jpg", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let app = axum::Router::new()
        .route(
            "/r/{i}",
            get(|axum::extract::Path(i): axum::extract::Path<String>| async move {
                let page = format!(
                    r#"<!doctype html><html><head><title>R {i}</title><script type="application/ld+json">{{"@context":"https://schema.org","@type":"Recipe","name":"Bench Recipe {i}","image":"/pic.jpg","recipeYield":"2","recipeIngredient":["2 cups flour","1 egg"],"recipeInstructions":[{{"@type":"HowToStep","text":"Mix the flour and the egg."}},{{"@type":"HowToStep","text":"Bake for 20 minutes."}}]}}</script></head><body>x</body></html>"#
                );
                ([("content-type", "text/html; charset=utf-8")], page)
            }),
        )
        .route("/pic.jpg", get(move || async move { ([("content-type", "image/jpeg")], jpg.clone()) }))
        .layer(axum::middleware::from_fn(move |req: axum::extract::Request, next: axum::middleware::Next| {
            let (now, max) = (now.clone(), max_at_once.clone());
            async move {
                let at = now.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(at, Ordering::SeqCst);
                tokio::time::sleep(delay).await;
                let r = next.run(req).await;
                now.fetch_sub(1, Ordering::SeqCst);
                r
            }
        }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Some(format!("http://{ip}:{port}"))
}

async fn bench_batch(hosts: &[&str]) {
    let _guard = DB_LOCK.lock().await;
    let Some(fx) = Fx::with(&[("soup.cook", "---\ntitle: Soup\n---\n\nBoil @water{1%l}.\n")], |c| c.drafts.url_allow_private = true).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let (now, max): (Arc<AtomicUsize>, Arc<AtomicUsize>) = Default::default();
    let mut bases = vec![];
    for h in hosts {
        bases.push(bench_server(h, Duration::from_millis(100), now.clone(), max.clone()).await.expect("bind"));
    }
    let urls: Vec<String> = (0..50).map(|i| format!("{}/r/{i}", bases[i % bases.len()])).collect();
    let t = Instant::now();
    let v = fx.svc.start_url_import_with(urls, open_fetch()).await.unwrap();
    let id = v["upload"]["id"].as_str().unwrap().to_string();
    let counter = WriteCounter::watch(&fx.svc.import_staging().dir().join(&id));
    let p = loop {
        let p = fx.svc.url_import_progress(&id).unwrap();
        if p.state != "reading" {
            break p;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let wall = t.elapsed();
    let writes = counter.finish();
    assert_eq!(p.state, "ready", "{p:?}");
    assert!(p.items.iter().all(|i| i.status == "done"), "{p:?}");
    println!(
        "BENCH batch of 50 schema.org pages (100 ms per response, page + picture) on {} host(s): wall {:?}, progress.json writes after the start {}, most requests at once {}",
        hosts.len(),
        wall,
        writes,
        max.load(Ordering::SeqCst)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn bench_batch_50_one_host() {
    bench_batch(&["127.0.0.1"]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn bench_batch_50_three_hosts() {
    bench_batch(&["127.0.0.1", "127.0.0.2", "127.0.0.3"]).await;
}
