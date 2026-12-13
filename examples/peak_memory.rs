//! Peak heap of single operations (plan 5.1): the zip export of a whole collection, one
//! generated picture, one picture upload. A counting global allocator records the bytes
//! allocated at the highest point while the operation runs, above what was allocated just
//! before it started (the fixture, the request body and the service's caches are not counted).
//! Every thread counts (tokio workers, the blocking pool, the stub image service), so the
//! number is what the process needed for the operation.
//!
//! ```text
//! DEV_DB=perf_bench dev/cargo.sh run -q --release --example peak_memory -- [--recipes N] [--pictures N] [--picture-bytes N]
//! ```
//!
//! Defaults: 2,500 recipes, 100 pictures of about 1 MB (noise JPEGs, which do not compress;
//! each with a thumbnail of about 40 KB). dev/BENCHMARKS.md ("Peak memory of single
//! operations") describes the rows.

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::json;
use simmer::config::Config;
use simmer::db;
use simmer::service::AppService;
use tower::ServiceExt;

struct Counting;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            let now = CURRENT.fetch_add(l.size(), Ordering::Relaxed) + l.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        CURRENT.fetch_sub(l.size(), Ordering::Relaxed);
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            if new > l.size() {
                let now = CURRENT.fetch_add(new - l.size(), Ordering::Relaxed) + (new - l.size());
                PEAK.fetch_max(now, Ordering::Relaxed);
            } else {
                CURRENT.fetch_sub(l.size() - new, Ordering::Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

const MIB: f64 = 1024.0 * 1024.0;

/// Peak heap above the starting point while `f` runs, and its result.
async fn peak_of<T>(f: impl std::future::Future<Output = T>) -> (f64, std::time::Duration, T) {
    let base = CURRENT.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    let t0 = Instant::now();
    let v = f.await;
    let took = t0.elapsed();
    let peak = PEAK.load(Ordering::Relaxed).saturating_sub(base);
    (peak as f64 / MIB, took, v)
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false", "-c", "user.name=bench", "-c", "user.email=bench@example.invalid"])
        .args(args)
        .output()
        .expect("git");
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

fn noise(w: u32, h: u32, seed: u32) -> image::RgbImage {
    let mut x: u32 = 0x9e37_79b9 ^ seed.wrapping_mul(2_654_435_761);
    image::RgbImage::from_fn(w, h, |_, _| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        image::Rgb([x as u8, (x >> 8) as u8, (x >> 16) as u8])
    })
}

fn jpeg(img: &image::RgbImage, q: u8) -> Vec<u8> {
    let mut buf = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, q).encode_image(img).unwrap();
    buf
}

fn png(img: &image::RgbImage) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    buf.into_inner()
}

