//! Import of other apps' exports (docs/BACKUP.md, "Exports from other apps"): schema.org
//! Recipe JSON, Nextcloud Cookbook, Mealie, Tandoor and Paprika are converted to `.cook`
//! files while the upload is read, and everything after that is the ordinary Import:
//! preview, matches, pictures, apply. Also: a gzip bomb, a JSON file that is not a recipe,
//! the nested-archive limits, and that importing the same export again adds nothing.

mod common;

use std::io::Write;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::Value;
use simmer::backup::{Choices, ItemReport, Source, Staged};
use simmer::cooklang::Derived;
use simmer::models::BulkOptions;
use simmer::service::{AppService, BackupImportReport, BackupImportRequest, ImportRights};
use tower::ServiceExt;

macro_rules! fixture {
    () => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("soup.cook", "---\ntitle: Soup\n---\n\nBoil @water{1%l}.\n")], |_| {}).await {
            Some(f) => (f, guard),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

fn fx_file(path: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/import_formats/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default();
    for (n, b) in entries {
        w.start_file(*n, o).unwrap();
        w.write_all(b).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn gz(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(b).unwrap();
    e.finish().unwrap()
}

/// A Paprika export: one gzipped JSON object per entry.
fn paprika_export() -> Vec<u8> {
    let a = gz(&fx_file("paprika/banana-bread.json"));
    let b = gz(&fx_file("paprika/plain-rice.json"));
    zip_of(&[("Banana Bread.paprikarecipe", &a), ("Plain Rice.paprikarecipe", &b)])
}

/// A Tandoor "Default" export: a zip of one zip per recipe.
fn tandoor_export() -> Vec<u8> {
    let inner = zip_of(&[("recipe.json", &fx_file("tandoor/goulash/recipe.json")), ("image.jpg", &fx_file("tandoor/goulash/image.jpg"))]);
    zip_of(&[("goulash.zip", &inner)])
}

fn mealie_export() -> Vec<u8> {
    zip_of(&[
        ("recipes/pancakes/pancakes.json", &fx_file("mealie/recipes/pancakes/pancakes.json")),
        ("recipes/pancakes/images/original.png", &fx_file("mealie/recipes/pancakes/images/original.png")),
        ("recipes/pancakes/images/min-original.webp", &fx_file("mealie/recipes/pancakes/images/min-original.webp")),
    ])
}

fn nextcloud_export() -> Vec<u8> {
    zip_of(&[
        ("Lemon Cake/recipe.json", &fx_file("nextcloud/Lemon Cake/recipe.json")),
        ("Lemon Cake/full.jpg", &fx_file("nextcloud/Lemon Cake/full.jpg")),
        ("Lemon Cake/thumb.jpg", &fx_file("nextcloud/Lemon Cake/thumb.jpg")),
    ])
}

async fn upload(svc: &AppService, files: &[(&str, &[u8])]) -> Result<Staged, simmer::error::AppError> {
    let pending = svc.import_staging().begin().unwrap();
    let mut sources = vec![];
    for (i, (name, bytes)) in files.iter().enumerate() {
        let path = pending.raw_path(i);
        std::fs::write(&path, bytes).unwrap();
        sources.push(Source { name: name.to_string(), path });
    }
    svc.stage_import(pending, sources).await
}

async fn preview_of(svc: &AppService, id: &str) -> BackupImportReport {
    svc.backup_import(id, BackupImportRequest::default(), ImportRights::all(), BulkOptions { preview: true, ..Default::default() }).await.unwrap()
}

async fn apply(svc: &AppService, id: &str, token: &str) -> BackupImportReport {
    svc.backup_import(id, BackupImportRequest { choices: Choices::default(), accounts: false }, ImportRights::all(), with_token(token)).await.unwrap()
}

fn item<'a>(r: &'a BackupImportReport, name: &str) -> &'a ItemReport {
    r.items.iter().find(|i| i.name == name).unwrap_or_else(|| panic!("no item {name} in {:#?}", r.items))
}

/// The staged text of the recipe `name`, and what it says.
fn staged_text(svc: &AppService, staged: &Staged, name: &str) -> (String, Derived) {
    let r = staged.recipes.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("no staged recipe {name} in {:?}", staged.recipes));
    let (_, text) = svc.staged_recipe_text(&staged.id, r.index).unwrap();
    let d = simmer::cooklang::parse(&text).derive(name);
    (text, d)
}

