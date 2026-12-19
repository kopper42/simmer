//! Original pictures (front matter `source_images`, docs/IMAGES.md): the photographed recipe
//! card or cookbook page a picture draft was read from, kept with the recipe. Parsing and the
//! linter, structured create and update, the detail, preview and history fields, backup and
//! selection download with the way back in, removal and the unused-picture cleanup, undelete,
//! history restore, and the picture draft that keeps them (with the other sources and
//! variations, which never do).
//!
//! Throwaway bare repositories and `TEST_DATABASE_URL` (the database tests skip when it is
//! unset); the model is a local OpenAI-style stub on 127.0.0.1.

mod common;

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use simmer::config::Config;
use simmer::draft::{DraftAnswer, DraftRequest};
use simmer::error::AppError;
use simmer::images;
use simmer::models::*;
use simmer::service::{AppService, BackupImportRequest};
use tokio::net::TcpListener;
use tower::ServiceExt;

// ----- helpers ----------------------------------------------------------------------------------

fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/images/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn hash_path(bytes: &[u8], ext: &str) -> String {
    let h = hex::encode(Sha256::digest(bytes));
    format!("images/{}/{h}.{ext}", &h[..2])
}

/// Repository path of a fixture picture.
fn pic(name: &str) -> String {
    hash_path(&fixture_bytes(name), name.rsplit('.').next().unwrap())
}

fn thumb_of(full: &str) -> String {
    let (stem, _) = full.rsplit_once('.').unwrap();
    format!("{stem}.thumb.jpg")
}

/// A picture path whose file exists nowhere.
fn ghost(n: u8) -> String {
    let h = format!("{n:02x}").repeat(32);
    format!("images/{}/{h}.jpg", &h[..2])
}

fn mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap() {
        "jpg" => "image/jpeg",
        "png" => "image/png",
        _ => "image/webp",
    }
}

async fn upload(svc: &AppService, name: &str) -> String {
    svc.upload_image_raw(fixture_bytes(name), mime(name), None).await.unwrap().1.path
}

fn paths(refs: &[images::ImageRef]) -> Vec<&str> {
    refs.iter().map(|r| r.path.as_str()).collect()
}

fn sources_text(title: &str, sources: &[&str]) -> String {
    let mut s = format!("---\ntitle: {title}\nsource_images:\n");
    for p in sources {
        s.push_str(&format!("  - {p}\n"));
    }
    s.push_str("---\n\nBoil @water{1%l}.\n");
    s
}

fn structured(title: &str) -> RecipeInput {
    RecipeInput { title: Some(title.into()), body: Some("Boil @water{1%l}.\n".into()), ..Default::default() }
}

fn b64(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}

macro_rules! fixture_with {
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

impl Fx {
    fn remote_has(&self, path: &str) -> bool {
        git_ok(&self.bare, &["cat-file", "-e", &format!("main:{path}")]).is_some()
    }

    fn pending_files(&self) -> Vec<String> {
        let mut v: Vec<String> =
            std::fs::read_dir(self.cfg.pending_dir()).map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
        v.sort();
        v
    }

    async fn serve(&self, path: &str) -> (StatusCode, Vec<u8>) {
        let req = Request::builder().method("GET").uri(format!("/{path}")).body(Body::empty()).unwrap();
        let resp = simmer::routes::api_router(self.svc.clone()).oneshot(req).await.unwrap();
        let st = resp.status();
        (st, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
    }
}

// ----- parsing and the linter (no database) ------------------------------------------------------

#[test]
fn source_images_are_read_like_the_gallery_but_independent_of_it() {
    let (a, b) = (pic("a.jpg"), pic("b.png"));
    // YAML list, a repeat, a value that is not a picture, a picture that is also the main one
    let text = format!(
        "---\ntitle: Soup\nimage: {a}\nimages:\n  - {b}\nsource_images:\n  - {a}\n  - {b}\n  - {a}\n  - https://example.org/card.jpg\n---\n\nBoil @water{{1%l}}.\n"
    );
    let p = images::pictures_of_text(&text);
    assert_eq!(p.main.as_deref(), Some(a.as_str()));
    assert_eq!(p.gallery, vec![b.clone()]);
    assert_eq!(p.sources, vec![a.clone(), b.clone()], "in order, without repeats; the roles are independent");
    assert!(p.external.is_empty(), "a source value that is not a picture is not an external picture: {:?}", p.external);
    assert_eq!(p.all(), vec![a.clone(), b.clone()], "all() names each picture once");

    // the legacy `>>` style: a comma list, read like `images`
    let legacy = format!(">> title: Soup\n>> source_images: {b}, {a}\n\nBoil @water{{1%l}}.\n");
    let p = images::pictures_of_text(&legacy);
    assert_eq!(p.sources, vec![b.clone(), a.clone()]);
    assert!(p.main.is_none() && p.gallery.is_empty());

    // a picture only among the sources still counts as a reference (backup, removal, limit)
    let only = format!("---\ntitle: Card\nsource_images: [{b}]\n---\n\nStir.\n");
    assert_eq!(images::pictures_of_text(&only).all(), vec![b.clone()]);
    // the key is spelled like every key: case, `-` and spaces fold
    let spelled = format!("---\ntitle: Card\nSource-Images: [{a}]\n---\n\nStir.\n");
    assert_eq!(images::pictures_of_text(&spelled).sources, vec![a.clone()]);
}

#[test]
fn the_linter_reports_a_source_value_that_looks_like_a_picture_path_but_is_not_one() {
    let a = pic("a.jpg");
    let text = format!("---\ntitle: Soup\nsource_images:\n  - {a}\n  - images/ab/not-a-hash.jpg\n  - https://example.org/card.jpg\n---\n\nBoil @water{{1%l}}.\n");
    let issues = simmer::cooklang::lint(&text);
    let msgs: Vec<&str> = issues.iter().map(|i| i.message.as_str()).collect();
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].contains("source_images") && msgs[0].contains("images/ab/not-a-hash.jpg") && msgs[0].contains("is not a picture path"), "{msgs:?}");
    assert_eq!(issues[0].line, 5);
    // the value stays in the file and is ignored
    let p = images::pictures_of_text(&text);
    assert_eq!(p.sources, vec![a]);
}

