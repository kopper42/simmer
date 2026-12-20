//! Thumbnails the server makes (docs/IMAGES.md, "Thumbnails"): an upload without `thumb`, a
//! picture a URL draft fetches, a picture an import carries, and `make-thumbnails` for the
//! pictures already in the repository.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset); no network
//! (the draft page is a stub on 127.0.0.1).

use std::io::{Cursor, Write};
use std::process::Command;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::backup::Source;
use simmer::models::{BulkOptions, ListQuery};
use simmer::service::{BackupImportRequest, ImportRights};
use tower::ServiceExt;

mod common;
use common::*;

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn sha256(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(b))
}

fn encoded(img: &image::RgbImage, fmt: image::ImageFormat) -> Vec<u8> {
    let mut c = Cursor::new(vec![]);
    img.write_to(&mut c, fmt).unwrap();
    c.into_inner()
}

/// A picture larger than a thumbnail; `shade` makes each one different.
fn big(w: u32, h: u32, shade: u8, fmt: image::ImageFormat) -> Vec<u8> {
    encoded(&image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, shade])), fmt)
}

fn small_fixture() -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/images/a.jpg", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Repository path of picture bytes with this extension.
fn path_of(bytes: &[u8], ext: &str) -> String {
    let h = sha256(bytes);
    format!("images/{}/{h}.{ext}", &h[..2])
}

fn thumb_of(full: &str) -> String {
    let (stem, _) = full.rsplit_once('.').unwrap();
    format!("{stem}.thumb.jpg")
}

fn recipe(title: &str, image: &str) -> String {
    format!("---\ntitle: {title}\nimage: {image}\n---\n\nBoil @water{{1%l}}.\n")
}

impl Fx {
    fn router(&self) -> axum::Router {
        simmer::routes::api_router(self.svc.clone())
    }