fn picture_of(text: &str) -> Option<String> {
    simmer::images::pictures_of_text(text).main
}

fn format_of(staged: &Staged, name: &str) -> String {
    staged.recipes.iter().find(|r| r.name == name).and_then(|r| r.converted.as_ref()).map(|c| c.format.clone()).unwrap_or_default()
}

fn warnings_of<'a>(staged: &'a Staged, name: &str) -> &'a [String] {
    staged.recipes.iter().find(|r| r.name == name).and_then(|r| r.converted.as_ref()).map(|c| c.warnings.as_slice()).unwrap_or(&[])
}

/// GET as the service's own principal; (status, body, content type).
async fn get(fx: &Fx, uri: &str) -> (StatusCode, Vec<u8>, String) {
    let (svc, login) = session::offline(&fx.svc, "importer", true);
    let mut b = Request::builder().method("GET").uri(uri);
    for (k, v) in login.headers() {
        b = b.header(k, v);
    }
    let resp = simmer::routes::app(svc).oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    (status, resp.into_body().collect().await.unwrap().to_bytes().to_vec(), ct)
}

// ----- each format ------------------------------------------------------------------------------

#[tokio::test]
async fn schema_org_json_is_converted() {
    let (fx, _g) = fixture!();
    let staged = upload(&fx.svc, &[("recipes.json", &fx_file("schema-org/recipes.json"))]).await.unwrap();
    assert_eq!(staged.kind, "files");
    assert_eq!(staged.recipes.len(), 2, "{:?} {:?}", staged.recipes, staged.notes);
    let (text, d) = staged_text(&fx.svc, &staged, "tomato-soup.cook");
    assert_eq!(d.title.as_deref(), Some("Tomato Soup"));
    assert_eq!(d.description.as_deref(), Some("A quick soup."));
    assert_eq!(d.servings, Some(4));
    assert_eq!((d.prep_minutes, d.cook_minutes), (Some(10), Some(25)));
    assert_eq!(d.source.as_deref(), Some("https://example.org/tomato-soup"));
    assert_eq!(d.author.as_deref(), Some("Ann Example"));
    assert_eq!(d.tags, ["soup", "vegetarian"]);
    assert_eq!(d.categories, ["Starter"]);
    assert!(text.contains("@tomatoes{800%g}"), "{text}");
    assert_eq!(picture_of(&text), None);
    assert_eq!(format_of(&staged, "tomato-soup.cook"), "schema-org");
    let w = warnings_of(&staged, "tomato-soup.cook");
    assert!(!w.iter().any(|w| w.contains("without AI")), "the general line is not repeated per recipe: {w:?}");
    assert!(w.iter().any(|w| w.contains("keywords")), "{w:?}");
    assert!(w.iter().any(|w| w.contains("link") && w.contains("not downloaded")), "{w:?}");
    // the second recipe sits in an @graph; it states no servings or times, so there are none
    let (_, d) = staged_text(&fx.svc, &staged, "garlic-toast.cook");
    assert_eq!(d.title.as_deref(), Some("Garlic Toast"));
    assert_eq!((d.servings, d.prep_minutes, d.cook_minutes, d.source.as_deref()), (None, None, None, None));

    let p = preview_of(&fx.svc, &staged.id).await;
    let it = item(&p, "tomato-soup.cook");
    assert_eq!(it.kind, Some("new"));
    assert_eq!(it.converted.as_ref().unwrap().entry, "recipes.json (recipe 1)");
    assert_eq!(p.summary.formats.get("schema-org"), Some(&2));
    let v = serde_json::to_value(&p).unwrap();
    let j = v["items"].as_array().unwrap().iter().find(|i| i["name"] == "tomato-soup.cook").unwrap();
    assert_eq!(j["converted"]["format"], "schema-org");
    assert!(j["converted"]["warnings"].as_array().is_some_and(|w| !w.is_empty()));
    // every recipe item of this upload was converted
    assert!(v["items"].as_array().unwrap().iter().all(|i| i["converted"].is_object()), "{v}");
}

