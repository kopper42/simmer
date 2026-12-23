//! The limit on decoded pictures (finding S15, docs/IMAGES.md "Decode limits"): a picture over
//! `MAX_DECODE_PIXELS` is refused from its header, before anything is decoded, on every path
//! that decodes; a picture stored as sent stays stored and served, only the server's own work on
//! it (its thumbnail, keeping it as an original picture) is passed over with a message naming
//! the limit.
//!
//! The over-limit picture is a one-colour 8192 x 8192 PNG of a few kilobytes, built here without
//! its pixels in memory (a palette picture of 1 bit per pixel): decoded to RGB8 it would be
//! 201 MB. The tests never allocate that: the refusal comes from the header. (The AI picture
//! path, which answers 502 for such an answer of the service, is covered by tests/imagegen.rs,
//! "huge".)
//!
//! Throwaway bare repositories and `TEST_DATABASE_URL` (the database tests skip when it is
//! unset); the model is a local OpenAI-style stub on 127.0.0.1.

mod common;

use std::io::{Cursor, Write};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::backup::Source;
use simmer::config::Config;
use simmer::draft::{DraftAnswer, DraftRequest};
use simmer::models::BulkOptions;
use simmer::service::{AppService, BackupImportRequest, ImportRights};
use tokio::net::TcpListener;
use tower::ServiceExt;

const LIMIT_MESSAGE: &str = "the picture is 67.1 megapixels (8192x8192); the server reads pictures up to 40 megapixels. Make it smaller and try again";

/// A PNG of `w` x `h` in one colour (1-bit palette), its rows compressed one by one.
fn one_colour_png(w: u32, h: u32, colour: [u8; 3]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(ty);
        out.extend(data);
        let mut crc = flate2::Crc::new();
        crc.update(ty);
        crc.update(data);
        out.extend(crc.sum().to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = vec![];
    ihdr.extend(w.to_be_bytes());
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([1, 3, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"PLTE", &colour);
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
    let row = vec![0u8; 1 + (w as usize).div_ceil(8)];
    for _ in 0..h {
        z.write_all(&row).unwrap();
    }
    chunk(&mut out, b"IDAT", &z.finish().unwrap());
    chunk(&mut out, b"IEND", &[]);
    out
}

fn huge() -> Vec<u8> {
    one_colour_png(8192, 8192, [200, 120, 40])
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn path_of(bytes: &[u8], ext: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = hex::encode(Sha256::digest(bytes));
    format!("images/{}/{h}.{ext}", &h[..2])
}

fn thumb_of(full: &str) -> String {
    let (stem, _) = full.rsplit_once('.').unwrap();
    format!("{stem}.thumb.jpg")
}

fn recipe(title: &str, image: &str) -> String {
    format!("---\ntitle: {title}\nimage: {image}\n---\n\nBoil @water{{1%l}}.\n")
}

fn encoded(img: &image::RgbImage, fmt: image::ImageFormat) -> Vec<u8> {
    let mut c = Cursor::new(vec![]);
    img.write_to(&mut c, fmt).unwrap();
    c.into_inner()
}

fn big(w: u32, h: u32, shade: u8) -> Vec<u8> {
    encoded(&image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, shade])), image::ImageFormat::Jpeg)
}

impl Fx {
    async fn call(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
        let mut b = Request::builder().method(method).uri(uri);
        if body.is_some() {
            b = b.header("content-type", "application/json");
        }
        let req = b.body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty)).unwrap();
        let resp = simmer::routes::api_router(self.svc.clone()).oneshot(req).await.unwrap();
        let st = resp.status();
        (st, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    fn remote_has(&self, path: &str) -> bool {
        git_ok(&self.bare, &["cat-file", "-e", &format!("main:{path}")]).is_some()
    }

    fn remote_bytes(&self, path: &str) -> Vec<u8> {
        std::process::Command::new("git").arg("-C").arg(&self.bare).args(["cat-file", "blob", &format!("main:{path}")]).output().unwrap().stdout
    }
}

