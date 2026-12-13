//! The combined warning list (docs/RECIPE_WARNINGS.md, src/service/warnings.rs): the 50-warning
//! cap never pushes out database-backed findings, duplicates come first, and the preview (which
//! reuses its own parse and reference lookup) reports the same warnings as `recipe_warnings`.
//! Uses `TEST_DATABASE_URL` and skips when it is unset.

#[path = "review_correctness_support.rs"]
mod support;

use simmer::models::{PreviewRequest, RecipeWarning};
use simmer::service::AppService;
use support::*;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const DANISH: &str = "---\ntitle: Danish Dough\ntags: [Pantry]\n---\n\nFold @butter{250%g} into @flour{500%g}.\n";

async fn setup() -> Option<(Remote, AppService)> {
    let db = db_url()?;
    let remote = Remote::new(&[("danish-dough.cook", DANISH)]);
    let svc = fresh_service(remote.config(&db, "clone")).await;
    Some((remote, svc))
}

/// A copy of Danish Dough with 60 markup findings, a label spelled differently and a missing
/// reference on the last line.
fn noisy_copy() -> String {
    let mut text = String::from("---\ntitle: Danish Dough 2\ntags: [pantry]\n---\n\n");
    for _ in 0..60 {
        text.push_str("Add @bread flour{1 1/2%cups/6 3/4%ounces/192%grams}.\n\n");
    }
    text.push_str("Serve with @./custard{1%batch}.\n");
    text
}

fn codes(ws: &[RecipeWarning], code: &str) -> usize {
    ws.iter().filter(|w| w.code == code).count()
}

#[tokio::test]
async fn markup_advice_never_pushes_out_database_findings() {
    let _g = DB_LOCK.lock().await;
    let Some((_remote, svc)) = setup().await else { return };

    let text = noisy_copy();
    let ws = svc.recipe_warnings(&text, "danish-dough-2.cook", None).await;
    assert_eq!(ws.len(), 50, "{ws:?}");
    // duplicates first, then the rest by position
    assert_eq!(ws[0].code, "duplicate_title", "{ws:?}");
    assert_eq!(codes(&ws, "label_spelling"), 1, "{ws:?}");
    assert_eq!(codes(&ws, "reference_missing"), 1, "{ws:?}");
    assert_eq!(codes(&ws, "unit_has_amounts"), 47, "{ws:?}");
    let positioned: Vec<(usize, usize)> = ws[1..].iter().map(|w| (w.line.expect("position"), w.column.unwrap())).collect();
    assert!(positioned.windows(2).all(|p| p[0] <= p[1]), "{positioned:?}");
    // the markup that was kept is the earliest
    let first_markup = ws.iter().find(|w| w.code == "unit_has_amounts").unwrap();
    assert_eq!(first_markup.line, Some(6), "{first_markup:?}");

    // the preview gives the same list
    let req = PreviewRequest { id: None, recipe: cook(&text) };
    let p = svc.preview_recipe(req).await.expect("preview");
    assert_eq!(p.warnings, ws);
}


#[tokio::test]
async fn the_three_database_checks_run_together_and_each_failure_contributes_nothing() {
    let _g = DB_LOCK.lock().await;
    let Some((_remote, svc)) = setup().await else { return };
    let text = noisy_copy();
    // the same list on every run: the checks run concurrently, the order does not depend on
    // which one answers first
    let first = svc.recipe_warnings(&text, "danish-dough-2.cook", None).await;
    for _ in 0..5 {
        assert_eq!(svc.recipe_warnings(&text, "danish-dough-2.cook", None).await, first);
    }
    // the database cannot be asked: every database check is skipped, none becomes an error,
    // and the markup advice is what remains
    svc.pool.close().await;
    let ws = svc.recipe_warnings(&text, "danish-dough-2.cook", None).await;
    let mut advice = simmer::recipe_lint::advisories(&text);
    advice.sort_by_key(|w| (w.line.is_none(), w.line, w.column));
    advice.truncate(50);
    assert_eq!(ws, advice);
    assert_eq!(codes(&ws, "duplicate_title") + codes(&ws, "label_spelling") + codes(&ws, "reference_missing"), 0);
}