#[tokio::test]
async fn nextcloud_cookbook_with_its_picture() {
    let (fx, _g) = fixture!();
    let staged = upload(&fx.svc, &[("cookbook.zip", &nextcloud_export())]).await.unwrap();
    assert_eq!(staged.recipes.len(), 1, "{:?}", staged.notes);
    assert!(staged.notes.is_empty(), "the thumbnail beside the recipe is the app's own: {:?}", staged.notes);
    let (text, d) = staged_text(&fx.svc, &staged, "lemon-cake.cook");
    assert_eq!(d.title.as_deref(), Some("Lemon Cake"));
    assert_eq!(d.servings, Some(8));
    assert_eq!((d.prep_minutes, d.cook_minutes), (Some(20), Some(40)));
    assert_eq!(d.source.as_deref(), Some("https://example.org/lemon-cake"));
    assert_eq!(d.tags, ["cake", "lemon"]);
    assert_eq!(d.categories, ["Baking"]);
    let pic = picture_of(&text).expect("the picture is linked");
    assert!(staged.pictures.iter().any(|p| p.path == pic), "{:?}", staged.pictures);
    assert_eq!(format_of(&staged, "lemon-cake.cook"), "nextcloud-cookbook");
    let w = warnings_of(&staged, "lemon-cake.cook");
    assert!(w.iter().any(|w| w.contains("Not taken over") && w.contains("nutrition") && w.contains("tools")), "{w:?}");
    let p = preview_of(&fx.svc, &staged.id).await;
    assert_eq!(p.pictures.added, 1, "{:?}", p.pictures);
}

#[tokio::test]
async fn mealie_export_with_its_picture() {
    let (fx, _g) = fixture!();
    let staged = upload(&fx.svc, &[("mealie.zip", &mealie_export())]).await.unwrap();
    assert_eq!(staged.recipes.len(), 1, "{:?}", staged.notes);
    assert!(staged.notes.is_empty(), "min-original is the app's own: {:?}", staged.notes);
    let (text, d) = staged_text(&fx.svc, &staged, "pancakes.cook");
    assert_eq!(d.title.as_deref(), Some("Pancakes"));
    assert_eq!(d.servings_text.as_deref(), Some("6 pancakes"));
    assert_eq!((d.prep_minutes, d.cook_minutes), (Some(10), Some(75)));
    assert_eq!(d.source.as_deref(), Some("https://example.org/pancakes"));
    assert_eq!(d.tags, ["sweet"]);
    assert_eq!(d.categories, ["Breakfast"]);
    assert!(text.contains("== Batter =="), "{text}");
    assert!(text.contains("They freeze well."), "{text}");
    assert!(text.contains("@milk{500%ml}"), "{text}");
    let pic = picture_of(&text).expect("the picture is linked");
    assert!(pic.ends_with(".png"), "{pic}");
    assert_eq!(format_of(&staged, "pancakes.cook"), "mealie");
}

#[tokio::test]
async fn tandoor_nested_archives() {
    let (fx, _g) = fixture!();
    let staged = upload(&fx.svc, &[("tandoor.zip", &tandoor_export())]).await.unwrap();
    assert_eq!(staged.recipes.len(), 1, "{:?}", staged.notes);
    let (text, d) = staged_text(&fx.svc, &staged, "goulash.cook");
    assert_eq!(d.title.as_deref(), Some("Goulash"));
    assert_eq!(d.servings, Some(6));
    assert_eq!((d.prep_minutes, d.cook_minutes), (Some(20), Some(120)));
    assert_eq!(d.source.as_deref(), Some("https://example.org/goulash"));
    assert_eq!(d.tags, ["stew", "beef"]);
    assert!(text.contains("== Brown =="), "{text}");
    assert!(text.contains("@beef{800%g}"), "{text}");
    assert!(!text.contains("Meat"), "the heading is left out: {text}");
    assert!(picture_of(&text).is_some_and(|p| p.ends_with(".jpg")), "{text}");
    assert_eq!(format_of(&staged, "goulash.cook"), "tandoor");
    assert!(warnings_of(&staged, "goulash.cook").iter().any(|w| w.contains("heading")));
}