// ----- structured create and update --------------------------------------------------------------

#[tokio::test]
async fn structured_saves_set_keep_remove_and_refuse_source_images() {
    let (fx, _g) = fixture_with!(&[] as &[(&str, &[u8])], |_| {});
    let (a, b, c) = (pic("a.jpg"), pic("b.png"), pic("c.webp"));
    upload(&fx.svc, "a.jpg").await;
    upload(&fx.svc, "b.png").await;

    // set on create: pending pictures go into the same commit, next to `images`
    let before = fx.commit_count();
    let input = RecipeInput { images: Some(vec![a.clone()]), source_images: Some(vec![b.clone(), a.clone(), b.clone()]), ..structured("Soup") };
    let r = fx.svc.create_recipe_opts(input, key("src-create")).await.unwrap();
    assert_eq!(fx.commit_count(), before + 1);
    let mut want = vec![format!("A {a}"), format!("A {b}"), "A soup.cook".to_string()];
    want.sort();
    assert_eq!(fx.last_commit_status(), want, "both pictures in the recipe's commit");
    let (_, text) = fx.svc.get_cook("soup", false).await.unwrap();
    assert!(text.contains(&format!("images: [{a}]\nsource_images: [{b}, {a}]\n")), "written after images, without repeats: {text}");
    let d = r.recipe.unwrap();
    assert_eq!(paths(&d.source_images), vec![b.as_str(), a.as_str()]);
    assert_eq!(paths(&d.images), vec![a.as_str()], "a picture may be in the gallery and among the sources");
    assert!(fx.pending_files().is_empty(), "consumed: {:?}", fx.pending_files());

    // absent keeps the file's value
    let r = fx.svc.update_recipe_opts("soup", structured("Soup"), rev(&d.summary.blob_sha)).await.unwrap();
    let (_, now) = fx.svc.get_cook("soup", false).await.unwrap();
    assert!(now.contains(&format!("source_images: [{b}, {a}]")), "{now}");

    // a value that is not a picture path (and not in the file) is refused; nothing is saved
    let rev1 = r.revision.clone().unwrap();
    let bad = RecipeInput { source_images: Some(vec!["../etc/passwd".into()]), ..structured("Soup") };
    let e = fx.svc.update_recipe_opts("soup", bad, rev(&rev1)).await.unwrap_err();
    assert!(matches!(e, AppError::BadRequest(_)), "{e:?}");
    // a picture path in neither the repository nor the pending area: 422 image_not_found
    let n = fx.commit_count();
    let e = fx.svc.update_recipe_opts("soup", RecipeInput { source_images: Some(vec![c.clone()]), ..structured("Soup") }, rev(&rev1)).await.unwrap_err();
    assert_eq!(e.code(), "image_not_found", "{e:?}");
    assert_eq!(error_json(&e)["image"], json!(c));
    assert_eq!(fx.commit_count(), n);

    // reorder
    let r = fx.svc.update_recipe_opts("soup", RecipeInput { source_images: Some(vec![a.clone(), b.clone()]), ..structured("Soup") }, rev(&rev1)).await.unwrap();
    assert_eq!(paths(&r.recipe.as_ref().unwrap().source_images), vec![a.as_str(), b.as_str()]);

    // [] removes the key; b goes with it (nothing else names it), a stays in the gallery
    let r = fx.svc.update_recipe_opts("soup", RecipeInput { source_images: Some(vec![]), ..structured("Soup") }, rev(r.revision.as_deref().unwrap())).await.unwrap();
    let (_, now) = fx.svc.get_cook("soup", false).await.unwrap();
    assert!(!now.contains("source_images"), "{now}");
    assert_eq!(fx.last_commit_status(), vec![format!("D {b}"), "M soup.cook".to_string()]);
    assert!(r.recipe.unwrap().source_images.is_empty());
}

