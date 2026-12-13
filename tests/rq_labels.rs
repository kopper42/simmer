//! Labels: the display name of a tag or category
//! follows the recipes (docs/TAXONOMY.md, "Display names"), and `label_spelling` warnings
//! (docs/RECIPE_WARNINGS.md) for a label spelled differently from an existing one.

mod common;

use common::*;
use simmer::models::*;
use simmer::taxonomy::DEFINITIONS_PATH;

fn cook(title: &str, meta: &str) -> String {
    format!("---\ntitle: {title}\n{meta}\n---\n\nStir @water{{1%cup}}.\n")
}

async fn label_names(fx: &Fx, kind: &str) -> Vec<(String, i64, bool)> {
    fx.svc.tag_listing(kind).await.unwrap().items.iter().map(|t| (t.name.clone(), t.recipes, t.defined)).collect()
}

fn one(name: &str, n: i64, defined: bool) -> Vec<(String, i64, bool)> {
    vec![(name.to_string(), n, defined)]
}

async fn sync(fx: &Fx) {
    fx.svc.sync(SyncRequest { full: false }).await.unwrap();
}

async fn rebuild(fx: &Fx) {
    Fx::wipe(&fx.svc).await;
    fx.svc.sync(SyncRequest { full: true }).await.unwrap();
}

async fn in_category(fx: &Fx, c: &str) -> Vec<String> {
    let q = ListQuery { category: Some(c.into()), ..Default::default() };
    let mut v: Vec<String> = fx.svc.list_recipes(q).await.unwrap().recipes.into_iter().map(|r| r.path).collect();
    v.sort();
    v
}

fn update(src: &str) -> RecipeInput {
    RecipeInput { cook: Some(src.to_string()), ..Default::default() }
}

/// Update `<slug>.cook` with the whole text, at its current revision.
async fn upd(fx: &Fx, slug: &str, src: &str) -> MutationResult {
    let opts = WriteOptions { expected_revision: Some(fx.remote_blob(&format!("{slug}.cook"))), ..Default::default() };
    fx.svc.update_recipe_opts(slug, update(src), opts).await.unwrap()
}

// ----- display names ------------------------------------------------------------------

/// The live symptom: every file says "Main Course" but the list kept "main course".
#[tokio::test]
async fn display_name_follows_the_recipes_without_a_rename() {
    let (_g, fx) = fixture!(&[
        ("a.cook", &cook("A", "category: main course")),
        ("b.cook", &cook("B", "category: main course")),
        ("c.cook", &cook("C", "category: main course")),
    ]);
    assert_eq!(label_names(&fx, "category").await, one("main course", 3, false));

    // one of three changes: the majority still says "main course"
    upd(&fx, "a", &cook("A", "category: Main Course")).await;
    assert_eq!(label_names(&fx, "category").await, one("main course", 3, false));
    // two of three (the second through an external commit and a sync)
    fx.external_commit(&[("b.cook", Some(&cook("B", "category: Main Course")))], "spell it like a heading");
    sync(&fx).await;
    assert_eq!(label_names(&fx, "category").await, one("Main Course", 3, false));
    // all three
    upd(&fx, "c", &cook("C", "category: [Main Course]")).await;
    assert_eq!(label_names(&fx, "category").await, one("Main Course", 3, false));

    // the links never broke: every recipe is still found, by either spelling
    let all = vec!["a.cook".to_string(), "b.cook".into(), "c.cook".into()];
    assert_eq!(in_category(&fx, "Main Course").await, all);
    assert_eq!(in_category(&fx, "main course").await, all);
    let list = fx.svc.list_recipes(ListQuery::default()).await.unwrap();
    assert!(list.recipes.iter().all(|r| r.categories == ["Main Course"]), "{:?}", list.recipes);

    // a rebuild from an empty database gives the same name
    rebuild(&fx).await;
    assert_eq!(label_names(&fx, "category").await, one("Main Course", 3, false));
}