#[tokio::test]
async fn tandoor_nesting_counts_against_the_limits() {
    let (fx, _g) = fixture!();
    let mut cfg = fx.cfg.clone();
    cfg.security.import_archive_max_entries = 3;
    let svc = fx.service_with(cfg);
    let inner = zip_of(&[("recipe.json", &fx_file("tandoor/goulash/recipe.json")), ("image.jpg", &fx_file("tandoor/goulash/image.jpg"))]);
    // two entries outside, four inside: more than three in all
    let outer = zip_of(&[("a.zip", &inner), ("b.zip", &inner)]);
    let e = upload(&svc, &[("tandoor.zip", &outer)]).await.unwrap_err();
    assert!(e.to_string().contains("IMPORT_ARCHIVE_MAX_ENTRIES"), "{e}");
    // an archive in an archive in an archive is not opened
    let deeper = zip_of(&[("x.zip", &zip_of(&[("inner.zip", &inner)]))]);
    let staged = upload(&fx.svc, &[("deep.zip", &deeper)]).await.unwrap();
    assert!(staged.recipes.is_empty());
    assert!(staged.notes.iter().any(|n| n.name == "x.zip" && n.result == "skipped"), "{:?}", staged.notes);
}

#[tokio::test]
async fn paprika_export_and_a_single_recipe() {
    let (fx, _g) = fixture!();
    let staged = upload(&fx.svc, &[("My Recipes.paprikarecipes", &paprika_export())]).await.unwrap();
    assert_eq!(staged.recipes.len(), 2, "{:?}", staged.notes);
    let (text, d) = staged_text(&fx.svc, &staged, "banana-bread.cook");
    assert_eq!(d.title.as_deref(), Some("Banana Bread"));
    assert_eq!(d.description.as_deref(), Some("Uses old bananas."));
    assert_eq!(d.servings_text.as_deref(), Some("1 loaf"));
    assert_eq!((d.prep_minutes, d.cook_minutes), (Some(15), Some(50)));
    assert_eq!(d.source.as_deref(), Some("https://example.org/banana-bread"));
    assert_eq!(d.author.as_deref(), Some("Example Kitchen"));
    assert_eq!(d.categories, ["Baking", "Snacks"]);
    assert!(text.contains("Keeps three days."), "{text}");
    assert!(picture_of(&text).is_some_and(|p| p.ends_with(".jpg")), "{text}");
    assert_eq!(format_of(&staged, "banana-bread.cook"), "paprika");
    assert!(warnings_of(&staged, "banana-bread.cook").iter().any(|w| w.contains("rating")));
    let (text, d) = staged_text(&fx.svc, &staged, "plain-rice.cook");
    assert_eq!(d.servings, Some(2));
    assert_eq!((d.prep_minutes, d.cook_minutes, d.source.as_deref()), (None, Some(15), None));
    assert_eq!(picture_of(&text), None);

    // one .paprikarecipe on its own, whatever its name
    let one = gz(&fx_file("paprika/plain-rice.json"));
    let staged = upload(&fx.svc, &[("rice.bin", &one)]).await.unwrap();
    assert_eq!(staged.recipes.len(), 1, "{:?}", staged.notes);
    assert_eq!(format_of(&staged, "plain-rice.cook"), "paprika");
}

// ----- what is not a recipe, and hostile files ------------------------------------------------

#[tokio::test]
async fn a_gzip_bomb_and_a_json_that_is_no_recipe_are_notes() {
    let (fx, _g) = fixture!();
    // 64 MB of spaces, a few kB packed: far beyond the cap of one entry
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    let chunk = vec![b' '; 1 << 20];
    for _ in 0..64 {
        e.write_all(&chunk).unwrap();
    }
    let bomb = e.finish().unwrap();
    assert!(bomb.len() < 200_000);
    let export = zip_of(&[("bomb.paprikarecipe", &bomb), ("ok.paprikarecipe", &gz(&fx_file("paprika/plain-rice.json")))]);
    let staged = upload(&fx.svc, &[("export.paprikarecipes", &export), ("settings.json", &fx_file("not-a-recipe.json"))]).await.unwrap();
    assert_eq!(staged.recipes.len(), 1, "the rest is read: {:?}", staged.notes);
    let bomb_note = staged.notes.iter().find(|n| n.name == "bomb.paprikarecipe").expect("a note for the bomb");
    assert_eq!(bomb_note.result, "failed");
    assert!(bomb_note.reason.contains("more than"), "{bomb_note:?}");
    let json_note = staged.notes.iter().find(|n| n.name == "settings.json").expect("a note for the JSON file");
    assert_eq!(json_note.result, "skipped");
    assert!(json_note.reason.contains("not a recipe"), "{json_note:?}");
    let p = preview_of(&fx.svc, &staged.id).await;
    assert_eq!(item(&p, "bomb.paprikarecipe").result, "failed");
    assert_eq!(item(&p, "settings.json").result, "skipped");
}

