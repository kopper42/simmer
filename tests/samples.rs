//! The sample recipes (docs/BACKUP.md, "Sample recipes"): the twelve recipes built into the
//! binary, imported through the ordinary Import into a new collection. Every one of them is
//! free of recipe warnings (the two references to other recipes resolve inside the set), the
//! pictures and the tag definitions and groups arrive, the temporary folder is gone
//! afterwards, and a second import adds nothing.

mod common;

use std::collections::BTreeSet;

use common::*;
use serde_json::json;
use simmer::service::{samples, ImportRights};

macro_rules! fixture_in {
    ($data:expr) => {{
        let guard = DB_LOCK.lock().await;
        let data = $data.to_path_buf();
        match Fx::with::<&str>(&[], move |c| c.data_dir = data).await {
            Some(f) => (guard, f),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

fn leftovers(data: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(data).map(|rd| rd.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with(".samples-")).collect()).unwrap_or_default()
}

#[tokio::test]
async fn the_sample_recipes_import_cleanly_and_only_once() {
    let data = tempfile::tempdir().unwrap();
    let (_g, f) = fixture_in!(data.path());
    assert_eq!(samples::recipe_count(), 12);

    // the preview changes nothing
    let preview = f.svc.import_samples(ImportRights::all(), true).await.expect("preview");
    assert!(preview.preview && !preview.changed, "{preview:?}");
    assert_eq!(preview.summary.added, 12, "{:?}", preview.items);
    assert_eq!(f.commit_count(), 1, "only the seed commit");

    let r = f.svc.import_samples(ImportRights::all(), false).await.expect("import");
    assert_eq!((r.summary.added, r.summary.failed), (12, 0), "{:?}", r.items);
    assert!(r.changed && r.indexed && r.commit.is_some(), "{r:?}");
    assert_eq!(r.upload.kind, "samples");
    // twelve pictures and their thumbnails
    assert_eq!((r.pictures.added, r.pictures.missing, r.pictures.failed.len()), (24, 0, 0), "{:?}", r.pictures);
    assert!(r.definitions.changed, "{:?}", r.definitions);
    assert!(leftovers(data.path()).is_empty(), "the temporary folder is removed: {:?}", leftovers(data.path()));

    // twelve recipes, each without a single warning (no reference_missing among them)
    let tree = git(&f.bare, &["ls-tree", "-r", "--name-only", "main"]);
    let files: BTreeSet<&str> = tree.lines().collect();
    let cooks: Vec<&str> = files.iter().copied().filter(|p| p.ends_with(".cook")).collect();
    assert_eq!(cooks.len(), 12, "{tree}");
    for p in &cooks {
        let text = f.remote_file(p).unwrap();
        assert!(text.contains("\nlicense: CC0-1.0\n") && text.contains("sample"), "{p}");
        let warnings = f.svc.recipe_warnings(&text, p, Some(p)).await;
        assert!(warnings.is_empty(), "{p}: {warnings:#?}");
    }
    assert!(f.remote_file("margherita-pizza.cook").unwrap().contains("@./pizza-dough{"));
    assert!(f.remote_file("skillet-chicken-tacos.cook").unwrap().contains("@./creamy-chipotle-lime-sauce{"));

    // a picture, with its thumbnail, for every recipe; the ten made by AI say so
    let pictures: Vec<&str> = files.iter().copied().filter(|p| p.starts_with("images/")).collect();
    assert_eq!(pictures.iter().filter(|p| !p.contains(".thumb.")).count(), 12, "{pictures:?}");
    assert_eq!(pictures.iter().filter(|p| p.contains(".thumb.")).count(), 12, "{pictures:?}");
    for recipe in &cooks {
        let text = f.remote_file(recipe).unwrap();
        let image = text.lines().find_map(|l| l.strip_prefix("image: ")).unwrap_or_else(|| panic!("{recipe} has a picture"));
        assert!(files.contains(image), "{recipe}: {image}");
        assert!(files.contains(image.replace(".jpg", ".thumb.jpg").as_str()), "{recipe}: thumbnail of {image}");
        let photo = ["potato-leek-soup.cook", "shakshouka.cook"].contains(recipe);
        assert_eq!(text.contains("\nimage_generated: true\n"), !photo, "{recipe}");
    }

    // the definitions and the two groups (no group repeats the categories)
    let tags = serde_json::to_value(f.svc.tag_listing("tag").await.unwrap()).unwrap();
    let defined: BTreeSet<String> = tags["items"].as_array().unwrap().iter().filter(|t| t["defined"] == json!(true)).map(|t| t["name"].as_str().unwrap().to_string()).collect();
    for t in ["sample", "italian", "vegan", "gluten-free", "make-ahead", "component"] {
        assert!(defined.contains(t), "{t} is defined: {defined:?}");
    }
    let groups: Vec<&str> = tags["groups"].as_array().unwrap().iter().map(|g| g["name"].as_str().unwrap()).collect();
    assert_eq!(groups, ["Cuisine", "Diet"], "{tags}");
    assert_eq!(tags["groups"][1]["tags"], json!(["vegetarian", "vegan", "gluten-free"]));
    let cats = serde_json::to_value(f.svc.tag_listing("category").await.unwrap()).unwrap();
    let defined_cats = cats["items"].as_array().unwrap().iter().filter(|t| t["defined"] == json!(true)).count();
    assert_eq!(defined_cats, 6, "{cats}");
    // every tag the recipes use is defined: no ad-hoc label notes
    assert!(tags["diagnostics"].as_array().is_none_or(|d| d.is_empty()), "{}", tags["diagnostics"]);

    // a second import adds nothing and makes no commit
    let commits = f.commit_count();
    let again = f.svc.import_samples(ImportRights::all(), false).await.expect("second import");
    assert_eq!((again.summary.added, again.summary.failed), (0, 0), "{:?}", again.items);
    assert_eq!(again.summary.skipped + again.summary.kept, 12, "{:?}", again.items);
    assert!(!again.changed && again.commit.is_none(), "{again:?}");
    assert_eq!(f.commit_count(), commits);
    assert!(leftovers(data.path()).is_empty());
}

#[tokio::test]
async fn a_recipe_of_the_same_title_is_kept_and_not_doubled() {
    let data = tempfile::tempdir().unwrap();
    let mine = "---\ntitle: Apple Pie\n---\n\nBake @apples{6} in @pastry{1%batch}.\n";
    let (_g, f) = {
        let guard = DB_LOCK.lock().await;
        let d = data.path().to_path_buf();
        match Fx::with(&[("my-apple-pie.cook", mine)], move |c| c.data_dir = d).await {
            Some(f) => (guard, f),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    };
    let r = f.svc.import_samples(ImportRights::all(), false).await.expect("import");
    assert_eq!((r.summary.added, r.summary.kept), (11, 1), "{:?}", r.items);
    assert_eq!(f.remote_file("my-apple-pie.cook").as_deref(), Some(mine), "the collection's recipe is untouched");
    assert!(f.remote_file("apple-pie.cook").is_none());
}

#[tokio::test]
async fn without_the_modify_right_the_definitions_are_left_alone() {
    let data = tempfile::tempdir().unwrap();
    let (_g, f) = fixture_in!(data.path());
    let r = f.svc.import_samples(ImportRights { modify: false, accounts: false, admin: false }, false).await.expect("import");
    assert_eq!(r.summary.added, 12, "{:?}", r.items);
    assert!(!r.definitions.changed && r.definitions.skipped.is_some(), "{:?}", r.definitions);
    assert!(f.remote_file("recipe-taxonomy.json").is_none());
}