/// A defined label shows the definitions file's spelling, whatever the recipes say; once the
/// definition is removed, the recipes' spelling takes over.
#[tokio::test]
async fn a_defined_label_shows_the_file_spelling() {
    let defs = "{\"version\": 1, \"categories\": [\"Main Course\"], \"tags\": [\"quick\"]}\n";
    let (_g, fx) = fixture!(&[
        (DEFINITIONS_PATH, defs),
        ("a.cook", &cook("A", "category: main course\ntags: [Quick]")),
        ("b.cook", &cook("B", "category: main course\ntags: [Quick]")),
    ]);
    assert_eq!(label_names(&fx, "category").await, one("Main Course", 2, true));
    assert_eq!(label_names(&fx, "tag").await, one("quick", 2, true));
    upd(&fx, "a", &cook("A", "category: MAIN COURSE\ntags: [QUICK]")).await;
    assert_eq!(label_names(&fx, "category").await, one("Main Course", 2, true));
    assert_eq!(label_names(&fx, "tag").await, one("quick", 2, true));

    // the definitions go away: ad-hoc labels, named by the recipes (tie: capitals first)
    fx.external_commit(&[(DEFINITIONS_PATH, Some("{\"version\": 1}\n"))], "drop definitions");
    sync(&fx).await;
    assert_eq!(label_names(&fx, "category").await, one("MAIN COURSE", 2, false));
    assert_eq!(label_names(&fx, "tag").await, one("QUICK", 2, false));
    // defined again in another spelling
    fx.external_commit(&[(DEFINITIONS_PATH, Some("{\"version\": 1, \"tags\": [\"Quick\"]}\n"))], "define again");
    sync(&fx).await;
    assert_eq!(label_names(&fx, "tag").await, one("Quick", 2, true));
    // an invalid file keeps the last valid definitions, and their spelling
    fx.external_commit(&[(DEFINITIONS_PATH, Some("{\"version\": 1,"))], "break it");
    upd(&fx, "b", &cook("B", "category: main course\ntags: [QUICK]")).await;
    assert_eq!(label_names(&fx, "tag").await, one("Quick", 2, true));
    assert_eq!(fx.svc.list_recipes(ListQuery { tag: Some("quick".into()), ..Default::default() }).await.unwrap().total, 2);
}

/// Renaming a label (the old workaround) still works and still names it as asked.
#[tokio::test]
async fn rename_and_merge_name_the_label_as_asked() {
    let (_g, fx) = fixture!(&[
        ("a.cook", &cook("A", "category: main course")),
        ("b.cook", &cook("B", "category: Mains")),
    ]);
    fx.svc.rename_tag("category", "main course", TagRename { new_name: "Main Course".into() }).await.unwrap();
    assert_eq!(label_names(&fx, "category").await, vec![("Main Course".into(), 1, false), ("Mains".into(), 1, false)]);
    fx.svc.merge_tags("category", TagMerge { sources: vec!["Mains".into()], target: "main course".into() }).await.unwrap();
    // a.cook says "Main Course", b.cook now "main course": one label, tie rule
    assert_eq!(label_names(&fx, "category").await, one("Main Course", 2, false));
    assert_eq!(in_category(&fx, "main course").await, ["a.cook", "b.cook"]);
}

// ----- label_spelling warnings ----------------------------------------------------------

async fn warnings_for(fx: &Fx, id: Option<&str>, src: &str) -> Vec<RecipeWarning> {
    let p = fx.svc.preview_recipe(PreviewRequest { id: id.map(str::to_string), recipe: update(src) }).await.unwrap();
    p.warnings.into_iter().filter(|w| w.code == "label_spelling").collect()
}

fn messages(w: &[RecipeWarning]) -> Vec<String> {
    w.iter().map(|w| w.message.clone()).collect()
}