// ----- after the apply step -----------------------------------------------------------------------

#[tokio::test]
async fn applied_recipes_parse_their_pictures_are_served_and_a_second_import_adds_nothing() {
    let (fx, _g) = fixture!();
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("My Recipes.paprikarecipes", paprika_export()),
        ("mealie.zip", mealie_export()),
        ("tandoor.zip", tandoor_export()),
        ("cookbook.zip", nextcloud_export()),
        ("recipes.json", fx_file("schema-org/recipes.json")),
    ];
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    let staged = upload(&fx.svc, &refs).await.unwrap();
    assert_eq!(staged.recipes.len(), 7, "{:?}", staged.notes);
    let p = preview_of(&fx.svc, &staged.id).await;
    assert_eq!(p.summary.added, 7, "{:#?}", p.items);
    assert_eq!(p.summary.formats.len(), 5, "{:?}", p.summary.formats);
    let r = apply(&fx.svc, &staged.id, p.preview_token.as_deref().unwrap()).await;
    assert_eq!(r.summary.added, 7);
    assert!(r.commit.is_some());
    // four pictures, two of them the same file (Paprika's and Nextcloud's): written once
    assert_eq!(r.pictures.added, 3, "{:?}", r.pictures);
    for it in r.items.iter().filter(|i| i.result == "added") {
        assert!(it.converted.is_some(), "{it:?}");
        let id = it.id.unwrap();
        let (s, body, _) = get(&fx, &format!("/api/recipes/{id}/cook")).await;
        assert_eq!(s, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let text = String::from_utf8(body).unwrap();
        assert_eq!(simmer::cooklang::parse(&text).derive("x.cook").title.as_deref(), it.title.as_deref());
        if let Some(pic) = picture_of(&text) {
            let (s, bytes, ct) = get(&fx, &format!("/{pic}")).await;
            assert_eq!(s, StatusCode::OK, "{pic}");
            assert!(ct.starts_with("image/"), "{ct}");
            assert_eq!(simmer::images::content_hash(&bytes), simmer::images::PicturePath::parse(&pic).unwrap().hash);
        }
        // the recipe is in the index
        let (s, body, _) = get(&fx, &format!("/api/recipes/{id}")).await;
        assert_eq!(s, StatusCode::OK);
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(v["title"].as_str(), it.title.as_deref(), "{v}");
    }

    // the same export again: every recipe is already here, nothing is added
    let staged = upload(&fx.svc, &refs).await.unwrap();
    let p = preview_of(&fx.svc, &staged.id).await;
    assert_eq!(p.summary.added, 0, "{:#?}", p.items);
    assert!(p.items.iter().filter(|i| i.index.is_some()).all(|i| i.kind == Some("identical")), "{:#?}", p.items);
    let r = apply(&fx.svc, &staged.id, p.preview_token.as_deref().unwrap()).await;
    assert!(!r.changed && r.commit.is_none(), "{r:?}");
}

#[tokio::test]
async fn the_command_imports_an_export() {
    let (fx, _g) = fixture!();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("My Recipes.paprikarecipes");
    std::fs::write(&file, paprika_export()).unwrap();
    let r = fx.svc.import_file(&file, BackupImportRequest::default(), false).await.unwrap();
    assert_eq!(r.summary.added, 2, "{:#?}", r.items);
    assert_eq!(r.summary.formats.get("paprika"), Some(&2));
    assert!(fx.remote_file("banana-bread.cook").is_some_and(|t| t.contains("title: Banana Bread")));
}