#[test]
fn the_test_picture_is_small_on_the_wire_and_over_the_limit() {
    let png = huge();
    assert!(png.len() < 300_000, "{} bytes", png.len());
    assert_eq!(simmer::images::dimensions(&png), Some((8192, 8192)));
    assert_eq!(simmer::imagegen::plan_decode(&png).unwrap_err(), LIMIT_MESSAGE);
    // the thumbnail maker refuses it without decoding it
    let before = simmer::imagegen::decodes_started();
    assert_eq!(simmer::imagegen::thumbnail(&png, 307_200).unwrap_err(), LIMIT_MESSAGE);
    assert_eq!(simmer::imagegen::decodes_started(), before);
}

#[tokio::test]
async fn an_upload_over_the_limit_is_stored_and_served_as_sent_without_a_thumbnail() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let png = huge();
    let path = path_of(&png, "png");
    let (st, body) = fx.call("POST", "/api/images", Some(json!({"media_type": "image/png", "data": b64(&png)}))).await;
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v, json!({"path": path, "thumb": null, "bytes": png.len(), "width": 8192, "height": 8192, "pending": true}));
    // served from the pending area as it came
    let (st, served) = fx.call("GET", &format!("/{path}"), None).await;
    assert_eq!((st, served == png), (StatusCode::OK, true));
    // saved with a recipe: committed as sent, served from the repository, no thumbnail
    let r = fx.svc.create_recipe_opts(cook(&recipe("Huge", &path)), key("huge-save")).await.unwrap();
    assert!(r.indexed);
    assert_eq!(fx.remote_bytes(&path), png);
    assert!(!fx.remote_has(&thumb_of(&path)));
    let (st, served) = fx.call("GET", &format!("/{path}"), None).await;
    assert_eq!((st, served == png), (StatusCode::OK, true), "a stored picture over the limit is still served");

    // make-thumbnails: passed over as too large, the run goes on and makes the others
    let other = big(1200, 900, 7);
    let other_path = path_of(&other, "jpg");
    let (st, _) = fx.call("POST", "/api/images", Some(json!({"media_type": "image/jpeg", "data": b64(&other), "thumb": {"media_type": "image/jpeg", "data": b64(&big(480, 360, 8))}}))).await;
    assert_eq!(st, StatusCode::CREATED);
    fx.svc.create_recipe_opts(cook(&recipe("Other", &other_path)), key("other-save")).await.unwrap();
    // a picture pushed by hand without a thumbnail
    let plain = big(1000, 700, 9);
    let plain_path = path_of(&plain, "jpg");
    fx.push_file(&plain_path, &plain);
    for dry_run in [true, false] {
        let r = fx.svc.make_thumbnails(dry_run).await.unwrap();
        let skipped: Vec<(String, &str, String, Option<u32>)> = r.skipped.iter().map(|s| (s.path.clone(), s.reason, s.why.clone(), s.width)).collect();
        assert_eq!(skipped, vec![(path.clone(), "too_large", LIMIT_MESSAGE.to_string(), Some(8192))], "dry run {dry_run}");
        assert_eq!(r.made.iter().map(|m| m.path.clone()).collect::<Vec<_>>(), vec![plain_path.clone()], "dry run {dry_run}");
        assert_eq!(r.commit.is_some(), !dry_run);
    }
    assert!(fx.remote_has(&thumb_of(&plain_path)));
    assert!(!fx.remote_has(&thumb_of(&path)));
    let (st, served) = fx.call("GET", &format!("/{path}"), None).await;
    assert_eq!((st, served == png), (StatusCode::OK, true));
}

impl Fx {
    /// Commit `bytes` at `path` straight to the remote, as a push to the git server would, and
    /// sync.
    fn push_file(&self, path: &str, bytes: &[u8]) {
        let work = self.tmp.path().join("push-work");
        let _ = std::fs::remove_dir_all(&work);
        git_ok(self.tmp.path(), &["clone", "-q", self.bare.to_str().unwrap(), work.to_str().unwrap()]).expect("clone");
        let file = work.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, bytes).unwrap();
        git_ok(&work, &["add", path]).expect("add");
        git_ok(&work, &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "by hand"]).expect("commit");
        git_ok(&work, &["push", "-q", "origin", "HEAD:main"]).expect("push");
    }
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    for (n, b) in entries {
        w.start_file(*n, o).unwrap();
        w.write_all(b).unwrap();
    }
    w.finish().unwrap().into_inner()
}

