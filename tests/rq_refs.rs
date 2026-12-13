//! Recipe references (`@./danish-dough{1%batch}`):
//! path resolution (pure), `reference` on the ingredients of the recipe detail and the preview,
//! the `reference_*` warnings, and what scaling and the ingredient index do with a reference.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset).

use std::path::Path;
use std::process::Command;

use simmer::config::Config;
use simmer::cooklang;
use simmer::models::*;
use simmer::service::ref_check::{reference_target, BadReference};
use simmer::service::AppService;
use serde_json::{json, Value};
use tempfile::TempDir;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

// ----- resolution of the path (no database) ---------------------------------------------------

#[test]
fn a_reference_is_relative_to_the_referring_recipes_folder() {
    // top level
    assert_eq!(reference_target("croissant.cook", "./danish-dough").unwrap(), "danish-dough.cook");
    assert_eq!(reference_target("croissant.cook", "./pastry/danish-dough").unwrap(), "pastry/danish-dough.cook");
    // the referring recipe in a subdirectory
    assert_eq!(reference_target("pastry/croissant.cook", "./danish-dough").unwrap(), "pastry/danish-dough.cook");
    assert_eq!(reference_target("a/b/c.cook", "./d/e").unwrap(), "a/b/d/e.cook");
    // ../
    assert_eq!(reference_target("pastry/croissant.cook", "../sauces/hollandaise").unwrap(), "sauces/hollandaise.cook");
    assert_eq!(reference_target("a/b/c.cook", "../../x").unwrap(), "x.cook");
    assert_eq!(reference_target("a/b/c.cook", "./../x").unwrap(), "a/x.cook");
    // with or without .cook
    assert_eq!(reference_target("pastry/croissant.cook", "./danish-dough.cook").unwrap(), "pastry/danish-dough.cook");
    assert_eq!(reference_target("croissant.cook", "../x.cook"), Err(BadReference::Outside));
    // multi-word file names are kept as written
    assert_eq!(reference_target("x.cook", "./Danish Dough").unwrap(), "Danish Dough.cook");
}

#[test]
fn a_reference_escaping_the_repository_is_refused() {
    assert_eq!(reference_target("croissant.cook", "../danish-dough"), Err(BadReference::Outside));
    assert_eq!(reference_target("pastry/croissant.cook", "../../etc/passwd"), Err(BadReference::Outside));
    assert_eq!(reference_target("a/b.cook", "./../../../x"), Err(BadReference::Outside));
    // climbing out and back in is still outside: the root is never left, even for a moment
    assert_eq!(reference_target("a/b.cook", "../../a/x"), Err(BadReference::Outside));
    // not a recipe path: hidden components, nothing named, not a reference at all
    assert_eq!(reference_target("a/b.cook", "./.git/config"), Err(BadReference::Invalid));
    assert_eq!(reference_target("a/b.cook", "./"), Err(BadReference::Invalid));
    assert_eq!(reference_target("a/b.cook", "./.."), Err(BadReference::Invalid));
    assert_eq!(reference_target("a/b.cook", "danish-dough"), Err(BadReference::Invalid));
    assert_eq!(reference_target("a/b.cook", "/etc/passwd"), Err(BadReference::Invalid));
}

// ----- fixture ----------------------------------------------------------------------------------

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false", "-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git must be installed");
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
}

struct Fx {
    _tmp: TempDir,
    svc: AppService,
}

async fn fixture(files: &[(&str, &str)]) -> Option<Fx> {
    let url = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty())?;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let bare = root.join("remote.git");
    let helper = root.join("helper");
    git(&root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
    git(&root, &["init", "-q", "-b", "main", helper.to_str().unwrap()]);
    std::fs::write(helper.join("README.md"), "test recipes\n").unwrap();
    for (p, c) in files {
        let f = helper.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, c).unwrap();
    }
    git(&helper, &["add", "-A"]);
    git(&helper, &["commit", "-q", "-m", "seed"]);
    git(&helper, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&helper, &["push", "-q", "origin", "main"]);
    let mut cfg = Config::for_tests(&url);
    cfg.repo_url = format!("file://{}", bare.display());
    cfg.repo_dir = root.join("app-clone");
    let svc = AppService::connect(cfg).await.expect("connect + migrate test database");
    simmer::db::testing::truncate(&svc.pool, &["recipes", "tags", "repo_state", "index_diagnostics", "operations"], "RESTART IDENTITY CASCADE").await;
    svc.init_repo().await.expect("initial clone + index");
    Some(Fx { _tmp: tmp, svc: svc.as_caller(Caller::bearer()) })
}