fn arg(args: &[String], name: &str, default: usize) -> usize {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(|v| v.parse().expect("a number")).unwrap_or(default)
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let n_recipes = arg(&args, "--recipes", 2500);
    let n_pics = arg(&args, "--pictures", 100);
    let pic_bytes = arg(&args, "--picture-bytes", 1_000_000);
    let base_url = std::env::var("TEST_DATABASE_URL").expect("TEST_DATABASE_URL (dev/cargo.sh sets it)");

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (bare, seed) = (root.join("remote.git"), root.join("seed"));
    git(root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
    git(root, &["init", "-q", "-b", "main", seed.to_str().unwrap()]);
    // pictures: a side that gives about `pic_bytes` at quality 90 (noise: ~1.9 bytes per pixel)
    let side = ((pic_bytes as f64 / 1.9).sqrt() as u32).max(64);
    let mut pic_total = 0usize;
    let mut paths = vec![];
    for i in 0..n_pics {
        let img = noise(side, side, i as u32);
        let full = jpeg(&img, 90);
        let thumb = jpeg(&image::imageops::thumbnail(&img, 160, 160), 90);
        let hash = simmer::images::content_hash(&full);
        let rel = format!("images/{}/{hash}.jpg", &hash[..2]);
        std::fs::create_dir_all(seed.join("images").join(&hash[..2])).unwrap();
        std::fs::write(seed.join(&rel), &full).unwrap();
        std::fs::write(seed.join(rel.replace(".jpg", ".thumb.jpg")), &thumb).unwrap();
        pic_total += full.len() + thumb.len();
        paths.push(rel);
    }
    std::fs::create_dir_all(seed.join("recipes")).unwrap();
    let mut text_total = 0usize;
    for i in 0..n_recipes {
        let img = paths.get(i).map(|p| format!("image: {p}\n")).unwrap_or_default();
        let text = format!(
            "---\ntitle: Dish {i} with leeks\ndescription: A test dish number {i}, cooked slowly with butter and leeks until soft.\ntags: [test, t{}]\n{img}---\n\n\
             Melt @butter{{30%g}} in a #pot{{}}. Add @leeks{{3}}(sliced) and @potatoes{{400%g}}.\n\n\
             Pour in @water{{1%l}}, season with @salt{{}} and simmer ~{{20%minutes}}.\n\n\
             Blend until smooth, taste, and serve with @bread{{4%slices}} and @cream{{2%tbsp}}.\n",
            i % 20
        );
        text_total += text.len();
        std::fs::write(seed.join(format!("recipes/dish-{i:04}.cook")), text).unwrap();
    }
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "fixture"]);
    git(&seed, &["push", "-q", bare.to_str().unwrap(), "main"]);

    // the image service stub: one pre-built answer, served from shared bytes
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let answer: std::sync::Arc<std::sync::Mutex<axum::body::Bytes>> = Default::default();
    let a2 = answer.clone();
    let stub = axum::Router::new().route(
        "/v1/images/generations",
        axum::routing::post(move || {
            let body = a2.lock().unwrap().clone();
            async move { ([(header::CONTENT_TYPE, "application/json")], body) }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });

    let tempdb = db::testing::TempDatabase::create(&base_url, "peakmem").await.expect("a database");
    let mut cfg = Config::for_tests(&tempdb.url);
    cfg.data_dir = root.join("data");
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    cfg.repo_url = format!("file://{}", bare.display());
    cfg.repo_dir = root.join("clone");
    cfg.image_gen.base_url = Some(format!("{origin}/v1"));
    cfg.image_gen.model = Some("stub".into());
    cfg.ai.enabled = true; // the master switch of the AI features; no text model is configured, so the prompt is the template
    let svc = AppService::connect(cfg.clone()).await.expect("connect");
    svc.init_repo().await.expect("init_repo");
    let app = simmer::routes::api_router(svc.clone());

    println!("=== peak heap of single operations ===");
    println!("  commit      {}", String::from_utf8_lossy(&Command::new("git").args(["rev-parse", "--short", "HEAD"]).output().unwrap().stdout).trim());
    println!("  collection  {n_recipes} recipes ({:.1} MiB of text), {n_pics} pictures + thumbnails ({:.1} MiB)", text_total as f64 / MIB, pic_total as f64 / MIB);

    // 1. zip export through the route, the body read and dropped chunk by chunk
    for round in 0..2 {
        let (peak, took, len) = peak_of(async {
            let r = app.clone().oneshot(Request::builder().uri("/api/export").body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(r.status(), StatusCode::OK);
            let mut body = r.into_body();
            let mut len = 0usize;
            while let Some(f) = body.frame().await {
                if let Ok(d) = f.unwrap().into_data() {
                    len += d.len();
                }
            }
            len
        })
        .await;
        println!("  GET /api/export (zip)            peak {peak:7.1} MiB  ({:.1} MiB zip, {took:.2?}){}", len as f64 / MIB, if round == 0 { "  [first run]" } else { "" });
    }

    // 2. one generated picture, typical (1536x1024 PNG) and large (a PNG near the 32 MiB cap)
    for (label, w, h) in [("1536x1024 PNG", 1536u32, 1024u32), ("3000x2800 PNG", 3000, 2800)] {
        let pic = png(&noise(w, h, w));
        use base64::Engine;
        let envelope = json!({ "created": 1, "data": [{ "b64_json": base64::engine::general_purpose::STANDARD.encode(&pic) }] }).to_string();
        let env_len = envelope.len();
        *answer.lock().unwrap() = axum::body::Bytes::from(envelope);
        let req: simmer::imagegen::GenerateRequest = serde_json::from_value(json!({ "draft": { "title": format!("Leek soup {w}"), "body": "Melt @butter{30%g}. Add @leeks{3}." } })).unwrap();
        let (peak, took, res) = peak_of(svc.generate_image(req)).await;
        let res = res.expect("generate_image");
        println!(
            "  generate_image ({label}, {:.1} MiB, answer {:.1} MiB)  peak {peak:7.1} MiB  ({took:.2?}; stored {} bytes)",
            pic.len() as f64 / MIB,
            env_len as f64 / MIB,
            res.bytes
        );
    }

    // 3. one picture upload of about 3 MB through the route
    // just under the default IMAGE_MAX_BYTES (3 MiB)
    let pic = [95u8, 92, 90, 85, 80, 70].iter().map(|q| jpeg(&noise(1250, 1250, 7), *q)).find(|b| b.len() <= 3_000_000).unwrap();
    let body = {
        use base64::Engine;
        json!({ "media_type": "image/jpeg", "data": base64::engine::general_purpose::STANDARD.encode(&pic) }).to_string()
    };
    let body = axum::body::Bytes::from(body);
    let (peak, took, st) = peak_of(async {
        let r = app
            .clone()
            .oneshot(Request::builder().method("POST").uri("/api/images").header(header::CONTENT_TYPE, "application/json").body(Body::from(body.clone())).unwrap())
            .await
            .unwrap();
        let st = r.status();
        let _ = r.into_body().collect().await;
        st
    })
    .await;
    assert!(st.is_success(), "{st}");
    println!("  POST /api/images ({:.1} MiB JPEG)   peak {peak:7.1} MiB  ({took:.2?})", pic.len() as f64 / MIB);

    svc.pool.close().await;
    tempdb.remove().await;
}