#[tokio::test]
async fn an_import_carries_a_picture_over_the_limit_without_a_thumbnail() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    let png = huge();
    let path = path_of(&png, "png");
    let ok = big(1400, 1050, 60);
    let ok_path = path_of(&ok, "jpg");
    let (a, b) = (recipe("Huge", &path), recipe("Fine", &ok_path));
    let archive = zip_of(&[("huge.cook", a.as_bytes()), ("fine.cook", b.as_bytes()), (path.as_str(), &png), (ok_path.as_str(), &ok)]);
    let pending = fx.svc.import_staging().begin().unwrap();
    let raw = pending.raw_path(0);
    std::fs::write(&raw, &archive).unwrap();
    let staged = fx.svc.stage_import(pending, vec![Source { name: "recipes.zip".into(), path: raw }]).await.unwrap();
    let p = fx.svc.backup_import(&staged.id, BackupImportRequest::default(), ImportRights::all(), BulkOptions { preview: true, ..Default::default() }).await.unwrap();
    assert_eq!(p.summary.failed, 0, "{:?}", p.items);
    let r = fx.svc.backup_import(&staged.id, BackupImportRequest::default(), ImportRights::all(), with_token(&p.preview_token.clone().unwrap())).await.unwrap();
    assert!(r.commit.is_some() && r.indexed, "{r:?}");
    assert_eq!(fx.remote_bytes(&path), png, "imported as it came");
    assert!(!fx.remote_has(&thumb_of(&path)), "no thumbnail for the picture over the limit");
    assert!(fx.remote_has(&thumb_of(&ok_path)), "the other picture gets its thumbnail");
    let (st, served) = fx.call("GET", &format!("/{path}"), None).await;
    assert_eq!((st, served == png), (StatusCode::OK, true));
}

// ----- a picture draft keeps its pictures as original pictures ---------------------------------

struct Model {
    url: String,
    #[allow(dead_code)]
    bodies: Arc<Mutex<Vec<Value>>>,
}

async fn model_server() -> Model {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let b = bodies.clone();
    let answer = json!({"recipe": {"title": "Card Soup", "description": null, "servings": 2, "prep_minutes": null, "cook_minutes": null,
        "source": null, "tags": [], "categories": [], "body": "Boil @water{1%l}.\n"}, "warnings": []});
    let app = axum::Router::new()
        .route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let (b, answer) = (b.clone(), answer.clone());
                async move {
                    b.lock().unwrap().push(body);
                    let text = json!({"choices": [{"message": {"role": "assistant", "content": answer.to_string()}}]}).to_string();
                    (StatusCode::OK, [("content-type", "application/json")], text)
                }
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { url: format!("http://{addr}/v1"), bodies }
}

fn ai_service(fx: &Fx, model: &Model) -> AppService {
    let mut cfg: Config = fx.cfg.clone();
    cfg.llm_base_url = model.url.clone();
    cfg.llm_base_url_fallback = String::new();
    cfg.llm_vision_model = Some("vision-test".into());
    fx.service_with(cfg)
}

#[tokio::test]
async fn a_picture_draft_does_not_keep_a_picture_over_the_limit_and_says_why() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    let model = model_server().await;
    let svc = ai_service(&fx, &model);
    let fine = big(1200, 900, 3);
    let req: DraftRequest = serde_json::from_value(json!({"source": "image", "images": [
        {"media_type": "image/png", "data": b64(&huge())},
        {"media_type": "image/jpeg", "data": b64(&fine)},
    ]}))
    .unwrap();
    let DraftAnswer::Draft(r) = svc.draft_recipe(req).await.unwrap() else { panic!("a draft") };
    assert_eq!(r.draft.source_images.len(), 1, "the other picture is kept: {:?}", r.draft.source_images);
    assert!(r.warnings.contains(&format!("Picture 1 was not kept with the recipe: {LIMIT_MESSAGE}.")), "{:?}", r.warnings);
}