#[tokio::test]
async fn label_spelling_warns_about_case_spacing_and_dashes() {
    let (_g, fx) = fixture!(&[
        ("a.cook", &cook("A", "tags: [Pantry, make-ahead, pasta]\ncategory: Drinks")),
        ("b.cook", &cook("B", "tags: [Pantry, make-ahead]")),
    ]);
    let w = warnings_for(&fx, None, &cook("New", "tags: [pantry, make ahead, Make_Ahead]\ncategory: [drinks]")).await;
    assert_eq!(
        messages(&w),
        [
            "The tag \"pantry\" is already used as \"Pantry\"; write \"Pantry\" so there is one spelling.",
            "The tag \"make ahead\" is already used as \"make-ahead\"; write \"make-ahead\" so there is one spelling.",
            "The tag \"Make_Ahead\" is already used as \"make-ahead\"; write \"make-ahead\" so there is one spelling.",
            "The category \"drinks\" is already used as \"Drinks\"; write \"Drinks\" so there is one spelling.",
        ],
        "{w:?}"
    );
    // the wired check gets the text: tags on line 3, the category on line 4
    let lines: Vec<Option<usize>> = w.iter().map(|w| w.line).collect();
    assert_eq!(lines, [Some(3), Some(3), Some(3), Some(4)], "{w:?}");
    assert!(w.iter().all(|w| w.column.is_some()), "{w:?}");

    // create reports them too (computed from the saved text)
    let r = fx.svc.create_recipe(update(&cook("New", "tags: [pantry]"))).await.unwrap();
    assert_eq!(messages(&r.warnings), ["The tag \"pantry\" is already used as \"Pantry\"; write \"Pantry\" so there is one spelling."]);
}

#[tokio::test]
async fn label_spelling_stays_silent_on_near_misses() {
    let (_g, fx) = fixture!(&[
        ("a.cook", &cook("A", "tags: [Pantry, pasta, make-ahead]\ncategory: Dinner")),
        ("b.cook", &cook("B", "tags: [pasta maker]")),
    ]);
    // exact spellings, genuinely different labels, and the other kind
    let src = cook("New", "tags: [Pantry, pasta, pasta maker, pastas, make-ahead, dinner, ahead]\ncategory: [Pasta]");
    assert_eq!(warnings_for(&fx, None, &src).await, vec![]);
    // a label nobody else uses
    assert_eq!(warnings_for(&fx, None, &cook("New", "tags: [brand new]")).await, vec![]);
    // no labels at all
    assert_eq!(warnings_for(&fx, None, &cook("New", "servings: 2")).await, vec![]);
    let r = fx.svc.create_recipe(update(&src)).await.unwrap();
    assert!(r.warnings.iter().all(|w| w.code != "label_spelling"), "{:?}", r.warnings);
}

const C_ID: &str = "0b7c2f9e-3a51-4d8c-9e2f-6a1b2c3d4e5f";

/// The recipe being edited is not compared with itself: neither with its previous spelling
/// (still in the index during the edit) nor with its new one (in the index after the save).
#[tokio::test]
async fn label_spelling_ignores_the_recipe_being_edited() {
    let (_g, fx) = fixture!(&[
        ("a.cook", &cook("A", "tags: [pantry]\ncategory: main course")),
        ("b.cook", &cook("B", "tags: [Drinks]")),
        ("c.cook", &format!("---\nid: {C_ID}\ntitle: C\ntags: [solo]\n---\n\nStep.\n")),
    ]);
    // a.cook is the only user of "pantry" / "main course": fixing the case is silent
    let fixed = cook("A", "tags: [Pantry, Drinks]\ncategory: Main Course");
    assert_eq!(warnings_for(&fx, Some("a"), &fixed).await, vec![]);
    let r = upd(&fx, "a", &fixed).await;
    assert!(r.warnings.iter().all(|w| w.code != "label_spelling"), "{:?}", r.warnings);
    // now unchanged text, and the index holds exactly this recipe's spelling: still silent
    assert_eq!(warnings_for(&fx, Some("a"), &fixed).await, vec![]);
    // b.cook in a different spelling from a.cook: warned, both in the preview and on save
    let b = cook("B", "tags: [drinks, pantry]");
    let w = warnings_for(&fx, Some("b"), &b).await;
    assert_eq!(w.len(), 2, "{w:?}");
    let r = upd(&fx, "b", &b).await;
    assert_eq!(r.warnings.iter().filter(|w| w.code == "label_spelling").count(), 2, "{:?}", r.warnings);

    // a recipe with a persistent id is recognised by it even if the preview plans another path
    let renamed = format!("---\nid: {C_ID}\ntitle: C renamed\ntags: [Solo]\n---\n\nStep.\n");
    assert_eq!(warnings_for(&fx, None, &renamed).await, vec![]);
}

