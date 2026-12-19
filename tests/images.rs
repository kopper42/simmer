//! Recipe pictures (docs/IMAGES.md): upload into the
//! pending area, the picture part of a save (one commit with the recipe, unreferenced files
//! removed in the same commit), replay and conflicts, serving, the index, the API fields,
//! drafts from a page with a picture, export and `gc-images`.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset); no network
//! (the draft page is a stub on 127.0.0.1).

use std::path::PathBuf;
use std::process::Command;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use simmer::error::AppError;
use simmer::models::{ListQuery, PreviewRequest, RecipeInput};
use serde_json::{json, Value};
use tower::ServiceExt;

mod common;
use common::*;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/images/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn sha256(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(b))
}

/// Repository path of a fixture picture.
fn pic(name: &str) -> String {
    let b = fixture(name);
    let h = sha256(&b);
    let ext = name.rsplit('.').next().unwrap();
    format!("images/{}/{h}.{ext}", &h[..2])
}

fn thumb_of(full: &str, ext: &str) -> String {
    let (stem, _) = full.rsplit_once('.').unwrap();
    format!("{stem}.thumb.{ext}")
}

impl Fx {
    fn pending_dir(&self) -> PathBuf {
        self.cfg.pending_dir()
    }

    fn pending_files(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(self.pending_dir()).map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    fn remote_has(&self, path: &str) -> bool {
        Command::new("git").arg("-C").arg(&self.bare).args(["cat-file", "-e", &format!("main:{path}")]).status().unwrap().success()
    }

    fn router(&self) -> axum::Router {
        simmer::routes::api_router(self.svc.clone())
    }

    async fn upload(&self, body: Value) -> (StatusCode, Value) {
        let req = Request::builder().method("POST").uri("/api/images").header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
        let resp = self.router().oneshot(req).await.unwrap();
        let st = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn upload_fixture(&self, name: &str, thumb: Option<&str>) -> Value {
        let mt = |n: &str| match n.rsplit('.').next().unwrap() {
            "jpg" => "image/jpeg",
            "png" => "image/png",
            _ => "image/webp",
        };
        let mut body = json!({"media_type": mt(name), "data": b64(&fixture(name))});
        if let Some(t) = thumb {
            body["thumb"] = json!({"media_type": mt(t), "data": b64(&fixture(t))});
        }
        let (st, v) = self.upload(body).await;
        assert!(st == StatusCode::CREATED || st == StatusCode::OK, "{st} {v}");
        v
    }

    async fn get(&self, uri: &str, headers: &[(&str, &str)]) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let mut b = Request::builder().method("GET").uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let resp = self.router().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
        let st = resp.status();
        let h = resp.headers().clone();
        (st, h, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    async fn get_json(&self, uri: &str) -> Value {
        let (st, _, b) = self.get(uri, &[]).await;
        assert_eq!(st, StatusCode::OK, "{uri}: {}", String::from_utf8_lossy(&b));
        serde_json::from_slice(&b).unwrap()
    }
}

fn recipe_text(title: &str, main: Option<&str>, gallery: &[&str], step_pics: &[&str]) -> String {
    let mut s = format!("---\ntitle: {title}\n");
    if let Some(m) = main {
        s.push_str(&format!("image: {m}\n"));
    }
    if !gallery.is_empty() {
        s.push_str("images:\n");
        for g in gallery {
            s.push_str(&format!("  - {g}\n"));
        }
    }
    s.push_str("---\n\nBoil @water{1%l}.");
    for p in step_pics {
        s.push_str(&format!(" [- image: {p} -]"));
    }
    s.push_str("\n\nServe.\n");
    s
}

// ----- upload ---------------------------------------------------------------------------------

#[tokio::test]
async fn upload_checks_types_sizes_and_reports_pending() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::with::<&str>(&[], |c| c.images.max_thumb_bytes = 320).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    // the limits the web UI reads
    let me = fx.get_json("/api/me").await;
    assert_eq!(me["images"], json!({"max_bytes": 3145728, "max_thumb_bytes": 320, "max_per_recipe": 24, "types": ["image/jpeg", "image/png", "image/webp"], "generate": false}));
    let jpg = fixture("a.jpg");
    let (st, v) = fx.upload(json!({"media_type": "image/jpeg", "data": b64(&jpg), "thumb": {"media_type": "image/jpeg", "data": b64(&fixture("a-thumb.jpg"))}})).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let path = pic("a.jpg");
    assert_eq!(v, json!({"path": path, "thumb": thumb_of(&path, "jpg"), "bytes": jpg.len(), "width": 32, "height": 20, "pending": true}));
    let h = sha256(&jpg);
    assert_eq!(fx.pending_files(), vec![format!("{h}.jpg"), format!("{h}.thumb.jpg")]);
    // the pending directory is private to the service user
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(fx.pending_dir()).unwrap().permissions().mode() & 0o777, 0o700);

    // again: same answer, nothing new
    let (st, v2) = fx.upload(json!({"media_type": "image/jpeg", "data": b64(&jpg)})).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(v2["thumb"], v["thumb"], "the pending thumbnail is reported");

    // every type, header-only dimensions
    for (f, mt, w, hh) in [("b.png", "image/png", 12, 8), ("c.webp", "image/webp", 24, 16), ("d-lossless.webp", "image/webp", 24, 16), ("f-alpha.webp", "image/webp", 30, 18), ("e-progressive.jpg", "image/jpeg", 10, 6)] {
        let (st, v) = fx.upload(json!({"media_type": mt, "data": b64(&fixture(f))})).await;
        assert_eq!(st, StatusCode::CREATED, "{f}: {v}");
        assert_eq!((v["width"].as_u64(), v["height"].as_u64()), (Some(w), Some(hh)), "{f}");
    }

    // refusals
    let code = |v: &Value| v["error"]["code"].as_str().unwrap_or("").to_string();
    let (st, v) = fx.upload(json!({"media_type": "image/png", "data": b64(&jpg)})).await;
    assert_eq!((st, code(&v).as_str()), (StatusCode::BAD_REQUEST, "bad_request"), "type mismatch: {v}");
    let (st, v) = fx.upload(json!({"media_type": "image/gif", "data": b64(b"GIF89a....")})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, v) = fx.upload(json!({"media_type": "image/svg+xml", "data": b64(b"<svg/>")})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, _) = fx.upload(json!({"media_type": "image/jpeg", "data": "%%%"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = fx.upload(json!({"media_type": "image/jpeg", "data": b64(b"\xFF\xD8\xFF\xE0 not really a jpeg")})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "unreadable header");
    let (st, _) = fx.upload(json!({"media_type": "image/jpeg"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "malformed JSON");
    // thumbnail over IMAGE_THUMB_MAX_BYTES (320 here; a.jpg is larger)
    assert!(jpg.len() > 320);
    let (st, v) = fx.upload(json!({"media_type": "image/png", "data": b64(&fixture("b.png")), "thumb": {"media_type": "image/jpeg", "data": b64(&jpg)}})).await;
    assert_eq!((st, code(&v).as_str()), (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"), "{v}");
    // a body over the route's limit is refused before it is parsed
    let huge = "A".repeat(fx.cfg.images.upload_body_limit() + 10);
    let (st, _) = fx.upload(json!({"media_type": "image/jpeg", "data": huge})).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
}

/// What one way of uploading did: the answer (or the refusal, as its type and message) and the
/// pending files with their bytes.
fn outcome(r: Result<(bool, simmer::service::images::ImageUploaded), AppError>, fx: &Fx) -> (String, Vec<(String, Vec<u8>)>) {
    let answer = match r {
        Ok((created, up)) => format!("ok created={created} {up:?}"),
        Err(e) => format!("{} {:?} {e}", e.code(), std::mem::discriminant(&e)),
    };
    let files = fx.pending_files().into_iter().map(|f| {
        let b = std::fs::read(fx.pending_dir().join(&f)).unwrap();
        (f, b)
    }).collect();
    (answer, files)
}

#[tokio::test]
async fn raw_and_base64_uploads_store_the_same_files_and_refuse_the_same_way() {
    let _g = DB_LOCK.lock().await;
    // a.jpg is one byte too large for a thumbnail (as with the picture below, the base64
    // text then passes the upload's cheap length check)
    let thumb_max = fixture("a.jpg").len() - 1;
    let Some(fx) = Fx::with::<&str>(&[], move |c| c.images.max_thumb_bytes = thumb_max).await else { return };
    let jpg = fixture("a.jpg");
    let thumb = fixture("a-thumb.jpg");
    assert!(thumb.len() <= thumb_max);
    // one byte over the limit: the base64 text passes the upload's cheap length check (which
    // exists only for base64 and answers the same 413 earlier for a far larger text), so both
    // ways reach the same byte check
    let oversized: Vec<u8> = jpg.iter().copied().chain(std::iter::repeat(0u8)).take(fx.cfg.images.max_bytes + 1).collect();
    // (media type, bytes, thumbnail)
    let cases: Vec<(&str, Vec<u8>, Option<(&str, Vec<u8>)>)> = vec![
        ("image/jpeg", jpg.clone(), Some(("image/jpeg", thumb.clone()))),
        ("image/jpeg", jpg.clone(), None),
        ("image/png", fixture("b.png"), None),
        ("image/webp", fixture("c.webp"), Some(("image/jpeg", thumb.clone()))),
        // refusals: declared type, accepted types, empty, over the limits, unreadable header
        ("image/png", jpg.clone(), None),
        ("image/gif", b"GIF89a....".to_vec(), None),
        ("image/jpeg", vec![], None),
        ("image/jpeg", oversized, None),
        ("image/png", fixture("b.png"), Some(("image/jpeg", jpg.clone()))),
        ("image/png", fixture("b.png"), Some(("image/png", jpg.clone()))),
        ("image/jpeg", b"\xFF\xD8\xFF\xE0 not really a jpeg".to_vec(), None),
    ];
    for (i, (mt, bytes, th)) in cases.into_iter().enumerate() {
        let _ = std::fs::remove_dir_all(fx.pending_dir());
        let req = simmer::service::images::ImageUpload {
            media_type: mt.to_string(),
            data: b64(&bytes),
            thumb: th.as_ref().map(|(tm, tb)| simmer::service::images::ThumbUpload { media_type: tm.to_string(), data: b64(tb) }),
        };
        let via_b64 = outcome(fx.svc.upload_image(req).await, &fx);
        let _ = std::fs::remove_dir_all(fx.pending_dir());
        let via_raw = outcome(fx.svc.upload_image_raw(bytes, mt, th.map(|(tm, tb)| (tb, tm))).await, &fx);
        assert_eq!(via_raw.0, via_b64.0, "case {i}: answer");
        assert!(via_raw.1 == via_b64.1, "case {i}: pending files {:?} vs {:?}", via_raw.1.iter().map(|f| &f.0).collect::<Vec<_>>(), via_b64.1.iter().map(|f| &f.0).collect::<Vec<_>>());
        if i == 0 {
            let h = sha256(&jpg);
            assert_eq!(via_raw.1.iter().map(|f| f.0.clone()).collect::<Vec<_>>(), vec![format!("{h}.jpg"), format!("{h}.thumb.jpg")]);
            assert!(via_raw.1[0].1 == jpg && via_raw.1[1].1 == thumb, "the stored bytes are the given bytes");
        }
        if i >= 4 {
            assert!(via_raw.0.starts_with("bad_request") || via_raw.0.starts_with("payload_too_large"), "case {i}: {}", via_raw.0);
            assert!(via_raw.1.is_empty(), "case {i}: nothing stored");
        }
    }
}

#[tokio::test]
async fn the_pending_area_cap_counts_the_picture_before_its_thumbnail() {
    let _g = DB_LOCK.lock().await;
    let jpg = fixture("a.jpg");
    let thumb = fixture("a-thumb.jpg");
    // room for the picture but not for the picture and its thumbnail
    let cap = (jpg.len() + thumb.len() - 1) as u64;
    let Some(fx) = Fx::with::<&str>(&[], move |c| c.images.pending_max_bytes = cap).await else { return };
    let err = fx.svc.upload_image_raw(jpg.clone(), "image/jpeg", Some((thumb.clone(), "image/jpeg"))).await.unwrap_err();
    assert!(matches!(err, AppError::Unavailable(_)), "{err:?}");
    assert_eq!(fx.pending_files(), vec![format!("{}.jpg", sha256(&jpg))], "the picture was kept, the thumbnail refused");
    // an expired file does not count: the sweep in the same walk removes it first
    let f = fx.pending_dir().join(format!("{}.jpg", sha256(&jpg)));
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(fx.cfg.images.pending_ttl_secs + 5);
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(old).unwrap();
    let (created, up) = fx.svc.upload_image_raw(fixture("b.png"), "image/png", None).await.unwrap();
    assert!(created && up.pending);
    assert_eq!(fx.pending_files(), vec![format!("{}.png", sha256(&fixture("b.png")))]);
}

#[tokio::test]
async fn pending_pictures_expire_after_the_ttl() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    fx.upload_fixture("b.png", None).await;
    assert_eq!(fx.svc.sweep_pending_images(), 0, "fresh uploads stay");
    // age the file past the TTL
    let f = fx.pending_dir().join(format!("{}.png", sha256(&fixture("b.png"))));
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(fx.cfg.images.pending_ttl_secs + 5);
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(old).unwrap();
    assert_eq!(fx.svc.sweep_pending_images(), 1);
    assert!(fx.pending_files().is_empty());
    // a save that references it now is refused
    let err = fx.svc.create_recipe_opts(cook(&recipe_text("Late", Some(&pic("b.png")), &[], &[])), key("late-1")).await.unwrap_err();
    assert!(matches!(err, AppError::ImageRefused { code: "image_not_found", .. }), "{err:?}");
}

// ----- save path --------------------------------------------------------------------------------

#[tokio::test]
async fn create_commits_pending_pictures_with_the_recipe_in_one_commit() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    let a = pic("a.jpg");
    let b = pic("b.png");
    let c = pic("c.webp");
    fx.upload_fixture("a.jpg", Some("a-thumb.jpg")).await;
    fx.upload_fixture("b.png", None).await;
    fx.upload_fixture("c.webp", None).await;
    let before = fx.commit_count();
    let text = recipe_text("Soup", Some(&a), &[&b, "https://example.com/x.jpg"], &[&c]);
    let r = fx.svc.create_recipe_opts(cook(&text), key("pic-create-1")).await.unwrap();
    assert!(r.indexed && r.changed && !r.replayed, "{r:?}");
    assert_eq!(fx.commit_count(), before + 1, "one commit");
    assert_eq!(
        fx.last_commit_status(),
        {
            let mut v = vec![format!("A {a}"), format!("A {}", thumb_of(&a, "jpg")), format!("A {b}"), format!("A {c}"), "A soup.cook".to_string()];
            v.sort();
            v
        }
    );
    let msg = fx.last_message();
    assert!(msg.starts_with("Add recipe: Soup"), "{msg}");
    assert!(msg.contains("Recipe-Server-Op-Id: pic-create-1") && msg.contains("Recipe-Server-Op-Type: create"), "{msg}");
    // the committed bytes are the uploaded bytes
    let blob = Command::new("git").arg("-C").arg(&fx.bare).args(["cat-file", "blob", &format!("main:{a}")]).output().unwrap().stdout;
    assert_eq!(blob, fixture("a.jpg"));
    // consumed pending files are gone once the save is indexed
    assert!(fx.pending_files().is_empty(), "{:?}", fx.pending_files());

    // the API fields
    let d = fx.get_json("/api/recipes/soup").await;
    // committed and indexed: the thumbnail's address carries its version (docs/IMAGES.md)
    let ta = thumb_of(&a, "jpg");
    let ta_url = format!("/{ta}?v={}", &fx.remote_blob(&ta)[..12]);
    assert_eq!(d["image"], json!({"path": a, "url": format!("/{a}"), "thumb_url": ta_url, "width": 32, "height": 20}));
    assert_eq!(d["images"], json!([{"path": b, "url": format!("/{b}"), "thumb_url": null, "width": 12, "height": 8}]));
    assert_eq!(d["external_images"], json!(["https://example.com/x.jpg"]));
    assert_eq!(d["steps"][0]["images"], json!([{"path": c, "url": format!("/{c}"), "thumb_url": null, "width": 24, "height": 16}]));
    assert_eq!(d["steps"][0]["text"], "Boil 1 l water.");
    assert_eq!(d["steps"][1]["images"], json!([]));
    let list = fx.get_json("/api/recipes").await;
    assert_eq!(list["recipes"][0]["image"], d["image"]);
    // served from the repository now (the pending copy is gone)
    let (st, h, body) = fx.get(&format!("/{a}"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, fixture("a.jpg"));
    assert_eq!(h["content-type"], "image/jpeg");

    // the index rebuilt from Git alone reproduces every picture field
    simmer::db::testing::truncate(&fx.svc.pool, &["recipes", "image_files", "repo_state"], "CASCADE").await;
    fx.svc.sync_inner(true, "test").await.unwrap();
    let d2 = fx.get_json("/api/recipes/soup").await;
    for k in ["image", "images", "external_images", "steps"] {
        assert_eq!(d2[k], d[k], "{k} after a rebuild");
    }
}

#[tokio::test]
async fn swapping_and_deleting_remove_only_unreferenced_files() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    let a = pic("a.jpg");
    let b = pic("b.png");
    let c = pic("c.webp");
    for f in ["a.jpg", "b.png", "c.webp"] {
        fx.upload_fixture(f, if f == "a.jpg" { Some("a-thumb.jpg") } else { None }).await;
    }
    let soup = fx.svc.create_recipe_opts(cook(&recipe_text("Soup", Some(&a), &[], &[&c])), key("swap-1")).await.unwrap();
    // a second recipe shares picture c
    let stew = fx.svc.create_recipe_opts(cook(&recipe_text("Stew", None, &[&c], &[])), key("swap-2")).await.unwrap();
    assert!(fx.remote_has(&a) && fx.remote_has(&c));

    // swap the main picture a -> b and drop the step picture c (still used by Stew)
    let r = fx.svc.update_recipe_opts("soup.cook", cook(&recipe_text("Soup", Some(&b), &[], &[])), rev(soup.revision.as_deref().unwrap())).await.unwrap();
    let files = fx.last_commit_status();
    assert!(files.contains(&format!("A {b}")), "{files:?}");
    assert!(files.contains(&format!("D {a}")) && files.contains(&format!("D {}", thumb_of(&a, "jpg"))), "old main picture and its thumbnail removed: {files:?}");
    assert!(files.contains(&"M soup.cook".to_string()));
    assert!(!files.iter().any(|f| f.contains(&c)), "c is still referenced by stew: {files:?}");
    assert!(fx.remote_has(&c) && !fx.remote_has(&a));
    // the removed picture is gone from the index too
    let (st, _, _) = fx.get(&format!("/{a}"), &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // deleting Stew removes c (nothing else uses it any more)
    fx.svc.delete_recipe_opts("stew.cook", rev(stew.revision.as_deref().unwrap())).await.unwrap();
    let files = fx.last_commit_status();
    assert_eq!(files, vec![format!("D {c}"), "D stew.cook".to_string()]);
    // deleting Soup removes b
    fx.svc.delete_recipe_opts("soup.cook", rev(r.revision.as_deref().unwrap())).await.unwrap();
    assert_eq!(fx.last_commit_status(), vec![format!("D {b}"), "D soup.cook".to_string()]);
    assert!(fx.svc.list_recipes(ListQuery::default()).await.unwrap().recipes.is_empty());
}

#[tokio::test]
async fn a_picture_mentioned_by_a_file_that_is_not_shown_is_kept() {
    let _g = DB_LOCK.lock().await;
    let a = pic("a.jpg");
    // another file mentions the picture but does not parse as a reference (a line comment)
    let other = format!("---\ntitle: Notes\n---\n\nSee it. -- {a}\n");
    let soup = recipe_text("Soup", Some(&a), &[], &[]);
    let Some(fx) = Fx::with(&[("notes.cook", other.as_bytes()), ("soup.cook", soup.as_bytes()), (a.as_str(), &fixture("a.jpg"))], |_| {}).await else { return };
    let rev0 = fx.svc.get_recipe("soup").await.unwrap().summary.blob_sha;
    fx.svc.update_recipe_opts("soup.cook", cook(&recipe_text("Soup", None, &[], &[])), rev(&rev0)).await.unwrap();
    assert_eq!(fx.last_commit_status(), vec!["M soup.cook".to_string()], "kept: the hash still appears in notes.cook");
}

/// Of several pictures the recipe lets go of, only the one another `.cook` file mentions is
/// kept: also when that file holds NUL bytes and invalid UTF-8 and its name has spaces and
/// glob characters. A hash mentioned only in the recipe's own file does not keep its picture.
#[tokio::test]
async fn only_the_pictures_mentioned_elsewhere_are_kept() {
    let _g = DB_LOCK.lock().await;
    let (a, b, c) = (pic("a.jpg"), pic("b.png"), pic("c.webp"));
    let soup = recipe_text("Soup", Some(&a), &[&b], &[&c]);
    let notes: Vec<u8> = [b"\0\xff\xfe binary ".as_slice(), b.as_bytes(), b"\0\n".as_slice()].concat();
    let seed: Vec<(&str, Vec<u8>)> = vec![
        ("notes [1]*?.cook", notes),
        ("soup.cook", soup.into_bytes()),
        (a.as_str(), fixture("a.jpg")),
        (b.as_str(), fixture("b.png")),
        (c.as_str(), fixture("c.webp")),
    ];
    let Some(fx) = Fx::with(&seed, |_| {}).await else { return };
    let rev0 = fx.svc.get_recipe("soup").await.unwrap().summary.blob_sha;
    // the new text names c in a comment: its own file does not count
    let text = format!("{}Note. -- {c}\n", recipe_text("Soup", None, &[], &[]));
    fx.svc.update_recipe_opts("soup.cook", cook(&text), rev(&rev0)).await.unwrap();
    assert_eq!(fx.last_commit_status(), vec![format!("D {a}"), format!("D {c}"), "M soup.cook".to_string()], "b is kept: notes mentions it");
    assert!(fx.remote_has(&b));
}

/// A `.cook` file too large to read means no picture is removed (nothing can be said about it).
#[tokio::test]
async fn an_oversized_recipe_file_keeps_every_picture() {
    let _g = DB_LOCK.lock().await;
    let a = pic("a.jpg");
    let soup = recipe_text("Soup", Some(&a), &[], &[]);
    let big = format!("---\ntitle: Big\n---\n\n-- {}\n", "x".repeat(6000));
    let seed: Vec<(&str, Vec<u8>)> = vec![("big.cook", big.into_bytes()), ("soup.cook", soup.into_bytes()), (a.as_str(), fixture("a.jpg"))];
    let Some(fx) = Fx::with(&seed, |c| c.security.index_max_file_bytes = 4096).await else { return };
    let rev0 = fx.svc.get_recipe("soup").await.unwrap().summary.blob_sha;
    fx.svc.update_recipe_opts("soup.cook", cook(&recipe_text("Soup", None, &[], &[])), rev(&rev0)).await.unwrap();
    assert_eq!(fx.last_commit_status(), vec!["M soup.cook".to_string()]);
    assert!(fx.remote_has(&a));
}

#[tokio::test]
async fn replay_conflict_and_unknown_references() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    let a = pic("a.jpg");
    fx.upload_fixture("a.jpg", None).await;
    let text = recipe_text("Soup", Some(&a), &[], &[]);
    let first = fx.svc.create_recipe_opts(cook(&text), key("replay-pic")).await.unwrap();
    assert!(fx.pending_files().is_empty(), "consumed");
    // the retry with the same key replays; it does not need the (consumed) pending file
    let n = fx.commit_count();
    let again = fx.svc.create_recipe_opts(cook(&text), key("replay-pic")).await.unwrap();
    assert!(again.replayed, "{again:?}");
    assert_eq!(again.commit, first.commit);
    assert_eq!(fx.commit_count(), n);

    // a reference that is neither in the repository nor pending: 422 image_not_found naming it
    let b = pic("b.png");
    let err = fx.svc.update_recipe_opts("soup.cook", cook(&recipe_text("Soup", Some(&a), &[&b], &[])), rev(first.revision.as_deref().unwrap())).await.unwrap_err();
    match &err {
        AppError::ImageRefused { code, image, message } => {
            assert_eq!(*code, "image_not_found");
            assert_eq!(image.as_deref(), Some(b.as_str()));
            assert!(message.contains(&b));
        }
        e => panic!("{e:?}"),
    }
    let j = err.to_json();
    assert_eq!(j["error"]["code"], "image_not_found");
    assert_eq!(j["error"]["image"], json!(b));
    assert_eq!(err.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(fx.commit_count(), n, "nothing saved");
    // the same over HTTP
    let req = Request::builder()
        .method("POST")
        .uri("/api/recipes")
        .header("content-type", "application/json")
        .body(Body::from(json!({"cook": recipe_text("Other", Some(&b), &[], &[])}).to_string()))
        .unwrap();
    let resp = fx.router().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // a stale revision is a conflict and leaves the pending upload in place
    fx.upload_fixture("b.png", None).await;
    let err = fx.svc.update_recipe_opts("soup.cook", cook(&recipe_text("Soup", Some(&b), &[], &[])), rev(&"0".repeat(40))).await.unwrap_err();
    assert!(matches!(err, AppError::StaleWrite { .. }), "{err:?}");
    assert_eq!(fx.pending_files(), vec![format!("{}.png", sha256(&fixture("b.png")))]);
    assert!(!fx.remote_has(&b));
    // and the retry with the right revision commits it
    fx.svc.update_recipe_opts("soup.cook", cook(&recipe_text("Soup", Some(&b), &[], &[])), rev(first.revision.as_deref().unwrap())).await.unwrap();
    assert!(fx.remote_has(&b) && !fx.remote_has(&a), "b added, a removed");
}

#[tokio::test]
async fn a_rejected_push_re_checks_and_still_commits_the_pending_picture() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    let a = pic("a.jpg");
    fx.upload_fixture("a.jpg", None).await;
    // when the app creates its local commit, another writer pushes first
    git(&fx.helper, &["pull", "-q", "origin", "main"]);
    std::fs::write(fx.helper.join("bread.cook"), "---\ntitle: Bread\n---\nKnead @flour{500%g}.\n").unwrap();
    git(&fx.helper, &["add", "-A"]);
    git(&fx.helper, &["commit", "-q", "-m", "bread"]);
    let marker = fx.tmp.path().join("fired");
    let hook = fx.clone.join(".git/hooks/reference-transaction");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\n[ -e '{m}' ] && exit 0\nwhile read old new ref; do\nif [ \"$ref\" = refs/heads/main ] && ! git merge-base --is-ancestor \"$new\" refs/remotes/origin/main 2>/dev/null; then\ntouch '{m}'\n(unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX; git -C '{h}' push -q origin HEAD:main >/dev/null 2>&1)\nfi\ndone\nexit 0\n",
            m = marker.display(),
            h = fx.helper.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let r = fx.svc.create_recipe_opts(cook(&recipe_text("Soup", Some(&a), &[], &[])), key("race-pic")).await.unwrap();
    assert!(marker.exists(), "the competing push happened");
    assert!(r.indexed, "{r:?}");
    assert!(fx.remote_has("bread.cook") && fx.remote_has("soup.cook") && fx.remote_has(&a));
    let files = fx.last_commit_status();
    assert_eq!(files, { let mut v = vec![format!("A {a}"), "A soup.cook".to_string()]; v.sort(); v });
}

#[tokio::test]
async fn structured_fields_set_reorder_and_clear_pictures_losslessly() {
    let _g = DB_LOCK.lock().await;
    let a = pic("a.jpg");
    let b = pic("b.png");
    let c = pic("c.webp");
    // written by another tool: an external main picture, comments, a step token
    let text = format!("---\ntitle: Soup # the name\nimage: https://example.com/soup.jpg\nservings: 2\n---\n\nBoil @water{{1%l}}. [- image: {a} -]\n\nServe.\n");
    let Some(fx) = Fx::with(&[("soup.cook", text.as_bytes()), (a.as_str(), &fixture("a.jpg"))], |_| {}).await else { return };
    let d = fx.svc.get_recipe("soup").await.unwrap();
    assert_eq!(d.external_images, vec!["https://example.com/soup.jpg".to_string()]);
    assert!(d.summary.image.is_none());
    // a structured update that does not mention pictures keeps every byte of them
    let body = "Boil @water{2%l}. [- image: ".to_string() + &a + " -]\n\nServe.\n";
    let input = RecipeInput { title: Some("Soup".into()), body: Some(body.clone()), ..Default::default() };
    let r = fx.svc.update_recipe_opts("soup.cook", input, rev(&d.summary.blob_sha)).await.unwrap();
    let (_, now) = fx.svc.get_cook("soup", false).await.unwrap();
    assert!(now.contains("image: https://example.com/soup.jpg\n") && now.contains("# the name") && now.contains(&format!("[- image: {a} -]")), "{now}");

    // set the main picture and a gallery (pending uploads)
    fx.upload_fixture("b.png", None).await;
    fx.upload_fixture("c.webp", None).await;
    let input = RecipeInput { title: Some("Soup".into()), body: Some(body.clone()), image: Some(Some(b.clone())), images: Some(vec![c.clone(), b.clone()]), ..Default::default() };
    let r = fx.svc.update_recipe_opts("soup.cook", input, rev(r.revision.as_deref().unwrap())).await.unwrap();
    let (_, now) = fx.svc.get_cook("soup", false).await.unwrap();
    assert!(now.contains(&format!("image: {b}\n")), "{now}");
    let d = r.recipe.unwrap();
    assert_eq!(d.summary.image.as_ref().map(|i| i.path.as_str()), Some(b.as_str()));
    assert_eq!(d.images.iter().map(|i| i.path.as_str()).collect::<Vec<_>>(), vec![c.as_str()], "the main picture is not repeated in the gallery");
    assert!(d.external_images.is_empty());
    assert!(now.contains("# the name"), "other front matter untouched: {now}");

    // a value that is not a picture path is refused
    let input = RecipeInput { title: Some("Soup".into()), body: Some(body.clone()), image: Some(Some("../etc/passwd".into())), ..Default::default() };
    let err = fx.svc.update_recipe_opts("soup.cook", input, rev(&d.summary.blob_sha)).await.unwrap_err();
    assert!(matches!(err, AppError::BadRequest(_)), "{err:?}");

    // null clears the main picture, [] clears the gallery; the files go in the same commit
    let input = RecipeInput { title: Some("Soup".into()), body: Some(body), image: Some(None), images: Some(vec![]), ..Default::default() };
    fx.svc.update_recipe_opts("soup.cook", input, rev(&d.summary.blob_sha)).await.unwrap();
    let (_, now) = fx.svc.get_cook("soup", false).await.unwrap();
    assert_eq!(now.matches("image:").count(), 1, "only the step token is left: {now}");
    assert!(!now.contains("images:"), "{now}");
    let files = fx.last_commit_status();
    assert!(files.contains(&format!("D {b}")) && files.contains(&format!("D {c}")) && !files.iter().any(|f| f.contains(&a)), "{files:?}");
}

// ----- serving ----------------------------------------------------------------------------------

#[tokio::test]
async fn serving_headers_etags_and_404s() {
    let _g = DB_LOCK.lock().await;
    let a = pic("a.jpg");
    let png = pic("b.png");
    let soup = recipe_text("Soup", Some(&a), &[], &[]);
    // a "picture" whose bytes do not match its extension, and a symlink at a picture path
    let fake = format!("images/{h}/{h}{rest}.png", h = "ee", rest = "e".repeat(62));
    let link = format!("images/dd/{}.jpg", "d".repeat(64));
    let Some(fx) = Fx::with(&[("soup.cook", soup.as_bytes()), (a.as_str(), &fixture("a.jpg")), (thumb_of(&a, "jpg").as_str(), &fixture("a-thumb.jpg")), (fake.as_str(), b"GIF89a not a png")], |_| {}).await else { return };
    // the symlink is committed by another writer
    git(&fx.helper, &["pull", "-q", "origin", "main"]);
    std::fs::create_dir_all(fx.helper.join("images/dd")).unwrap();
    std::os::unix::fs::symlink("../../soup.cook", fx.helper.join(&link)).unwrap();
    git(&fx.helper, &["add", "-A"]);
    git(&fx.helper, &["commit", "-q", "-m", "link"]);
    git(&fx.helper, &["push", "-q", "origin", "HEAD:main"]);
    fx.svc.sync_inner(false, "test").await.unwrap();

    let (st, h, body) = fx.get(&format!("/{a}"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body, fixture("a.jpg"));
    assert_eq!(h["content-type"], "image/jpeg");
    assert_eq!(h["x-content-type-options"], "nosniff");
    // read is open to anyone (the default): content-addressed pictures are public and immutable
    assert_eq!(h["cache-control"], "public, max-age=31536000, immutable");
    assert_eq!(h["content-security-policy"], "default-src 'none'");
    let etag = h["etag"].to_str().unwrap().to_string();
    assert_eq!(etag, format!("\"{}\"", sha256(&fixture("a.jpg"))));
    let (st, h, body) = fx.get(&format!("/{a}"), &[("if-none-match", &etag)]).await;
    assert_eq!(st, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    assert_eq!(h["etag"], etag.as_str());
    let (st, h, body) = fx.get(&format!("/{}", thumb_of(&a, "jpg")), &[]).await;
    assert_eq!((st, body), (StatusCode::OK, fixture("a-thumb.jpg")));
    assert_eq!(h["content-type"], "image/jpeg");
    // a thumbnail's ETag is opaque (the blob sha of the committed file), answered without a read
    let thumb_etag = h["etag"].to_str().unwrap().to_string();
    assert_eq!(thumb_etag, format!("\"{}\"", fx.remote_blob(&thumb_of(&a, "jpg"))));
    let (st, h, body) = fx.get(&format!("/{}", thumb_of(&a, "jpg")), &[("if-none-match", &format!("\"x\", W/{thumb_etag}"))]).await;
    assert_eq!((st, body.len()), (StatusCode::NOT_MODIFIED, 0));
    assert_eq!(h["etag"], thumb_etag.as_str());

    // a file whose bytes do not match its extension is never confirmed by a 304, whatever
    // validator is sent (it has no index row; a pending file is read and checked first)
    let fake_hash = "e".repeat(64);
    for inm in [format!("\"{fake_hash}\""), "*".to_string(), format!("\"{}\"", fx.remote_blob(&fake))] {
        let (st, h, _) = fx.get(&format!("/{fake}"), &[("if-none-match", &inm)]).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{inm}");
        assert!(h.get("etag").is_none());
    }

    // pending pictures are served too
    fx.upload_fixture("b.png", None).await;
    let (st, h, body) = fx.get(&format!("/{png}"), &[]).await;
    assert_eq!((st, body), (StatusCode::OK, fixture("b.png")));
    assert_eq!(h["content-type"], "image/png");
    assert_eq!(h["etag"], format!("\"{}\"", sha256(&fixture("b.png"))).as_str());
    let (st, _, body) = fx.get(&format!("/{png}"), &[("if-none-match", h["etag"].to_str().unwrap())]).await;
    assert_eq!((st, body.len()), (StatusCode::NOT_MODIFIED, 0));
    // a pending file with the wrong bytes (written behind the server's back)
    let bad_pending = format!("{}.webp", "f".repeat(64));
    std::fs::write(fx.pending_dir().join(&bad_pending), b"GIF89a not a webp").unwrap();
    let (st, _, _) = fx.get(&format!("/images/ff/{bad_pending}"), &[("if-none-match", &format!("\"{}\"", "f".repeat(64)))]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = fx.get(&format!("/images/ff/{bad_pending}"), &[("if-none-match", "*")]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // a thumbnail replaced under the same path gets a new validator: the old one is a miss
    git(&fx.helper, &["pull", "-q", "origin", "main"]);
    let mut other = fixture("a-thumb.jpg");
    other.extend_from_slice(b"trailing bytes");
    std::fs::write(fx.helper.join(thumb_of(&a, "jpg")), &other).unwrap();
    git(&fx.helper, &["commit", "-q", "-am", "new thumbnail"]);
    git(&fx.helper, &["push", "-q", "origin", "HEAD:main"]);
    fx.svc.sync_inner(false, "test").await.unwrap();
    let (st, h, body) = fx.get(&format!("/{}", thumb_of(&a, "jpg")), &[("if-none-match", &thumb_etag)]).await;
    assert_eq!((st, body), (StatusCode::OK, other));
    assert_ne!(h["etag"], thumb_etag.as_str());

    let h64 = sha256(&fixture("a.jpg"));
    for bad in [
        format!("/{fake}"),                                  // content does not match the extension
        format!("/{link}"),                                  // a symbolic link in the repository
        format!("/images/{}/{}.jpg", &h64[..2], "0".repeat(64)), // unknown, and the directory does not match
        format!("/images/00/{}.jpg", "0".repeat(64)),        // unknown
        format!("/images/{}/{}.JPG", &h64[..2], h64),        // wrong case
        format!("/images/{}/{}.jpeg", &h64[..2], h64),       // not an accepted extension
        format!("/images/{}/{}.gif", &h64[..2], h64),
        format!("/images/{}/{}.jpg", &h64[..2], h64.to_uppercase()),
        format!("/images/{}/..%2f..%2fsoup.cook", &h64[..2]),
        format!("/images/{}/%2e%2e", &h64[..2]),
        "/images/../soup.cook".to_string(),
        "/images/ab/../../soup.cook".to_string(),
        format!("/images/{}/{}.jpg/x", &h64[..2], h64),
        "/images/soup.cook".to_string(),
        "/images/".to_string(),
    ] {
        let (st, h, _) = fx.get(&bad, &[]).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{bad}");
        if let Some(ct) = h.get("content-type") {
            assert!(!ct.to_str().unwrap().starts_with("image/"), "{bad}");
        }
    }
}

/// `Cache-Control` (a security fix): `public` only when anyone may read, `private` otherwise;
/// a full picture (committed or pending, its path is its hash) is immutable, a thumbnail
/// (committed or pending, its path is the full picture's hash) is always revalidated. The 304
/// carries the same header.
#[tokio::test]
async fn cache_control_follows_read_access_and_content_addressing() {
    use simmer::access::{AccessConfig, Group, Level};
    let _g = DB_LOCK.lock().await;
    let a = pic("a.jpg");
    let thumb = thumb_of(&a, "jpg");
    let soup = recipe_text("Soup", Some(&a), &[], &[]);
    for open in [true, false] {
        let Some(fx) = Fx::with(&[("soup.cook", soup.as_bytes()), (a.as_str(), &fixture("a.jpg")), (thumb.as_str(), &fixture("a-thumb.jpg"))], |c| {
            if !open {
                c.access = AccessConfig::default().with(Group::Read, Level::User);
            }
        })
        .await
        else {
            return;
        };
        let up = fx.upload_fixture("b.png", Some("c.webp")).await;
        let (pending_full, pending_thumb) = (up["path"].as_str().unwrap().to_string(), up["thumb"].as_str().unwrap().to_string());
        let (full_cc, thumb_cc) =
            if open { ("public, max-age=31536000, immutable", "no-cache") } else { ("private, max-age=31536000, immutable", "private, no-cache") };
        for (path, want) in [(&a, full_cc), (&thumb, thumb_cc), (&pending_full, full_cc), (&pending_thumb, thumb_cc)] {
            let (st, h, _) = fx.get(&format!("/{path}"), &[]).await;
            assert_eq!(st, StatusCode::OK, "{path}");
            assert_eq!(h["cache-control"], want, "open={open} {path}");
            let etag = h["etag"].to_str().unwrap().to_string();
            let (st, h, _) = fx.get(&format!("/{path}"), &[("if-none-match", &etag)]).await;
            assert_eq!(st, StatusCode::NOT_MODIFIED, "{path}");
            assert_eq!(h["cache-control"], want, "open={open} {path} (304)");
        }
        // a thumbnail at the address the API gives (`?v=` + the start of its blob sha) is as
        // fixed as a full picture; a stale or malformed version, or a pending thumbnail with
        // any version, is revalidated as before
        let v = fx.remote_blob(&thumb)[..12].to_string();
        let listed = fx.get_json("/api/recipes/soup").await;
        assert_eq!(listed["image"]["thumb_url"], format!("/{thumb}?v={v}"), "open={open}");
        for (url, want) in [
            (format!("/{thumb}?v={v}"), full_cc),
            (format!("/{thumb}?x=1&v={v}"), full_cc),
            (format!("/{thumb}?v=000000000000"), thumb_cc),
            (format!("/{thumb}?v={}", &v[..8]), thumb_cc),
            (format!("/{thumb}?v="), thumb_cc),
            (format!("/{pending_thumb}?v={v}"), thumb_cc),
        ] {
            let (st, h, _) = fx.get(&url, &[]).await;
            assert_eq!(st, StatusCode::OK, "{url}");
            assert_eq!(h["cache-control"], want, "open={open} {url}");
            let etag = h["etag"].to_str().unwrap().to_string();
            let (st, h, _) = fx.get(&url, &[("if-none-match", &etag)]).await;
            assert_eq!(st, StatusCode::NOT_MODIFIED, "{url}");
            assert_eq!(h["cache-control"], want, "open={open} {url} (304)");
        }
    }
}

/// Pictures are read by the persistent readers (service/blobs.rs): a 304 reads nothing, a warm
/// small picture comes from the cache, and a picture over 1 MiB is streamed whole.
#[tokio::test]
async fn warm_reads_start_no_git_process_and_large_pictures_stream() {
    use simmer::service::blobs::SPAWNS;
    use std::sync::atomic::Ordering;
    let _g = DB_LOCK.lock().await;
    let a = pic("a.jpg");
    let thumb = thumb_of(&a, "jpg");
    // a valid JPEG header followed by padding: 1.5 MiB
    let mut big = fixture("e-progressive.jpg");
    big.resize(1_500_000, 0x55);
    let bh = sha256(&big);
    let bigp = format!("images/{}/{bh}.jpg", &bh[..2]);
    let soup = recipe_text("Soup", Some(&a), &[&bigp], &[]);
    let Some(fx) = Fx::with(&[("soup.cook", soup.as_bytes()), (a.as_str(), &fixture("a.jpg")), (thumb.as_str(), &fixture("a-thumb.jpg")), (bigp.as_str(), &big)], |_| {}).await else { return };

    let (st, h, body) = fx.get(&format!("/{thumb}"), &[]).await;
    assert_eq!((st, body), (StatusCode::OK, fixture("a-thumb.jpg")));
    let thumb_etag = h["etag"].to_str().unwrap().to_string();
    let (_, h, _) = fx.get(&format!("/{a}"), &[]).await;
    let full_etag = h["etag"].to_str().unwrap().to_string();
    let before = SPAWNS.load(Ordering::Relaxed);
    for _ in 0..5 {
        let (st, _, body) = fx.get(&format!("/{thumb}"), &[]).await;
        assert_eq!((st, body), (StatusCode::OK, fixture("a-thumb.jpg")));
        let (st, _, _) = fx.get(&format!("/{thumb}"), &[("if-none-match", &thumb_etag)]).await;
        assert_eq!(st, StatusCode::NOT_MODIFIED);
        let (st, _, _) = fx.get(&format!("/{a}"), &[("if-none-match", &full_etag)]).await;
        assert_eq!(st, StatusCode::NOT_MODIFIED);
        let (st, _, body) = fx.get(&format!("/{a}"), &[]).await;
        assert_eq!((st, body), (StatusCode::OK, fixture("a.jpg")));
    }
    assert_eq!(SPAWNS.load(Ordering::Relaxed), before, "warm reads and 304s start no git process");

    let (st, h, body) = fx.get(&format!("/{bigp}"), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(h["content-length"], "1500000");
    assert_eq!(h["content-type"], "image/jpeg");
    assert!(body == big, "streamed bytes differ");
    let (st, _, body) = fx.get(&format!("/{bigp}"), &[("if-none-match", &format!("\"{bh}\""))]).await;
    assert_eq!((st, body.len()), (StatusCode::NOT_MODIFIED, 0));
}

/// A row in `image_files` means the file passed the magic-number check (the conditional answer
/// of `GET /images/...` relies on it): a file whose bytes do not match its extension gets no
/// row, and a row written by an older version is purged by the format-version upgrade.
#[tokio::test]
async fn files_failing_the_magic_check_get_no_index_row() {
    let _g = DB_LOCK.lock().await;
    let a = pic("a.jpg");
    let soup = recipe_text("Soup", Some(&a), &[], &[]);
    let fake = format!("images/{h}/{h}{rest}.png", h = "ee", rest = "e".repeat(62));
    let Some(fx) = Fx::with(&[("soup.cook", soup.as_bytes()), (a.as_str(), &fixture("a.jpg")), (fake.as_str(), b"GIF89a not a png")], |_| {}).await else { return };
    let pool = &fx.svc.pool;
    let rows = || simmer::db::testing::strings(pool, "SELECT path FROM image_files ORDER BY path", &[]);
    assert_eq!(rows().await, vec![a.clone()]);
    // as an older version left it: a row for the bad file and the previous format version
    let blob = fx.remote_blob(&fake);
    let insert = format!("INSERT INTO image_files (path, hash, is_thumb, blob_sha, bytes, width, height) VALUES ('{fake}', '{}', false, '{blob}', 16, NULL, NULL)", "e".repeat(64));
    simmer::db::testing::execute(pool, &insert, &[]).await;
    simmer::db::testing::execute(pool, "UPDATE repo_state SET value = '8' WHERE key = 'index_format_version'", &[]).await;
    let (st, _, _) = fx.get(&format!("/{fake}"), &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "the bytes are still checked when serving");
    fx.svc.sync_inner(false, "test").await.unwrap();
    assert_eq!(rows().await, vec![a.clone()], "the upgrade's full reindex purges the old row");
    assert_eq!(
        simmer::db::testing::opt_string(pool, "SELECT value FROM repo_state WHERE key = 'index_format_version'", &[]).await,
        Some(simmer::db::INDEX_FORMAT_VERSION.to_string())
    );
}

/// `image_files` follows the indexed commit by delta (plan 2.1): an incremental step that
/// changes nothing under images/ does not touch it, a step that does writes only what
/// changed (a reused row keeps its values), and a forced reindex reads every header again.
#[tokio::test]
async fn image_files_follow_only_the_steps_that_change_pictures() {
    let _g = DB_LOCK.lock().await;
    let (a, b, c) = (pic("a.jpg"), pic("b.png"), pic("c.webp"));
    let soup = recipe_text("Soup", Some(&a), &[], &[]);
    let Some(fx) = Fx::with(&[("soup.cook", soup.as_bytes()), (a.as_str(), &fixture("a.jpg")), (b.as_str(), &fixture("b.png"))], |_| {}).await else { return };
    let pool = &fx.svc.pool;
    let rows = || simmer::db::testing::strings(pool, "SELECT path || ' ' || COALESCE(CAST(width AS text), '-') FROM image_files ORDER BY path", &[]);
    let real = rows().await;
    assert_eq!(real.len(), 2, "{real:?}");
    // marks no indexer leaves: a width it did not read, and a missing row (which a step that
    // lists the pictures would write again)
    simmer::db::testing::execute(pool, "UPDATE image_files SET width = 1 WHERE path = $1", &[&a]).await;
    simmer::db::testing::execute(pool, "DELETE FROM image_files WHERE path = $1", &[&b]).await;
    let marked = vec![format!("{a} 1")];
    assert_eq!(rows().await, marked);

    fx.external(|d| std::fs::write(d.join("soup.cook"), recipe_text("Soup again", Some(&a), &[], &[])).unwrap(), "recipe only");
    let r = fx.svc.sync_inner(false, "test").await.unwrap();
    assert_eq!(r.updated, 1, "{r:?}");
    assert_eq!(rows().await, marked, "a step without picture changes leaves image_files alone");

    fx.external(
        |d| {
            std::fs::remove_file(d.join(&b)).unwrap();
            std::fs::create_dir_all(d.join(&c).parent().unwrap()).unwrap();
            std::fs::write(d.join(&c), fixture("c.webp")).unwrap();
        },
        "pictures",
    );
    fx.svc.sync_inner(false, "test").await.unwrap();
    let now = rows().await;
    assert_eq!(now[0], format!("{a} 1"), "an unchanged picture keeps its row");
    assert_eq!(now.len(), 2, "{now:?}");
    assert!(now[1].starts_with(&c) && !now[1].ends_with(" -"), "the new picture is read: {now:?}");

    fx.svc.sync(simmer::models::SyncRequest { full: true }).await.unwrap();
    assert_eq!(rows().await, vec![real[0].clone(), now[1].clone()], "a forced reindex reads every header again");
}

// ----- preview, drafts, export, gc --------------------------------------------------------------

#[tokio::test]
async fn preview_resolves_pending_and_reports_unknown_pictures() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    let a = pic("a.jpg");
    let b = pic("b.png");
    fx.upload_fixture("a.jpg", Some("a-thumb.jpg")).await;
    let p = fx.svc.preview_recipe(PreviewRequest { id: None, recipe: cook(&recipe_text("Soup", Some(&a), &["https://x.example/y.png"], &[&a])) }).await.unwrap();
    assert!(p.ok, "{:?}", p.errors);
    let v = serde_json::to_value(&p).unwrap();
    assert_eq!(v["image"], json!({"path": a, "url": format!("/{a}"), "thumb_url": format!("/{}", thumb_of(&a, "jpg")), "width": 32, "height": 20}));
    assert_eq!(v["images"], json!([]));
    assert_eq!(v["external_images"], json!(["https://x.example/y.png"]));
    assert_eq!(v["steps"][0]["images"][0]["width"], 32);
    let p = fx.svc.preview_recipe(PreviewRequest { id: None, recipe: cook(&recipe_text("Soup", Some(&b), &[], &[])) }).await.unwrap();
    assert!(!p.ok && p.errors.iter().any(|e| e.message.contains(&b)), "{:?}", p.errors);
    // malformed and orphan step tokens are lint findings
    let bad = "---\ntitle: T\n---\n\nBoil. [- image: images/zz/nope.jpg -]\n\nServe.\n\n[- image: ".to_string() + &a + " -]\n";
    let p = fx.svc.preview_recipe(PreviewRequest { id: None, recipe: cook(&bad) }).await.unwrap();
    assert!(p.errors.iter().any(|e| e.message.contains("not a picture path") && e.line == Some(5)), "{:?}", p.errors);
    assert!(p.errors.iter().any(|e| e.message.contains("after the last step")), "{:?}", p.errors);
}

#[tokio::test]
async fn url_draft_takes_the_page_picture_through_the_safe_fetcher() {
    use axum::routing::get;
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let page = |img: &'static str| {
        format!(
            r#"<html><head><script type="application/ld+json">{{"@type":"Recipe","name":"Pancakes","image":{img},"recipeIngredient":["2 eggs"],"recipeInstructions":[{{"@type":"HowToStep","text":"Beat the eggs."}}]}}</script></head></html>"#
        )
    };
    let (p1, p2, p3, p4) = (page(r#"{"@type":"ImageObject","url":"/pic.jpg"}"#), page(r#"["/fake.jpg"]"#), page(r#""/big.png""#), page(r#""http://10.0.0.1/x.jpg""#));
    let html = |s: String| move || async move { ([("content-type", "text/html")], s) };
    let app = axum::Router::new()
        .route("/good", get(html(p1)))
        .route("/fake", get(html(p2)))
        .route("/big", get(html(p3)))
        .route("/private", get(html(p4)))
        .route("/pic.jpg", get(|| async { ([("content-type", "image/jpeg")], fixture("a.jpg")) }))
        .route("/fake.jpg", get(|| async { ([("content-type", "image/jpeg")], b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec()) }))
        .route("/big.png", get(|| async { ([("content-type", "image/png")], vec![0x89u8; 4 * 1024 * 1024]) }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let settings = simmer::draft::fetch::FetchSettings {
        max_bytes: 1 << 20,
        timeout: std::time::Duration::from_secs(5),
        allow_private: false,
        extra_allowed: vec!["127.0.0.1".parse().unwrap()],
    };
    let draft = |path: &str| {
        let req: simmer::draft::DraftRequest = serde_json::from_value(json!({"source": "url", "url": format!("http://{addr}{path}")})).unwrap();
        let answer = fx.svc.draft_recipe_with(req, settings.clone());
        async move { answer.await.map(|a| a.into_draft().expect("a draft")) }
    };
    let d = draft("/good").await.unwrap();
    let a = pic("a.jpg");
    assert_eq!(d.draft.image.as_deref(), Some(a.as_str()), "{:?}", d.warnings);
    assert_eq!(fx.pending_files(), vec![format!("{}.jpg", sha256(&fixture("a.jpg")))], "pending, no thumbnail");
    let v = serde_json::to_value(&d).unwrap();
    assert_eq!(v["draft"]["image"], json!(a));
    assert_eq!(v["preview"]["image"]["width"], 32, "the preview resolves the pending picture");
    // saving the draft commits the picture
    let r = fx.svc.create_recipe_opts(d.draft.to_input(), key("draft-save")).await.unwrap();
    assert!(r.indexed);
    assert!(fx.remote_has(&a));

    for (path, why) in [("/fake", "not a JPEG, PNG or WebP"), ("/big", "larger than"), ("/private", "not allowed")] {
        let d = draft(path).await.unwrap();
        assert!(d.draft.image.is_none(), "{path}");
        assert!(serde_json::to_value(&d).unwrap()["draft"].get("image").is_none(), "{path}: absent, not null");
        assert!(d.warnings.iter().any(|w| w.contains("picture") && w.contains(why)), "{path}: {:?}", d.warnings);
    }
}

#[tokio::test]
async fn export_includes_referenced_pictures_and_gc_images_cleans_up() {
    let _g = DB_LOCK.lock().await;
    let a = pic("a.jpg");
    let b = pic("b.png");
    let c = pic("c.webp");
    let soup = recipe_text("Soup", Some(&a), &[], &[]);
    // b is referenced by nothing (left behind by a bulk edit or an edit in Forgejo); c is
    // mentioned only by a recipe that is not a valid one, and is kept
    let odd = format!("---\ntitle: Odd\n---\n\n-- {c}\nStir.\n");
    let Some(fx) = Fx::with(&[
        ("soup.cook", soup.as_bytes()),
        ("odd.cook", odd.as_bytes()),
        (a.as_str(), &fixture("a.jpg")),
        (thumb_of(&a, "jpg").as_str(), &fixture("a-thumb.jpg")),
        (b.as_str(), &fixture("b.png")),
        (c.as_str(), &fixture("c.webp")),
    ], |_| {}).await
    else {
        return;
    };
    // picture files are not reported as index diagnostics
    let status = fx.svc.sync_inner(true, "test").await.unwrap();
    assert!(status.errors.is_empty(), "{:?}", status.errors);
    assert!(simmer::db::list_diagnostics(&fx.svc.pool).await.unwrap().is_empty());

    let zip = fx.svc.export_zip().await.unwrap();
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
    let mut names: Vec<String> = (0..z.len()).map(|i| z.by_index(i).unwrap().name().unwrap().to_string()).collect();
    names.sort();
    let mut want = vec![a.clone(), thumb_of(&a, "jpg"), "odd.cook".to_string(), "soup.cook".to_string()];
    want.sort();
    assert_eq!(names, want, "referenced pictures (and thumbnails) only");
    let mut f = z.by_name(&a).unwrap();
    let mut bytes = vec![];
    std::io::Read::read_to_end(&mut f, &mut bytes).unwrap();
    assert_eq!(bytes, fixture("a.jpg"));
    drop(f);

    let n = fx.commit_count();
    let dry = fx.svc.gc_images(true).await.unwrap();
    assert_eq!(dry.unreferenced, vec![b.clone()]);
    assert!(dry.commit.is_none());
    assert_eq!(fx.commit_count(), n, "a dry run changes nothing");
    let real = fx.svc.gc_images(false).await.unwrap();
    assert_eq!(real.unreferenced, vec![b.clone()]);
    assert_eq!(real.commit.as_deref(), Some(fx.remote_head().as_str()));
    assert_eq!(fx.last_commit_status(), vec![format!("D {b}")]);
    assert!(fx.last_message().contains("Recipe-Server-Op-Type: gc_images"));
    assert!(fx.remote_has(&a) && fx.remote_has(&c));
    let again = fx.svc.gc_images(false).await.unwrap();
    assert!(again.unreferenced.is_empty() && again.commit.is_none());
}

/// The entries of a zip archive in order, as (name, compression method, bytes).
fn zip_entries(zip: &[u8]) -> Vec<(String, zip::CompressionMethod, Vec<u8>)> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
    (0..z.len())
        .map(|i| {
            let mut e = z.by_index(i).unwrap();
            let mut bytes = vec![];
            std::io::Read::read_to_end(&mut e, &mut bytes).unwrap();
            (e.name().unwrap().to_string(), e.compression(), bytes)
        })
        .collect()
}

#[tokio::test]
async fn zip_export_has_every_recipe_then_its_pictures_in_path_order() {
    let _g = DB_LOCK.lock().await;
    let (a, b, c) = (pic("a.jpg"), pic("b.png"), pic("c.webp"));
    let soup = recipe_text("Soup", Some(&a), &[&c], &[]);
    let stew = recipe_text("Stew", Some(&a), &[], &[]);
    let long: String = (0..400).map(|i| format!("Step {i}: stir @salt{{{i}%g}} into the pot and taste.\n\n")).collect();
    let big = format!("---\ntitle: Big\n---\n\n{long}");
    let unicode = "---\ntitle: Crème brûlée ☕\n---\n\nWhisk @Eier{4} mit @Zucker{80%g}. Ἀριστοτέλης.\n";
    let Some(fx) = Fx::with(&[
        ("soup.cook", soup.as_bytes()),
        ("desserts/stew.cook", stew.as_bytes()),
        ("desserts/big.cook", big.as_bytes()),
        ("zz/unicode.cook", unicode.as_bytes()),
        (a.as_str(), &fixture("a.jpg")),
        (thumb_of(&a, "jpg").as_str(), &fixture("a-thumb.jpg")),
        (b.as_str(), &fixture("b.png")),
        (c.as_str(), &fixture("c.webp")),
    ], |_| {}).await
    else {
        return;
    };
    // the recipes, compressed, in path order; then the pictures they reference, stored, in
    // path order: a once although two recipes use it, its thumbnail, the gallery picture c;
    // not b, which nothing references
    let deflated = zip::CompressionMethod::Deflated;
    let mut want = vec![
        ("desserts/big.cook".to_string(), deflated, big.into_bytes()),
        ("desserts/stew.cook".to_string(), deflated, stew.into_bytes()),
        ("soup.cook".to_string(), deflated, soup.into_bytes()),
        ("zz/unicode.cook".to_string(), deflated, unicode.as_bytes().to_vec()),
    ];
    let mut pictures = vec![(a.clone(), fixture("a.jpg")), (thumb_of(&a, "jpg"), fixture("a-thumb.jpg")), (c.clone(), fixture("c.webp"))];
    pictures.sort();
    want.extend(pictures.into_iter().map(|(path, bytes)| (path, zip::CompressionMethod::Stored, bytes)));
    let names = |entries: &[(String, zip::CompressionMethod, Vec<u8>)]| entries.iter().map(|(n, m, _)| (n.clone(), *m)).collect::<Vec<_>>();

    let mem = zip_entries(&fx.svc.export_zip().await.unwrap());
    assert_eq!(names(&mem), names(&want));
    assert!(mem == want, "the bytes of an entry differ");

    // the route writes the archive to a temporary file and streams it
    let resp = fx.router().oneshot(Request::builder().uri("/api/export").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["content-type"], "application/zip");
    assert_eq!(resp.headers()["content-disposition"], "attachment; filename=\"recipes.zip\"");
    let declared: usize = resp.headers()["content-length"].to_str().unwrap().parse().unwrap();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body.len(), declared);
    let streamed = zip_entries(&body);
    assert_eq!(names(&streamed), names(&want));
    assert!(streamed == want, "the bytes of an entry differ");
    // the temporary file is unnamed: nothing is left in the staging directory
    let left: Vec<_> = std::fs::read_dir(fx.svc.import_staging().dir()).map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name()).collect()).unwrap_or_default();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn bulk_edits_and_imports_never_remove_pictures() {
    let _g = DB_LOCK.lock().await;
    let a = pic("a.jpg");
    let soup = recipe_text("Soup", Some(&a), &[], &[]);
    let Some(fx) = Fx::with(&[("soup.cook", soup.as_bytes()), (a.as_str(), &fixture("a.jpg"))], |_| {}).await else { return };
    // an external edit drops the reference: nothing removes the file until gc-images
    let without = recipe_text("Soup", None, &[], &[]);
    fx.external_commit(&[("soup.cook", Some(without.as_str()))], "drop picture");
    fx.svc.sync_inner(false, "test").await.unwrap();
    assert!(fx.remote_has(&a));
    // a tag assignment on the recipe does not touch pictures either
    let d = fx.svc.get_recipe("soup").await.unwrap();
    fx.svc.assign_tag_opts("soup.cook", "tag", "dinner", true, rev(&d.summary.blob_sha)).await.unwrap();
    assert_eq!(fx.last_commit_status(), vec!["M soup.cook".to_string()]);
    assert!(fx.remote_has(&a));
    assert_eq!(fx.svc.gc_images(true).await.unwrap().unreferenced, vec![a]);
}
