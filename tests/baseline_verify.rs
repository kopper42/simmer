//! Adversarial checks of the first fixes to the defects the baseline tests recorded, against a real
//! Postgres (TEST_DATABASE_URL) and throwaway git repositories. Each test is named `verify_*`
//! and asserts what the code does NOW. Where that is still a defect the test says so in a
//! `// DEFECT:` / `// STILL PRESENT:` comment; where it is new, `// NEW:`. Tests skip (pass
//! without doing anything) when TEST_DATABASE_URL is unset. A test whose defect was
//! fixed later is marked `// FIXED:` and asserts the corrected behaviour.

mod baseline_support;

use axum::http::StatusCode;
use baseline_support::{cook, git, rev, Fixture, DB_LOCK};
use simmer::models::*;

macro_rules! fixture {
    ($files:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fixture::new($files).await {
            Some(f) => (f, guard),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

// ----- index poisoning --------------------------------------------------------------------------

/// assign_tag used to write the stale indexed text back over a
/// newer file; a first fix wrote the lossy U+FFFD decoding instead.
#[tokio::test]
async fn verify_tagging_a_stale_recipe_writes_the_lossy_current_text() {
    let (fx, _g) = fixture!(&[("bad.cook", "---\ntitle: Good\n---\n\nStep one.\n")]);
    fx.external_commit(&[("bad.cook", Some(b"---\ntitle: Bad\n---\n\n\xff\xfe newer text\n"))], "newer, not UTF-8");
    fx.svc.sync(SyncRequest::default()).await.unwrap();
    let stale = fx.svc.get_recipe("bad").await.unwrap();
    assert!(stale.summary.stale);
    let head = fx.remote_head();
    let bytes_before = git(&fx.bare, &["cat-file", "blob", "main:bad.cook"]);
    // FIXED: the newer file is neither reverted nor rewritten with U+FFFD: tagging reads the
    // current Git content, which is not UTF-8, and refuses. Nothing is committed.
    let e = fx.svc.assign_tag("bad", "tag", "x", true).await.unwrap_err();
    assert!(e.to_string().contains("not UTF-8"), "{e}");
    assert_eq!(fx.remote_head(), head);
    assert_eq!(git(&fx.bare, &["cat-file", "blob", "main:bad.cook"]), bytes_before);
    // FIXED: the refusal is a content problem, not a remote failure: 422
    // `unprocessable` with reason `invalid_utf8` and the path (was 502 git_error).
    assert_eq!((e.status(), e.code()), (StatusCode::UNPROCESSABLE_ENTITY, "unprocessable"));
    assert_eq!(e.to_json()["error"]["reason"], serde_json::json!("invalid_utf8"));
    assert_eq!(e.to_json()["error"]["path"], serde_json::json!("bad.cook"));
    let blob = fx.remote_blob("bad.cook");
    // A structured update needs the old text: 422 as well, nothing committed.
    let e = fx.svc.update_recipe_opts("bad", RecipeInput { body: Some("Repaired.\n".into()), ..Default::default() }, rev(&blob)).await.unwrap_err();
    assert_eq!((e.status(), e.code()), (StatusCode::UNPROCESSABLE_ENTITY, "unprocessable"), "{e}");
    assert_eq!(fx.remote_head(), head);
    // FIXED: a whole-text update with the file's current revision REPAIRS it.
    let r = fx.svc.update_recipe_opts("bad", cook("---\ntitle: Fixed\n---\n\nRepaired text.\n"), rev(&blob)).await.unwrap();
    assert!(r.changed && r.indexable, "{r:?}");
    assert_eq!(fx.remote_file("bad.cook").unwrap(), "---\ntitle: Fixed\n---\n\nRepaired text.\n");
    let fixed = fx.svc.get_recipe("bad").await.unwrap();
    assert!(!fixed.summary.stale && fixed.summary.title == "Fixed");
    // Delete works (it does not need the text).
    let blob = fx.remote_blob("bad.cook");
    assert!(fx.svc.delete_recipe_opts("bad", rev(&blob)).await.unwrap().changed);
}