#[tokio::test]
async fn label_spelling_suggests_the_defined_spelling() {
    let defs = "{\"version\": 1, \"categories\": [\"Main Course\"], \"tags\": [\"make-ahead\"]}\n";
    let (_g, fx) = fixture!(&[(DEFINITIONS_PATH, defs), ("a.cook", &cook("A", "category: main course"))]);
    // defined, used by no other recipe: still an existing label
    let w = warnings_for(&fx, None, &cook("New", "category: main course\ntags: [Make Ahead]")).await;
    assert_eq!(
        messages(&w),
        [
            "The category \"main course\" is defined as \"Main Course\"; write \"Main Course\" so there is one spelling.",
            "The tag \"Make Ahead\" is defined as \"make-ahead\"; write \"make-ahead\" so there is one spelling.",
        ]
    );
    // the defined spelling is silent even though another recipe spells it differently
    assert_eq!(warnings_for(&fx, None, &cook("New", "category: Main Course\ntags: [make-ahead]")).await, vec![]);
    // editing a.cook itself: its own label is defined, so the file's spelling is still suggested
    assert_eq!(warnings_for(&fx, Some("a"), &cook("A", "category: main course")).await.len(), 1);
}

/// A tie between this recipe and the others is decided like the display name (capitals
/// first), so only the recipe whose spelling loses is warned: no ping-pong.
#[tokio::test]
async fn label_spelling_warns_only_the_losing_side_of_a_tie() {
    let (_g, fx) = fixture!(&[
        ("a.cook", &cook("A", "tags: [pantry]")),
        ("b.cook", &cook("B", "tags: [Pantry]")),
        ("c.cook", &cook("C", "tags: [solo]")),
    ]);
    let a = warnings_for(&fx, Some("a"), &cook("A", "tags: [pantry]")).await;
    assert_eq!(messages(&a), ["The tag \"pantry\" is already used as \"Pantry\"; write \"Pantry\" so there is one spelling."]);
    assert_eq!(warnings_for(&fx, Some("b"), &cook("B", "tags: [Pantry]")).await, vec![]);
    // the sole user of a label is silent, whatever it does with the spelling
    assert_eq!(warnings_for(&fx, Some("c"), &cook("C", "tags: [solo]")).await, vec![]);
    assert_eq!(warnings_for(&fx, Some("c"), &cook("C", "tags: [SOLO]")).await, vec![]);
}

/// Upgrade: a database at schema 0009 (no per-link spelling) whose display name is the first
/// spelling seen, "main course", while every file says "Main Course". Migration 0010 and the
/// first start (a full reindex) give "Main Course". The 0009 state is made by reverting 0010
/// on a migrated database (0010 only adds the column and clears the marker).
#[tokio::test]
async fn upgrade_from_0009_fixes_a_stale_display_name() {
    let (_g, fx) = fixture!(&[
        ("a.cook", &cook("A", "category: Main Course")),
        ("b.cook", &cook("B", "category: Main Course")),
    ]);
    if simmer::db::testing::skip_on_sqlite("an upgrade from the Postgres schema 0009 to 0010; SQLite starts from one schema that has the column") {
        return;
    }
    let pool = fx.svc.pool.as_pg().expect("a Postgres run");
    for q in [
        "ALTER TABLE recipe_tags DROP COLUMN name",
        "UPDATE tags SET name = 'main course' WHERE kind = 'category'",
        "DELETE FROM _sqlx_migrations WHERE version = 10",
        "UPDATE repo_state SET value = '7' WHERE key = 'index_format_version'",
    ] {
        sqlx::query(q).execute(pool).await.unwrap();
    }
    assert_eq!(label_names(&fx, "category").await, one("main course", 2, false));

    let svc = simmer::service::AppService::connect(fx.cfg.clone()).await.expect("0010 applies on top of 0009");
    let spellings: Vec<String> = sqlx::query_scalar("SELECT DISTINCT name FROM recipe_tags").fetch_all(pool).await.unwrap();
    assert_eq!(spellings, ["main course"], "existing links are backfilled with the display name");
    let marker: Option<String> = sqlx::query_scalar("SELECT value FROM repo_state WHERE key = 'index_format_version'").fetch_optional(pool).await.unwrap();
    assert_eq!(marker, None);

    let rep = svc.init_repo().await.expect("first start indexes");
    assert!(rep.full, "0010 cleared the marker, so the first start is a full reindex: {rep:?}");
    assert_eq!(label_names(&fx, "category").await, one("Main Course", 2, false));
    assert_eq!(in_category(&fx, "main course").await, ["a.cook", "b.cook"]);
}
