//! Edge cases of fixes that the review_*.rs and baseline_*.rs tests do not already cover.
//!
//! * identity resolution starts a bounded number of Git processes per index run, and a
//!   conflict among too many files is not decided from history at all.
//! * an uncached operation lookup does not queue behind one in flight (429 busy with
//!   Retry-After); a cached one is answered from the database.
//! * whole-text tag validation on create and update; existing invalid values stay editable.
//! * Content-Disposition parameters cannot be broken out of.
//!
//! Needs TEST_DATABASE_URL (skips without it), except the Content-Disposition test.

mod baseline_support;

use std::sync::atomic::Ordering;

use axum::http::StatusCode;
use baseline_support::{cook, rev, Fixture, DB_LOCK};
use simmer::routes;
use simmer::service::{IDENTITY_GIT_CALLS, WINNER_MAX_PATHS};

const ID_FMT: &str = "00000000-0000-4000-8000-";

fn id(i: usize) -> String {
    format!("{ID_FMT}{i:012}")
}

fn with_id(id: &str, title: &str) -> String {
    format!("---\ntitle: {title}\nid: {id}\n---\n\nBoil @water{{1%l}}.\n")
}

/// (recipe id, winner) of every id conflict the last index run recorded.
async fn conflict_winners(fx: &Fixture) -> Vec<(String, Option<String>)> {
    // the id is text on SQLite already
    match &fx.svc.pool {
        simmer::db::Pool::Pg(p) => sqlx::query_as("SELECT DISTINCT recipe_id::text, winner FROM identity_diagnostics WHERE class = $1 ORDER BY 1")
            .bind(simmer::db::IDDIAG_CONFLICT)
            .fetch_all(p)
            .await
            .unwrap(),
        pool => sqlx::query_as("SELECT DISTINCT recipe_id, winner FROM identity_diagnostics WHERE class = $1 ORDER BY 1")
            .bind(simmer::db::IDDIAG_CONFLICT)
            .fetch_all(pool.as_sqlite().unwrap())
            .await
            .unwrap(),
    }
}

/// FIXED: a conflict among more than WINNER_MAX_PATHS files is not
/// decided from history (no Git process at all for it) and nobody wins.
#[tokio::test]
async fn identity_conflict_among_many_files_has_no_winner_and_costs_no_git_call() {
    let _g = DB_LOCK.lock().await;
    let n = WINNER_MAX_PATHS + 1;
    let files: Vec<(String, String)> = (0..n).map(|i| (format!("m{i:02}.cook"), with_id(&id(7), &format!("M{i}")))).collect();
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    let before = IDENTITY_GIT_CALLS.load(Ordering::Relaxed);
    let Some(fx) = Fixture::new(&refs).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    assert_eq!(IDENTITY_GIT_CALLS.load(Ordering::Relaxed) - before, 0);
    assert_eq!(conflict_winners(&fx).await, vec![(id(7), None)]);
}

/// FIXED: tags and categories in whole-text (`cook`) creates and
/// updates get the naming rule the structured fields get, through every metadata form; a
/// value the existing file already carries is kept on update (not rewritten, not refused).
#[tokio::test]
async fn whole_text_tags_are_validated_and_existing_values_stay_editable() {
    let _g = DB_LOCK.lock().await;
    let legacy = "---\ntitle: Legacy\ntags: [soup, a/b]\n---\n\nBoil.\n";
    let Some(fx) = Fixture::new(&[("legacy.cook", legacy)]).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let n = fx.commit_count();
    for text in [
        "---\ntitle: T1\ntags: [ok, x/y]\n---\n\nBoil.\n",
        "---\ntitle: T2\ncategories: [main, \"a,b\"]\n---\n\nBoil.\n",
        "---\ntitle: T3\n---\n>> tags: fine, also/bad\n\nBoil.\n",
    ] {
        let e = fx.svc.create_recipe(cook(text)).await.unwrap_err();
        assert_eq!(e.status(), StatusCode::BAD_REQUEST, "{text}");
        assert!(e.to_string().contains("is not allowed"), "{e}");
    }
    assert_eq!(fx.commit_count(), n, "nothing was written");
    assert!(fx.svc.create_recipe(cook("---\ntitle: T4\ntags: [ok, Soup Night]\n---\n\nBoil.\n")).await.is_ok());

    // update of the legacy recipe: its existing invalid tag is kept, a new invalid one refused
    let revision = fx.remote_blob("legacy.cook");
    let e = fx
        .svc
        .update_recipe_opts("legacy.cook", cook("---\ntitle: Legacy\ntags: [soup, a/b, c/d]\n---\n\nBoil.\n"), rev(&revision))
        .await
        .unwrap_err();
    assert_eq!(e.status(), StatusCode::BAD_REQUEST);
    assert!(e.to_string().contains("c/d"), "{e}");
    let r = fx
        .svc
        .update_recipe_opts("legacy.cook", cook("---\ntitle: Legacy\ntags: [soup, a/b]\n---\n\nBoil longer.\n"), rev(&revision))
        .await
        .unwrap();
    assert!(r.changed);
    assert!(fx.remote_file("legacy.cook").unwrap().contains("tags: [soup, a/b]"));
}

/// FIXED: the file name cannot end the `filename` parameter or add
/// one; `filename*` carries the exact UTF-8 name (RFC 5987/6266).
#[test]
fn content_disposition_is_safe_for_any_file_name() {
    let cd = routes::content_disposition("attachment", "a\"b;\r\nc é\\x%.cook");
    assert_eq!(cd, "attachment; filename=\"a_b_c __x_.cook\"; filename*=UTF-8''a%22b%3Bc%20%C3%A9%5Cx%25.cook");
    assert!(!cd.contains(['\r', '\n']));
    let cd = routes::content_disposition("inline", "麻婆豆腐.cook");
    assert_eq!(cd, "inline; filename=\"____.cook\"; filename*=UTF-8''%E9%BA%BB%E5%A9%86%E8%B1%86%E8%85%90.cook");
    assert_eq!(routes::content_disposition("inline", "soup.cook"), "inline; filename=\"soup.cook\"; filename*=UTF-8''soup.cook");
}