#[tokio::test]
async fn the_per_recipe_limit_counts_source_pictures() {
    let (fx, _g) = fixture_with!(&[] as &[(&str, &[u8])], |c: &mut Config| c.images.max_per_recipe = 2);
    let (a, b, c) = (pic("a.jpg"), pic("b.png"), pic("c.webp"));
    for f in ["a.jpg", "b.png", "c.webp"] {
        upload(&fx.svc, f).await;
    }
    let input = RecipeInput { image: Some(Some(a.clone())), source_images: Some(vec![b.clone(), c.clone()]), ..structured("Soup") };
    let e = fx.svc.create_recipe_opts(input, key("limit-1")).await.unwrap_err();
    assert_eq!(e.code(), "too_many_images", "{e:?}");
    // a picture in two roles counts once
    let input = RecipeInput { image: Some(Some(a.clone())), source_images: Some(vec![a.clone(), b.clone()]), ..structured("Soup") };
    fx.svc.create_recipe_opts(input, key("limit-2")).await.unwrap();
}

// ----- detail, preview, history ------------------------------------------------------------------

#[tokio::test]
async fn detail_preview_and_old_versions_carry_source_images() {
    let a = pic("a.jpg");
    let ta = thumb_of(&a);
    let seed: Vec<(&str, Vec<u8>)> = vec![
        ("soup.cook", sources_text("Soup", &[&a]).into_bytes()),
        ("plain.cook", b"---\ntitle: Plain\n---\n\nStir.\n".to_vec()),
        (a.as_str(), fixture_bytes("a.jpg")),
        (ta.as_str(), fixture_bytes("a-thumb.jpg")),
    ];
    let (fx, _g) = fixture_with!(&seed, |_| {});
    let app = common::app(&fx.svc);
    let (st, d) = http(&app, "GET", "/api/recipes/soup", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    // an indexed thumbnail's address carries its version (the start of its blob sha)
    let ta_url = images::thumb_url(&ta, Some(&fx.remote_blob(&ta)));
    assert!(ta_url.starts_with(&format!("/{ta}?v=")), "{ta_url}");
    assert_eq!(d["source_images"], json!([{"path": a, "url": format!("/{a}"), "thumb_url": ta_url, "width": 32, "height": 20}]));
    assert!(d["images"].as_array().unwrap().is_empty() && d["image"].is_null(), "not the main picture, not the gallery: {d}");
    let (_, plain) = http(&app, "GET", "/api/recipes/plain", &[], Value::Null).await;
    assert_eq!(plain["source_images"], json!([]), "always present");
    // list items do not have it
    let (_, list) = http(&app, "GET", "/api/recipes", &[], Value::Null).await;
    assert!(list["recipes"].as_array().unwrap().iter().all(|r| r.get("source_images").is_none()), "{list}");

    // the preview resolves pending uploads
    let b = upload(&fx.svc, "b.png").await;
    let p = fx.svc.preview_recipe(PreviewRequest { id: None, recipe: RecipeInput { source_images: Some(vec![b.clone()]), ..structured("Card") } }).await.unwrap();
    assert_eq!(paths(&p.source_images), vec![b.as_str()]);
    assert_eq!((p.source_images[0].width, p.source_images[0].height), (Some(12), Some(8)));
    assert!(p.errors.is_empty(), "{:?}", p.errors);
    let p = fx.svc.preview_recipe(PreviewRequest { id: None, recipe: cook(&sources_text("Card", &[&ghost(7)])) }).await.unwrap();
    assert!(p.errors.iter().any(|e| e.message.contains(&ghost(7))), "an unknown picture is reported: {:?}", p.errors);

    // an old version: the field with `available`, also after the picture is gone
    let d0 = fx.svc.get_recipe("soup").await.unwrap();
    fx.svc.update_recipe_opts("soup", cook("---\ntitle: Soup\n---\n\nBoil @water{1%l}.\n"), rev(&d0.summary.blob_sha)).await.unwrap();
    assert!(!fx.remote_has(&a), "the picture went with the last reference");
    let h = fx.svc.recipe_history("soup", HistoryQuery::default()).await.unwrap();
    let first = h.versions.last().unwrap().commit.clone();
    let v = serde_json::to_value(fx.svc.recipe_version("soup", &first).await.unwrap()).unwrap();
    assert_eq!(v["source_images"][0]["path"], json!(a));
    assert_eq!(v["source_images"][0]["available"], json!(false));
    let now = serde_json::to_value(fx.svc.recipe_version("soup", &h.versions[0].commit).await.unwrap()).unwrap();
    assert_eq!(now["source_images"], json!([]));
}

// ----- backup and selection download -------------------------------------------------------------

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut v: Vec<String> = z.file_names().map(|n| n.unwrap().to_string()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn backups_and_selections_carry_source_pictures_and_bring_them_back() {
    let (a, b) = (pic("a.jpg"), pic("b.png"));
    let (ta, tb) = (thumb_of(&a), thumb_of(&b));
    let seed: Vec<(&str, Vec<u8>)> = vec![
        ("soup.cook", sources_text("Soup", &[&a, &b]).into_bytes()),
        ("stew.cook", b"---\ntitle: Stew\n---\n\nSimmer.\n".to_vec()),
        (a.as_str(), fixture_bytes("a.jpg")),
        (ta.as_str(), fixture_bytes("a-thumb.jpg")),
        (b.as_str(), fixture_bytes("b.png")),
        (tb.as_str(), fixture_bytes("a-thumb.jpg")),
    ];
    let (src, _g) = fixture_with!(&seed, |_| {});

    // a full backup
    let full = src.tmp.path().join("backup.zip");
    let m = src.svc.export_backup_to_file(&full, false).await.unwrap();
    assert_eq!((m.counts.recipes, m.counts.pictures), (2, 4));
    let names = zip_names(&std::fs::read(&full).unwrap());
    for p in [&a, &ta, &b, &tb] {
        assert!(names.contains(&format!("recipes/{p}")), "{p} in {names:?}");
    }
    // a selection download of the one recipe
    let sel = src.tmp.path().join("selection.zip");
    let (m, _) = src.svc.export_selection(std::fs::File::create(&sel).unwrap(), &["soup".to_string()]).await.unwrap();
    assert_eq!((m.counts.recipes, m.counts.pictures), (1, 4));
    let mut want = vec!["simmer-backup.json".to_string(), "recipes/soup.cook".into()];
    want.extend([&a, &ta, &b, &tb].iter().map(|p| format!("recipes/{p}")));
    want.sort();
    assert_eq!(zip_names(&std::fs::read(&sel).unwrap()), want);
    let backup = std::fs::read(&full).unwrap();
    let selection = std::fs::read(&sel).unwrap();
    drop(src);

    // each goes back into an empty collection with its pictures
    for (what, bytes) in [("backup", backup), ("selection", selection)] {
        let Some(dst) = Fx::new(&[]).await else { return };
        let file = dst.tmp.path().join("in.zip");
        std::fs::write(&file, &bytes).unwrap();
        let r = dst.svc.import_file(&file, BackupImportRequest::default(), false).await.unwrap();
        assert_eq!((r.pictures.added, r.pictures.missing), (4, 0), "{what}: {:?}", r.pictures);
        for p in [&a, &ta, &b, &tb] {
            assert!(dst.remote_has(p), "{what}: {p}");
        }
        let d = dst.svc.get_recipe("soup").await.unwrap();
        assert_eq!(paths(&d.source_images), vec![a.as_str(), b.as_str()], "{what}");
        assert_eq!(d.source_images[0].thumb_url.as_deref(), Some(images::thumb_url(&ta, Some(&dst.remote_blob(&ta))).as_str()), "{what}");
    }
}

// ----- removal, the cleanup, undelete, history restore ------------------------------------------

#[tokio::test]
async fn deleting_keeps_source_pictures_others_name_and_undelete_brings_the_rest_back() {
    let (a, b, c, d, e) = (pic("a.jpg"), pic("b.png"), pic("c.webp"), pic("d-lossless.webp"), pic("e-progressive.jpg"));
    let ta = thumb_of(&a);
    // soup names five source pictures; four of them another recipe still names, each in a
    // different role
    let stew = format!("---\ntitle: Stew\nimage: {b}\nimages: [{c}]\nsource_images: [{e}]\n---\n\nSimmer. [- image: {d} -]\n");
    let seed: Vec<(&str, Vec<u8>)> = vec![
        ("soup.cook", sources_text("Soup", &[&a, &b, &c, &d, &e]).into_bytes()),
        ("stew.cook", stew.into_bytes()),
        (a.as_str(), fixture_bytes("a.jpg")),
        (ta.as_str(), fixture_bytes("a-thumb.jpg")),
        (b.as_str(), fixture_bytes("b.png")),
        (c.as_str(), fixture_bytes("c.webp")),
        (d.as_str(), fixture_bytes("d-lossless.webp")),
        (e.as_str(), fixture_bytes("e-progressive.jpg")),
    ];
    let (fx, _g) = fixture_with!(&seed, |_| {});

    // the cleanup never removes a picture a recipe names only as a source picture
    let gc = fx.svc.gc_images(true).await.unwrap();
    assert!(gc.unreferenced.is_empty(), "{:?}", gc.unreferenced);

    let soup = fx.svc.get_recipe("soup").await.unwrap();
    fx.svc.delete_recipe_opts("soup", rev(&soup.summary.blob_sha)).await.unwrap();
    assert_eq!(fx.last_commit_status(), vec![format!("D {a}"), format!("D {ta}"), "D soup.cook".to_string()], "only the picture nothing else names");
    for p in [&b, &c, &d, &e] {
        assert!(fx.remote_has(p), "{p} is still named by stew");
    }

    // recently deleted counts the source pictures; undelete brings back the removed one
    let list = fx.svc.deleted_recipes(DeletedQuery::default()).await.unwrap();
    let entry = list.recipes.iter().find(|r| r.path == "soup.cook").expect("listed");
    assert_eq!(entry.picture_count, 5);
    let preview = fx.svc.deleted_recipe_preview(&entry.commit, "soup.cook").await.unwrap();
    assert_eq!(preview.detail.source_images.len(), 5);
    let r = fx.svc.undelete_recipe_opts(UndeleteRequest { commit: entry.commit.clone(), path: "soup.cook".into(), ..Default::default() }, WriteOptions::default()).await.unwrap();
    assert_eq!(r.restored_pictures, vec![a.clone(), ta.clone()], "the picture and its thumbnail");
    assert!(fx.remote_has(&a) && fx.remote_has(&ta), "with its thumbnail");
    assert_eq!(paths(&fx.svc.get_recipe("soup").await.unwrap().source_images), vec![a.as_str(), b.as_str(), c.as_str(), d.as_str(), e.as_str()]);
}

#[tokio::test]
async fn a_bulk_remove_keeps_a_source_picture_another_recipe_names() {
    let (a, b) = (pic("a.jpg"), pic("b.png"));
    let seed: Vec<(&str, Vec<u8>)> = vec![
        ("soup.cook", sources_text("Soup", &[&a, &b]).into_bytes()),
        ("card.cook", sources_text("Card", &[&b]).into_bytes()),
        (a.as_str(), fixture_bytes("a.jpg")),
        (b.as_str(), fixture_bytes("b.png")),
    ];
    let (fx, _g) = fixture_with!(&seed, |_| {});
    let p = as_preview(fx.svc.remove_recipes_opts(RecipesRemove { recipes: vec!["soup".into()] }, preview()).await.unwrap());
    let mut targets: Vec<&str> = p.targets.iter().map(|t| t.path.as_str()).collect();
    targets.sort();
    let mut want = vec![a.as_str(), "soup.cook"];
    want.sort();
    assert_eq!(targets, want, "b stays: card names it");
    as_done(fx.svc.remove_recipes_opts(RecipesRemove { recipes: vec!["soup".into()] }, with_token(&p.preview_token)).await.unwrap());
    assert!(!fx.remote_has(&a) && fx.remote_has(&b));
}

#[tokio::test]
async fn restoring_an_old_version_brings_back_or_drops_its_source_pictures() {
    let a = pic("a.jpg");
    let lost = ghost(9);
    let seed: Vec<(&str, Vec<u8>)> = vec![("soup.cook", sources_text("Soup", &[&a, &lost]).into_bytes()), (a.as_str(), fixture_bytes("a.jpg"))];
    let (fx, _g) = fixture_with!(&seed, |_| {});
    let first = fx.svc.recipe_history("soup", HistoryQuery::default()).await.unwrap().versions[0].commit.clone();
    let d = fx.svc.get_recipe("soup").await.unwrap();
    let r = fx.svc.update_recipe_opts("soup", RecipeInput { source_images: Some(vec![]), ..structured("Soup") }, rev(&d.summary.blob_sha)).await.unwrap();
    assert!(!fx.remote_has(&a));
    let rev1 = r.revision.unwrap();

    // a picture found nowhere refuses the restore ...
    let e = fx.svc.restore_recipe_opts("soup", RestoreRequest { commit: first.clone(), ..Default::default() }, rev(&rev1)).await.unwrap_err();
    assert_eq!(e.code(), "missing_pictures", "{e:?}");
    // ... unless it is dropped: then only that value leaves the list
    let r = fx.svc.restore_recipe_opts("soup", RestoreRequest { commit: first.clone(), drop_missing_pictures: true, ..Default::default() }, rev(&rev1)).await.unwrap();
    assert_eq!((r.restored_pictures.clone(), r.dropped_pictures.clone()), (vec![a.clone()], vec![lost.clone()]));
    assert!(fx.remote_has(&a));
    let (_, text) = fx.svc.get_cook("soup", false).await.unwrap();
    assert!(text.contains(&a) && !text.contains(&lost), "{text}");
    assert_eq!(paths(&fx.svc.get_recipe("soup").await.unwrap().source_images), vec![a.as_str()]);

    // dropping the only source picture removes the key
    let only = fx.svc.get_recipe("soup").await.unwrap();
    let r = fx.svc.update_recipe_opts("soup", cook(&sources_text("Soup", &[&lost])), rev(&only.summary.blob_sha));
    // the ghost is a new reference here, so the save itself is refused; write it from outside
    assert_eq!(r.await.unwrap_err().code(), "image_not_found");
    let ghost_text = sources_text("Soup", &[&lost]);
    let ghost_commit = fx.external_commit(&[("soup.cook", Some(ghost_text.as_str()))], "a picture from elsewhere");
    fx.svc.sync_inner(false, "test").await.unwrap();
    let cur = fx.svc.get_recipe("soup").await.unwrap();
    fx.svc.update_recipe_opts("soup", cook("---\ntitle: Soup\n---\n\nBoil @water{1%l}.\n"), rev(&cur.summary.blob_sha)).await.unwrap();
    let cur = fx.svc.get_recipe("soup").await.unwrap();
    fx.svc.restore_recipe_opts("soup", RestoreRequest { commit: ghost_commit, drop_missing_pictures: true, ..Default::default() }, rev(&cur.summary.blob_sha)).await.unwrap();
    let (_, text) = fx.svc.get_cook("soup", false).await.unwrap();
    assert!(!text.contains("source_images"), "{text}");
}

// ----- drafts ------------------------------------------------------------------------------------

struct Model {
    url: String,
    bodies: Arc<Mutex<Vec<Value>>>,
}

/// OpenAI-style stub: `respond(n)` is the JSON content of the n-th answer (0-based).
async fn model_server(respond: impl Fn(usize) -> Value + Send + Sync + 'static) -> Model {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let b = bodies.clone();
    let respond = Arc::new(respond);
    let app = axum::Router::new()
        .route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let (b, respond) = (b.clone(), respond.clone());
                async move {
                    let n = {
                        let mut g = b.lock().unwrap();
                        g.push(body);
                        g.len() - 1
                    };
                    let text = json!({"choices": [{"message": {"role": "assistant", "content": respond(n).to_string()}}]}).to_string();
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

fn card_recipe() -> Value {
    json!({"recipe": {"title": "Grandma's Pancakes", "description": null, "servings": 4, "prep_minutes": null, "cook_minutes": 15,
        "source": null, "tags": [], "categories": [], "body": "Mix @flour{2%cups} and @eggs{2}.\n\nFry for ~{3%minutes} per side.\n"}, "warnings": []})
}

fn two_recipes() -> Value {
    json!({"recipes": [{"title": "Grandma's Pancakes", "start": null, "end": null}, {"title": "Waffles", "start": null, "end": null}]})
}

fn ai_service(fx: &Fx, model: &Model, tweak: impl FnOnce(&mut Config)) -> AppService {
    let mut cfg = fx.cfg.clone();
    cfg.llm_base_url = model.url.clone();
    cfg.llm_base_url_fallback = String::new();
    cfg.llm_vision_model = Some("vision-test".into());
    tweak(&mut cfg);
    fx.service_with(cfg)
}

/// `jpeg` with an EXIF block (APP1) that says "turn 90° clockwise" (orientation 6) and holds
/// text that stands for a location.
fn with_exif(jpeg: &[u8]) -> Vec<u8> {
    let mut tiff = b"MM\0*\0\0\0\x08".to_vec();
    tiff.extend_from_slice(&1u16.to_be_bytes());
    tiff.extend_from_slice(&0x0112u16.to_be_bytes());
    tiff.extend_from_slice(&3u16.to_be_bytes());
    tiff.extend_from_slice(&1u32.to_be_bytes());
    tiff.extend_from_slice(&6u16.to_be_bytes());
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&0u32.to_be_bytes());
    tiff.extend_from_slice(b"GPS-SECRET-PLACE");
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend(tiff);
    let mut out = jpeg[..2].to_vec();
    out.extend([0xFF, 0xE1]);
    out.extend(((payload.len() + 2) as u16).to_be_bytes());
    out.extend(payload);
    out.extend(&jpeg[2..]);
    out
}

fn picture_request(pictures: &[(&str, Vec<u8>)], extra: Value) -> DraftRequest {
    let mut body = json!({"source": "image", "images": pictures.iter().map(|(mt, b)| json!({"media_type": mt, "data": b64(b)})).collect::<Vec<_>>()});
    body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

#[tokio::test]
async fn a_picture_draft_keeps_its_pictures_and_saving_commits_them() {
    let (fx, _g) = fixture_with!(&[] as &[(&str, &[u8])], |_| {});
    let model = model_server(|_| card_recipe()).await;
    let svc = ai_service(&fx, &model, |_| {});
    let card = with_exif(&fixture_bytes("a.jpg"));
    let page = fixture_bytes("f-alpha.webp");
    let answer = svc.draft_recipe(picture_request(&[("image/jpeg", card.clone()), ("image/webp", page)], json!({}))).await.unwrap();
    let DraftAnswer::Draft(r) = answer else { panic!("a draft") };
    assert!(r.warnings.iter().all(|w| !w.starts_with("Picture ")), "{:?}", r.warnings);
    let kept = r.draft.source_images.clone();
    assert_eq!(kept.len(), 2, "in the request's order");
    assert!(kept.iter().all(|p| p.ends_with(".jpg") && images::is_picture_ref(p)), "{kept:?}");
    assert!(r.draft.image.is_none(), "not the main picture");

    // the kept files: re-encoded JPEG, turned upright, without the EXIF block, with thumbnails
    let pending = fx.pending_files();
    for p in &kept {
        let pp = images::PicturePath::parse(p).unwrap();
        assert!(pending.contains(&pp.file_name()), "{p} pending: {pending:?}");
        assert!(pending.contains(&images::PicturePath::thumbnail(&pp.hash, images::MediaType::Jpeg).file_name()), "thumbnail of {p}: {pending:?}");
    }
    let (st, first) = fx.serve(&kept[0]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(images::sniff(&first), Some(images::MediaType::Jpeg));
    assert!(!first.windows(4).any(|w| w == b"Exif") && !first.windows(16).any(|w| w == b"GPS-SECRET-PLACE"), "no EXIF data");
    assert_eq!(images::dimensions(&first), Some((20, 32)), "a.jpg is 32x20; orientation 6 stands it upright");
    assert_ne!(first, card);
    // the preview shows them, resolved from the pending area
    assert_eq!(r.preview.source_images.iter().map(|i| i.path.clone()).collect::<Vec<_>>(), kept);
    assert!(r.preview.source_images.iter().all(|i| i.thumb_url.is_some() && i.width.is_some()), "{:?}", r.preview.source_images);
    let v = serde_json::to_value(&r.draft).unwrap();
    assert_eq!(v["source_images"], json!(kept));

    // the draft's create request carries them; saving commits them with the recipe
    let input = r.draft.to_input();
    assert_eq!(input.source_images.as_ref(), Some(&kept));
    svc.create_recipe_opts(input, key("from-card")).await.unwrap();
    for p in &kept {
        assert!(fx.remote_has(p) && fx.remote_has(&thumb_of(p)), "{p}");
    }
    let d = svc.get_recipe("grandma-s-pancakes").await.unwrap();
    assert_eq!(d.source_images.iter().map(|i| i.path.clone()).collect::<Vec<_>>(), kept);
    assert!(d.summary.image.is_none() && d.images.is_empty());
}

#[tokio::test]
async fn a_picture_that_cannot_be_kept_is_a_warning_and_the_draft_is_still_answered() {
    let (fx, _g) = fixture_with!(&[] as &[(&str, &[u8])], |_| {});
    let model = model_server(|_| card_recipe()).await;
    // not decodable (a PNG header and nothing more), and one that is fine
    let broken = [vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A], vec![0u8; 64]].concat();
    let svc = ai_service(&fx, &model, |_| {});
    let DraftAnswer::Draft(r) = svc.draft_recipe(picture_request(&[("image/png", broken), ("image/png", fixture_bytes("b.png"))], json!({}))).await.unwrap() else {
        panic!("a draft")
    };
    assert_eq!(r.draft.source_images.len(), 1, "{:?}", r.draft.source_images);
    assert!(r.warnings.contains(&"Picture 1 was not kept with the recipe: it could not be read as a picture.".to_string()), "{:?}", r.warnings);

    // too large to fit IMAGE_MAX_BYTES even at the lowest quality
    let small = ai_service(&fx, &model, |c| c.images.max_bytes = 120);
    let DraftAnswer::Draft(r) = small.draft_recipe(picture_request(&[("image/jpeg", fixture_bytes("e-progressive.jpg"))], json!({}))).await.unwrap() else { panic!() };
    assert!(r.draft.source_images.is_empty());
    assert_eq!(r.warnings.iter().filter(|w| w.starts_with("Picture 1 was not kept with the recipe: it does not fit in 120 bytes")).count(), 1, "{:?}", r.warnings);
    assert!(serde_json::to_value(&r.draft).unwrap().get("source_images").is_none(), "absent when none was kept");

    // the pending area is full (a picture that is not pending yet: one that is only gets its
    // time refreshed)
    let full = ai_service(&fx, &model, |c| c.images.pending_max_bytes = 1);
    let DraftAnswer::Draft(r) = full.draft_recipe(picture_request(&[("image/webp", fixture_bytes("c.webp"))], json!({}))).await.unwrap() else { panic!() };
    assert!(r.draft.source_images.is_empty());
    assert!(r.warnings.iter().any(|w| w.starts_with("Picture 1 was not kept with the recipe: the server has no room")), "{:?}", r.warnings);
}

#[tokio::test]
async fn choose_keeps_nothing_and_pick_or_combine_keep_the_pictures_sent_again() {
    let (fx, _g) = fixture_with!(&[] as &[(&str, &[u8])], |_| {});
    // the first question of each request is answered with the list; a pick or combine is
    // repaired once to a recipe
    let model = model_server(|n| if n == 0 { two_recipes() } else if n % 2 == 1 { two_recipes() } else { card_recipe() }).await;
    let svc = ai_service(&fx, &model, |_| {});
    let pics = [("image/png", fixture_bytes("b.png"))];
    let answer = svc.draft_recipe(picture_request(&pics, json!({"choices": true}))).await.unwrap();
    assert!(matches!(answer, DraftAnswer::Choose(_)), "a choice of recipes");
    assert!(fx.pending_files().is_empty(), "nothing kept for a choose answer: {:?}", fx.pending_files());

    for extra in [json!({"choices": true, "pick": {"title": "Waffles"}}), json!({"combine": true})] {
        let DraftAnswer::Draft(r) = svc.draft_recipe(picture_request(&pics, extra.clone())).await.unwrap() else { panic!("{extra}: a draft") };
        assert_eq!(r.draft.source_images.len(), 1, "{extra}: {:?}", r.warnings);
    }
    // a failed request keeps nothing either
    let none = model_server(|_| json!({"recipe": null, "reason": "no recipe here"})).await;
    let (fx2_svc, before) = (ai_service(&fx, &none, |_| {}), fx.pending_files().len());
    let e = fx2_svc.draft_recipe(picture_request(&[("image/jpeg", fixture_bytes("a.jpg"))], json!({}))).await.unwrap_err();
    assert_eq!(e.code(), "no_recipe_found");
    assert_eq!(fx.pending_files().len(), before);
}

const PANCAKES: &str = "---\ntitle: Pancakes\n---\n\nMix @flour{2%cups}.\n\nFry for ~{3%minutes} per side.\n";

#[tokio::test]
async fn other_sources_and_variations_never_carry_source_images() {
    let a = pic("a.jpg");
    let original = format!("---\ntitle: Pancakes\nsource_images: [{a}]\n---\n\nMix @flour{{2%cups}}.\n\nFry for ~{{3%minutes}} per side.\n");
    let seed: Vec<(&str, Vec<u8>)> = vec![("pancakes.cook", original.into_bytes()), ("plain.cook", PANCAKES.as_bytes().to_vec()), (a.as_str(), fixture_bytes("a.jpg"))];
    let (fx, _g) = fixture_with!(&seed, |_| {});
    let variation = json!({"recipe": {"title": "Pancakes (low acid)", "description": null, "servings": null, "tags": [], "categories": [],
        "body": "Mix @flour{2%cups}.\n\nFry for ~{3%minutes} per side.\n"}, "changes": ["Nothing much"], "warnings": []});
    let model = model_server(move |_| variation.clone()).await;
    let svc = ai_service(&fx, &model, |_| {});

    // pasted text
    let req: DraftRequest = serde_json::from_value(json!({"source": "text", "text": "Pancakes: mix 2 cups flour, fry 3 minutes per side."})).unwrap();
    let r = svc.draft_recipe(req).await.unwrap().into_draft().unwrap();
    assert!(r.draft.source_images.is_empty());
    assert!(serde_json::to_value(&r.draft).unwrap().get("source_images").is_none());
    assert!(r.draft.to_input().source_images.is_none());

    // a variation of a recipe with source pictures takes none of them, also with copy_image
    for copy in [false, true] {
        let req: DraftRequest = serde_json::from_value(json!({"source": "variation", "recipe": "pancakes", "instruction": "less acid", "copy_image": copy})).unwrap();
        let r = svc.draft_recipe(req).await.unwrap().into_draft().unwrap();
        assert!(r.draft.source_images.is_empty(), "copy_image {copy}");
        assert!(serde_json::to_value(&r.draft).unwrap().get("source_images").is_none());
        assert!(!r.preview.source.contains("source_images"), "{}", r.preview.source);
        assert!(r.preview.source_images.is_empty());
        if !copy {
            let saved = svc.create_recipe_opts(r.draft.to_input(), key("variation-save")).await.unwrap();
            let d = saved.recipe.unwrap();
            assert!(d.source_images.is_empty(), "the saved variation has none");
            let (_, text) = svc.get_cook(&d.summary.path, false).await.unwrap();
            assert!(!text.contains("source_images"), "{text}");
        }
    }
    assert_eq!(model.bodies.lock().unwrap().len(), 3);
}