macro_rules! fixture {
    () => {{
        let g = DB_LOCK.lock().await;
        match fixture(FILES).await {
            Some(fx) => (fx, g),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

const DOUGH: &str = "---\ntitle: Danish Dough\n---\nMix @flour{500%g} and @butter{250%g}.\n";
const HOLLANDAISE: &str = "---\ntitle: Hollandaise\n---\nWhisk @egg yolks{3} with @butter{200%g}.\n";
const CROISSANT: &str = "---\ntitle: Croissants\n---\nRoll out @./danish-dough{1%batch} with @flour{50%g}.\n\n\
Serve with @../sauces/hollandaise.cook{150%g}, @./custard{1%cup} and @../../etc/passwd{}.\n";
const ROLLS: &str = "---\ntitle: Cinnamon Rolls\n---\nUse @./pastry/danish-dough{2%batches} and @cinnamon{1%tbsp}.\n";

const FILES: &[(&str, &str)] = &[
    ("pastry/danish-dough.cook", DOUGH),
    ("sauces/hollandaise.cook", HOLLANDAISE),
    ("pastry/croissant.cook", CROISSANT),
    ("cinnamon-rolls.cook", ROLLS),
];

fn ingredients_json(v: &[IngredientView]) -> Vec<Value> {
    v.iter().map(|i| serde_json::to_value(i).unwrap()).collect()
}

// ----- the recipe detail ------------------------------------------------------------------------

#[tokio::test]
async fn the_detail_carries_the_resolved_target_of_each_reference() {
    let (fx, _g) = fixture!();
    let dough = fx.svc.get_recipe("pastry/danish-dough.cook").await.unwrap();
    let sauce = fx.svc.get_recipe("sauces/hollandaise.cook").await.unwrap();
    let d = fx.svc.get_recipe("pastry/croissant.cook").await.unwrap();
    let ings = ingredients_json(&d.ingredients);
    assert_eq!(ings.len(), 5);

    // found, without .cook, relative to the recipe's own folder
    assert_eq!(ings[0]["name"], "./danish-dough", "name stays the text as written");
    assert_eq!(ings[0]["quantity"], "1");
    assert_eq!(ings[0]["unit"], "batch");
    assert_eq!(
        ings[0]["reference"],
        json!({"path": "pastry/danish-dough.cook", "id": dough.summary.id, "slug": "danish-dough", "title": "Danish Dough"})
    );
    // an ordinary ingredient has no `reference` field at all
    assert_eq!(ings[1]["name"], "flour");
    assert!(ings[1].get("reference").is_none(), "{}", ings[1]);
    // found through ../ and with .cook
    assert_eq!(ings[2]["reference"]["path"], "sauces/hollandaise.cook");
    assert_eq!(ings[2]["reference"]["id"], json!(sauce.summary.id));
    assert_eq!(ings[2]["reference"]["title"], "Hollandaise");
    // missing, and escaping the repository: null
    assert_eq!(ings[3]["name"], "./custard");
    assert_eq!(ings[3]["reference"], Value::Null);
    assert!(ings[3].as_object().unwrap().contains_key("reference"));
    assert_eq!(ings[4]["name"], "../../etc/passwd");
    assert_eq!(ings[4]["reference"], Value::Null);

    // the other fields are those of the parser, unchanged
    let parsed = cooklang::parse(CROISSANT).ingredients();
    for (view, raw) in d.ingredients.iter().zip(&parsed) {
        let mut v = serde_json::to_value(view).unwrap();
        v.as_object_mut().unwrap().remove("reference");
        assert_eq!(v, serde_json::to_value(raw).unwrap());
    }

    // a top-level recipe pointing into a subdirectory
    let r = fx.svc.get_recipe("cinnamon-rolls.cook").await.unwrap();
    assert_eq!(r.ingredients[0].reference.clone().flatten().unwrap().path, "pastry/danish-dough.cook");
    assert!(r.ingredients[1].reference.is_none());
}

#[tokio::test]
async fn the_preview_resolves_references_and_warns_about_the_missing_ones() {
    let (fx, _g) = fixture!();
    let text = "---\ntitle: Kringle\n---\nShape @./pastry/danish-dough{1%batch} into a ring.\n\nFill with @./almond-paste{200%g}, \
                @./almond-paste{} and @../outside{}.\n";
    let p = fx.svc.preview_recipe(PreviewRequest { id: None, recipe: RecipeInput { cook: Some(text.into()), ..Default::default() } }).await.unwrap();
    assert!(p.ok, "{:?}", p.errors);
    assert_eq!(p.path, "kringle.cook");
    let ings = ingredients_json(&p.ingredients);
    assert_eq!(ings[0]["reference"]["title"], "Danish Dough");
    assert_eq!(ings[1]["reference"], Value::Null);
    assert_eq!(ings[3]["reference"], Value::Null);

    let refs: Vec<&RecipeWarning> = p.warnings.iter().filter(|w| w.code.starts_with("reference_")).collect();
    let codes: Vec<&str> = refs.iter().map(|w| w.code.as_str()).collect();
    // one warning per distinct reference: almond-paste twice gives one
    assert_eq!(codes, ["reference_missing", "reference_outside"], "{refs:?}");
    assert!(refs[0].message.contains("\"./almond-paste\"") && refs[0].message.contains("almond-paste.cook"), "{}", refs[0].message);
    assert!(refs[1].message.contains("\"../outside\"") && refs[1].message.contains("outside the recipe collection"), "{}", refs[1].message);
}

// ----- the warning, with positions --------------------------------------------------------------

#[tokio::test]
async fn reference_missing_has_line_and_column_and_correct_recipes_stay_silent() {
    let (fx, _g) = fixture!();
    let warn = |src: &'static str, path: &'static str| {
        let svc = fx.svc.clone();
        async move {
            let recipe = cooklang::parse(src);
            svc.reference_warnings_in(Some(src), &recipe, path).await
        }
    };
    // positives, in a subdirectory recipe: a missing sibling, and a path out of the repository
    let src = "---\ntitle: Croissants\n---\nRoll out @./danish-dough{1%batch}.\n\nThen, über @./custard{1%cup} and @../../x{}.\n";
    let w = warn(src, "pastry/croissant.cook").await;
    let got: Vec<(&str, Option<usize>, Option<usize>)> = w.iter().map(|w| (w.code.as_str(), w.line, w.column)).collect();
    assert_eq!(got, [("reference_missing", Some(6), Some(12)), ("reference_outside", Some(6), Some(34))], "{w:?}");
    // the same text at the top level: ./danish-dough is missing there, ../../x still outside
    let w = warn(src, "croissant.cook").await;
    let codes: Vec<&str> = w.iter().map(|w| w.code.as_str()).collect();
    assert_eq!(codes, ["reference_missing", "reference_missing", "reference_outside"]);
    assert_eq!((w[0].line, w[0].column), (Some(4), Some(10)));

    // near misses: existing targets (with and without .cook, ../), a self-reference, plain
    // ingredients that contain a slash or a dot, an `&` re-use of an ingredient
    for (src, path) in [
        ("Roll @./danish-dough{1%batch} and @./danish-dough.cook{}.\n", "pastry/x.cook"),
        ("Serve with @../sauces/hollandaise{150%g}.\n", "pastry/x.cook"),
        ("Use @./pastry/danish-dough{2%batches}.\n", "rolls.cook"),
        ("Make @./x{1%batch} again.\n", "pastry/x.cook"),
        ("Add @1/2 cup sugar{} and @salt{1.5%g}; later @&salt{}. Mix ./danish-dough by hand.\n", "x.cook"),
        ("> Notes: @./nothing-here{} in a note is not an ingredient.\n", "x.cook"),
    ] {
        let w = warn(src, path).await;
        assert!(w.is_empty(), "{src:?} at {path}: {w:?}");
    }
}

// ----- scaling and the ingredient index ---------------------------------------------------------

#[tokio::test]
async fn scaling_scales_a_reference_like_any_ingredient_and_can_anchor_on_it() {
    let (fx, _g) = fixture!();
    // anchor on flour: the reference's "1 batch" doubles
    let req = ScaleRequest { mode: ScaleMode::Linear, ingredient: "flour".into(), quantity: "100 g".into(), unit: None, ..Default::default() };
    let s = fx.svc.scale_recipe("pastry/croissant.cook", req, false).await.unwrap();
    assert_eq!(s.ingredients[0].name, "./danish-dough");
    assert_eq!(s.ingredients[0].scaled_quantity.as_deref(), Some("2"));
    assert_eq!(s.ingredients[0].scaled_unit.as_deref(), Some("batch"));
    assert!(s.cook.contains("@./danish-dough{2%batch}"), "{}", s.cook);
    // anchor on the reference itself, by its name as written
    let req = ScaleRequest { mode: ScaleMode::Linear, ingredient: "./danish-dough".into(), quantity: "3".into(), unit: None, ..Default::default() };
    let s = fx.svc.scale_recipe("pastry/croissant.cook", req, false).await.unwrap();
    assert_eq!(s.factor, 3.0);
    assert_eq!(s.ingredients[1].scaled_quantity.as_deref(), Some("150"));
    // the plural of the reference's unit is the same unit
    let req = ScaleRequest { mode: ScaleMode::Linear, ingredient: "./danish-dough".into(), quantity: "3 batches".into(), unit: None, ..Default::default() };
    let s = fx.svc.scale_recipe("pastry/croissant.cook", req, false).await.unwrap();
    assert_eq!(s.factor, 3.0);
}