    async fn post_image(&self, body: Value) -> (StatusCode, Value) {
        let req = Request::builder().method("POST").uri("/api/images").header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
        let resp = self.router().oneshot(req).await.unwrap();
        let st = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn fetch(&self, uri: &str) -> (StatusCode, Vec<u8>) {
        let resp = self.router().oneshot(Request::builder().method("GET").uri(uri).body(Body::empty()).unwrap()).await.unwrap();
        let st = resp.status();
        (st, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    fn remote_has(&self, path: &str) -> bool {
        Command::new("git").arg("-C").arg(&self.bare).args(["cat-file", "-e", &format!("main:{path}")]).status().unwrap().success()
    }

    fn remote_bytes(&self, path: &str) -> Vec<u8> {
        Command::new("git").arg("-C").arg(&self.bare).args(["cat-file", "blob", &format!("main:{path}")]).output().unwrap().stdout
    }

    fn pending_files(&self) -> Vec<String> {
        let mut v: Vec<String> =
            std::fs::read_dir(self.cfg.pending_dir()).map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    /// `thumb_url` of each listed recipe's main picture, by title.
    async fn listed_thumbs(&self) -> Vec<(String, Option<String>)> {
        let mut v: Vec<(String, Option<String>)> =
            self.svc.list_recipes(ListQuery::default()).await.unwrap().recipes.into_iter().map(|r| (r.title.clone(), r.image.and_then(|i| i.thumb_url))).collect();
        v.sort();
        v
    }
}

/// A thumbnail the server made: a JPEG of at most 480 px.
fn assert_made_thumbnail(bytes: &[u8], want: (u32, u32)) {
    assert_eq!(simmer::images::sniff(bytes), Some(simmer::images::MediaType::Jpeg));
    assert_eq!(simmer::images::dimensions(bytes), Some(want));
}

// ----- uploads ---------------------------------------------------------------------------------

#[tokio::test]
async fn an_upload_without_a_thumbnail_gets_one_and_a_clients_thumbnail_wins() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    // a large picture without `thumb`: the server makes a JPEG thumbnail; the picture is kept as sent
    let pic = big(1200, 900, 10, image::ImageFormat::Png);
    let path = path_of(&pic, "png");
    let (st, v) = fx.post_image(json!({"media_type": "image/png", "data": b64(&pic)})).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v, json!({"path": path, "thumb": thumb_of(&path), "bytes": pic.len(), "width": 1200, "height": 900, "pending": true}));
    let (st, full) = fx.fetch(&format!("/{path}")).await;
    assert_eq!((st, full == pic), (StatusCode::OK, true), "the picture is stored as it came");
    let (st, thumb) = fx.fetch(&format!("/{}", thumb_of(&path))).await;
    assert_eq!(st, StatusCode::OK);
    assert_made_thumbnail(&thumb, (480, 360));
    // sent again, with or without a thumbnail: the one thumbnail it has is kept
    let (_, again) = fx.post_image(json!({"media_type": "image/png", "data": b64(&pic), "thumb": {"media_type": "image/jpeg", "data": b64(&small_fixture())}})).await;
    assert_eq!(again["thumb"], json!(thumb_of(&path)));
    assert_eq!(fx.fetch(&format!("/{}", thumb_of(&path))).await.1, thumb);

    // with `thumb`: the client's thumbnail is kept as it was sent
    let pic2 = big(1000, 1000, 20, image::ImageFormat::Jpeg);
    let path2 = path_of(&pic2, "jpg");
    let client_thumb = big(300, 300, 99, image::ImageFormat::Png);
    let (st, v) = fx.post_image(json!({"media_type": "image/jpeg", "data": b64(&pic2), "thumb": {"media_type": "image/png", "data": b64(&client_thumb)}})).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let (stem, _) = path2.rsplit_once('.').unwrap();
    assert_eq!(v["thumb"], json!(format!("{stem}.thumb.png")));
    assert_eq!(fx.fetch(&format!("/{stem}.thumb.png")).await.1, client_thumb);

    // a small, light picture is its own thumbnail; a picture that cannot be decoded is kept without one
    let (_, v) = fx.post_image(json!({"media_type": "image/jpeg", "data": b64(&small_fixture())})).await;
    assert_eq!(v["thumb"], Value::Null);
    let mut damaged = big(1000, 800, 30, image::ImageFormat::Png);
    damaged.truncate(damaged.len() / 2);
    let (st, v) = fx.post_image(json!({"media_type": "image/png", "data": b64(&damaged)})).await;
    assert_eq!((st, &v["thumb"]), (StatusCode::CREATED, &Value::Null), "{v}");

    // saving a recipe commits the made thumbnail with the picture
    let r = fx.svc.create_recipe_opts(cook(&recipe("Soup", &path)), key("thumb-save")).await.unwrap();
    assert!(r.indexed);
    assert!(fx.remote_has(&path) && fx.remote_has(&thumb_of(&path)));
    assert_eq!(fx.remote_bytes(&path), pic);
    let listed = fx.listed_thumbs().await;
    assert!(listed[0].1.as_deref().is_some_and(|u| u.starts_with(&format!("/{}?v=", thumb_of(&path)))), "{listed:?}");
}

// ----- drafts ----------------------------------------------------------------------------------

#[tokio::test]
async fn a_url_drafts_picture_has_a_thumbnail() {
    use axum::routing::get;
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    let pic = big(1600, 1000, 40, image::ImageFormat::Jpeg);
    let path = path_of(&pic, "jpg");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let page = r#"<html><head><script type="application/ld+json">{"@type":"Recipe","name":"Pancakes","image":"/pic.jpg","recipeIngredient":["2 eggs"],"recipeInstructions":[{"@type":"HowToStep","text":"Beat the eggs."}]}</script></head></html>"#;
    let served = pic.clone();
    let app = axum::Router::new()
        .route("/page", get(move || async move { ([("content-type", "text/html")], page) }))
        .route("/pic.jpg", get(move || async move { ([("content-type", "image/jpeg")], served) }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let settings = simmer::draft::fetch::FetchSettings { max_bytes: 4 << 20, timeout: std::time::Duration::from_secs(5), allow_private: false, extra_allowed: vec!["127.0.0.1".parse().unwrap()] };
    let req: simmer::draft::DraftRequest = serde_json::from_value(json!({"source": "url", "url": format!("http://{addr}/page")})).unwrap();
    let d = fx.svc.draft_recipe_with(req, settings).await.unwrap().into_draft().expect("a draft");
    assert_eq!(d.draft.image.as_deref(), Some(path.as_str()), "{:?}", d.warnings);
    let h = sha256(&pic);
    assert_eq!(fx.pending_files(), vec![format!("{h}.jpg"), format!("{h}.thumb.jpg")]);
    let v = serde_json::to_value(&d).unwrap();
    assert_eq!(v["preview"]["image"]["thumb_url"], json!(format!("/{}", thumb_of(&path))));
    let (st, thumb) = fx.fetch(&format!("/{}", thumb_of(&path))).await;
    assert_eq!(st, StatusCode::OK);
    assert_made_thumbnail(&thumb, (480, 300));
    fx.svc.create_recipe_opts(d.draft.to_input(), key("draft-thumb")).await.unwrap();
    assert!(fx.remote_has(&path) && fx.remote_has(&thumb_of(&path)));
}

// ----- imports ---------------------------------------------------------------------------------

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
async fn an_imported_picture_without_a_thumbnail_gets_one_in_the_same_commit() {
    let _g = DB_LOCK.lock().await;
    // the collection already has picture `kept` with a thumbnail of another type
    let kept = big(900, 600, 50, image::ImageFormat::Jpeg);
    let kept_path = path_of(&kept, "jpg");
    let (kept_stem, _) = kept_path.rsplit_once('.').unwrap();
    let kept_thumb = format!("{kept_stem}.thumb.png");
    let Some(fx) = Fx::with(&[("old.cook", recipe("Old", &kept_path).as_bytes()), (kept_path.as_str(), &kept), (kept_thumb.as_str(), &big(48, 32, 1, image::ImageFormat::Png))], |c| {
        // the made thumbnails are not held by the import's limits
        c.security.import_unpacked_max_bytes = 200_000;
    })
    .await
    else {
        return;
    };
    let pic = big(1400, 1050, 60, image::ImageFormat::Jpeg);
    let path = path_of(&pic, "jpg");
    let small = small_fixture();
    let small_path = path_of(&small, "jpg");
    let soup = recipe("Soup", &path);
    let tiny = recipe("Tiny", &small_path);
    let again = recipe("Again", &kept_path);
    let archive = zip_of(&[
        ("soup.cook", soup.as_bytes()),
        ("tiny.cook", tiny.as_bytes()),
        ("again.cook", again.as_bytes()),
        (path.as_str(), &pic),
        (small_path.as_str(), &small),
        (kept_path.as_str(), &kept),
    ]);
    assert!(archive.len() < 200_000);
    let pending = fx.svc.import_staging().begin().unwrap();
    let raw = pending.raw_path(0);
    std::fs::write(&raw, &archive).unwrap();
    let staged = fx.svc.stage_import(pending, vec![Source { name: "recipes.zip".into(), path: raw }]).await.unwrap();
    assert_eq!(staged.pictures.len(), 3, "the upload as it came: {:?}", staged.pictures);
    let p = fx.svc.backup_import(&staged.id, BackupImportRequest::default(), ImportRights::all(), BulkOptions { preview: true, ..Default::default() }).await.unwrap();
    assert_eq!(p.summary.failed, 0, "{:?}", p.items);
    let token = p.preview_token.clone().unwrap();
    let r = fx.svc.backup_import(&staged.id, BackupImportRequest::default(), ImportRights::all(), with_token(&token)).await.unwrap();
    assert!(r.commit.is_some() && r.indexed, "{r:?}");
    let mut status = fx.last_commit_status();
    status.sort();
    let mut want = vec![
        "A again.cook".to_string(),
        format!("A {path}"),
        format!("A {}", thumb_of(&path)),
        "A soup.cook".into(),
        format!("A {small_path}"),
        "A tiny.cook".into(),
    ];
    want.sort();
    assert_eq!(status, want, "one commit: the made thumbnail beside its picture; none for the small picture, no second one for `kept`");
    assert_eq!(fx.remote_bytes(&path), pic, "the picture is written as it came");
    assert_made_thumbnail(&fx.remote_bytes(&thumb_of(&path)), (480, 360));
    let listed = fx.listed_thumbs().await;
    let soup_thumb = listed.iter().find(|(t, _)| t == "Soup").and_then(|(_, u)| u.clone()).unwrap();
    assert!(soup_thumb.starts_with(&format!("/{}?v=", thumb_of(&path))), "{soup_thumb}");
}

// ----- make-thumbnails -------------------------------------------------------------------------

#[tokio::test]
async fn make_thumbnails_adds_the_missing_ones_in_one_commit() {
    let _g = DB_LOCK.lock().await;
    let one = big(2000, 1500, 70, image::ImageFormat::Jpeg);
    let two = big(800, 1600, 80, image::ImageFormat::Png);
    let has = big(1000, 500, 90, image::ImageFormat::Jpeg);
    let small = small_fixture();
    let mut damaged = big(1000, 800, 100, image::ImageFormat::Png);
    damaged.truncate(damaged.len() / 2);
    let unused = big(700, 700, 110, image::ImageFormat::Jpeg);
    let (p1, p2, p3, p4, p5, p6) = (path_of(&one, "jpg"), path_of(&two, "png"), path_of(&has, "jpg"), path_of(&small, "jpg"), path_of(&damaged, "png"), path_of(&unused, "jpg"));
    let has_thumb = big(480, 240, 1, image::ImageFormat::Jpeg);
    let files: Vec<(String, Vec<u8>)> = vec![
        ("one.cook".into(), recipe("One", &p1).into_bytes()),
        ("two.cook".into(), recipe("Two", &p2).into_bytes()),
        ("has.cook".into(), recipe("Has", &p3).into_bytes()),
        ("small.cook".into(), recipe("Small", &p4).into_bytes()),
        ("damaged.cook".into(), recipe("Damaged", &p5).into_bytes()),
        (p1.clone(), one.clone()),
        (p2.clone(), two.clone()),
        (p3.clone(), has.clone()),
        (thumb_of(&p3), has_thumb.clone()),
        (p4.clone(), small.clone()),
        (p5.clone(), damaged.clone()),
        (p6.clone(), unused.clone()),
    ];
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (p.as_str(), b.as_slice())).collect();
    let Some(fx) = Fx::with(&refs, |_| {}).await else { return };
    let listed = fx.listed_thumbs().await;
    assert_eq!(listed.iter().filter(|(_, t)| t.is_some()).count(), 1, "only `has` has a thumbnail: {listed:?}");

    // dry run: lists, changes nothing
    let n = fx.commit_count();
    let dry = fx.svc.make_thumbnails(true).await.unwrap();
    assert!(dry.dry_run && dry.commit.is_none());
    let made = |r: &simmer::service::images::ThumbnailsReport| r.made.iter().map(|m| (m.path.clone(), m.thumb.clone(), m.bytes, m.width, m.height)).collect::<Vec<_>>();
    let mut want = vec![
        (p1.clone(), thumb_of(&p1), one.len() as u64, 2000, 1500),
        (p2.clone(), thumb_of(&p2), two.len() as u64, 800, 1600),
        (p6.clone(), thumb_of(&p6), unused.len() as u64, 700, 700),
    ];
    want.sort();
    assert_eq!(made(&dry), want);
    let skipped: Vec<(String, &str)> = dry.skipped.iter().map(|s| (s.path.clone(), s.reason)).collect();
    let mut want_skipped = vec![(p4.clone(), "small"), (p5.clone(), "unreadable")];
    want_skipped.sort();
    assert_eq!(skipped, want_skipped);
    assert_eq!(dry.skipped.iter().find(|s| s.path == p5).map(|s| (s.width, s.height)), Some((Some(1000), Some(800))));
    assert_eq!(fx.commit_count(), n, "a dry run changes nothing");

    // the run: one commit with the trailer, pictures untouched
    let real = fx.svc.make_thumbnails(false).await.unwrap();
    assert_eq!(made(&real), want);
    assert_eq!(real.skipped.len(), 2);
    assert_eq!(real.commit.as_deref(), Some(fx.remote_head().as_str()));
    assert_eq!(fx.commit_count(), n + 1);
    let mut status = fx.last_commit_status();
    status.sort();
    let mut added: Vec<String> = [&p1, &p2, &p6].iter().map(|p| format!("A {}", thumb_of(p))).collect();
    added.sort();
    assert_eq!(status, added);
    assert!(fx.last_message().contains("Recipe-Server-Op-Type: make_thumbnails"), "{}", fx.last_message());
    assert_eq!(fx.remote_bytes(&p1), one);
    assert_made_thumbnail(&fx.remote_bytes(&thumb_of(&p1)), (480, 360));
    assert_made_thumbnail(&fx.remote_bytes(&thumb_of(&p2)), (240, 480));
    assert_eq!(fx.remote_bytes(&thumb_of(&p3)), has_thumb, "an existing thumbnail is kept");

    // the index has them: the list gives `thumb_url` without a full reindex
    let listed = fx.listed_thumbs().await;
    for (title, p) in [("One", &p1), ("Two", &p2), ("Has", &p3)] {
        let u = listed.iter().find(|(t, _)| t == title).and_then(|(_, u)| u.clone());
        assert!(u.as_deref().is_some_and(|u| u.starts_with(&format!("/{}?v=", thumb_of(p)))), "{title}: {u:?}");
    }
    assert!(listed.iter().any(|(t, u)| t == "Small" && u.is_none()));

    // a second run finds nothing to make and commits nothing
    let again = fx.svc.make_thumbnails(false).await.unwrap();
    assert!(again.made.is_empty() && again.commit.is_none(), "{again:?}");
    assert_eq!(fx.commit_count(), n + 1);

    // the command prints the same report
    let out = Command::new(env!("CARGO_BIN_EXE_simmer"))
        .args(["make-thumbnails", "--dry-run"])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", fx.tmp.path())
        .env("SIMMER_DATA_DIR", fx.tmp.path().join("data"))
        .env("SIMMER_DATABASE_URL", std::env::var("TEST_DATABASE_URL").unwrap())
        .env("SIMMER_REPO_URL", format!("file://{}", fx.bare.display()))
        .env("SIMMER_REPO_DIR", &fx.clone)
        .env("RUST_LOG", "warn")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((v["dry_run"].as_bool(), v["made"].as_array().map(Vec::len), v["skipped"].as_array().map(Vec::len)), (Some(true), Some(0), Some(2)), "{v}");
    assert_eq!(v["commit"], Value::Null);
}
