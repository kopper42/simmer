//! Fixes on startup, the write path and Git handling: a push that loses a race on the remote,
//! and what a rollback to an older binary leaves behind. Needs TEST_DATABASE_URL and git; skips
//! (passes without doing anything) when the variable is unset. Every remote is a throwaway bare
//! repository in a temp dir.

mod baseline_support;

use baseline_support::{cook, rev, Fixture, DB_LOCK};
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

/// A push that loses the race for the branch ref on the remote (`cannot lock ref`, reported
/// as `[remote rejected] (failed to update ref)` or `(reference already exists)` depending on the
/// git version) is treated like a rejected push: fetched, re-checked and retried, and saved.
/// Here a pre-receive hook leaves the ref lock taken during the first push only.
#[tokio::test]
async fn a_push_that_loses_the_ref_lock_race_is_rechecked_and_retried() {
    let (fx, _g) = fixture!(&[("soup.cook", "---\ntitle: Soup\n---\n\nBoil.\n")]);
    let hook = fx.bare.join("hooks/pre-receive");
    std::fs::write(
        &hook,
        "#!/bin/sh\nif [ ! -e \"$GIT_DIR/raced-once\" ]; then\n  touch \"$GIT_DIR/raced-once\" \"$GIT_DIR/refs/heads/main.lock\"\nelse\n  rm -f \"$GIT_DIR/refs/heads/main.lock\"\nfi\nexit 0\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let r = fx.svc.update_recipe_opts("soup", cook("---\ntitle: Soup\n---\n\nBoil gently.\n"), rev(&fx.remote_blob("soup.cook"))).await;
    let r = r.expect("saved after a retry, not reported not_saved");
    assert!(r.changed && r.outcome == Outcome::SavedIndexed, "{r:?}");
    assert!(fx.bare.join("raced-once").exists(), "the first push did lose the race");
    assert!(fx.remote_file("soup.cook").unwrap().contains("Boil gently."));
    assert_eq!(fx.remote_messages().iter().filter(|m| m.starts_with("Update recipe: Soup")).count(), 1, "exactly one commit");
}

/// Rollback: the old binary's structured edit drops the `id` line. The new indexer reports
/// the file with an `id_lost` identity diagnostic carrying the old id and how to repair it, in an
/// incremental sync and in a rebuild from empty alike; repairing it removes the diagnostic.
#[tokio::test]
async fn a_file_that_lost_its_persistent_id_is_diagnosed_with_the_old_id() {
    // as after the id migration: each file carries its path-derived id
    let id_a = simmer::db::recipe_id("a.cook").to_string();
    let id_a = id_a.as_str();
    let a_text = format!("---\ntitle: A\nid: {id_a}\n---\n\nStep.\n");
    let b_text = format!("---\ntitle: B\nid: {}\n---\n\nStep.\n", simmer::db::recipe_id("b.cook"));
    let (fx, _g) = fixture!(&[("a.cook", a_text.as_str()), ("b.cook", b_text.as_str())]);
    // what the legacy binary's structured PUT writes: the whole file regenerated without `id`
    fx.external_commit(&[("a.cook", Some(b"---\ntitle: A edited by the old release\n---\n\nStep.\n"))], "Update recipe: A");
    let rep = fx.svc.sync(SyncRequest::default()).await.unwrap();
    assert!(rep.errors.iter().any(|e| e.starts_with("a.cook: warning:") && e.contains(id_a)), "{:?}", rep.errors);
    let check = |diags: &serde_json::Value| {
        let lost: Vec<&serde_json::Value> = diags.as_array().unwrap().iter().filter(|d| d["class"] == "id_lost").collect();
        assert_eq!(lost.len(), 1, "{diags}");
        assert_eq!(lost[0]["path"], "a.cook");
        assert_eq!(lost[0]["recipe_id"], id_a);
        let msg = lost[0]["message"].as_str().unwrap();
        assert!(msg.contains(id_a) && msg.contains("normalize-id"), "{msg}");
    };
    check(&fx.svc.sync_status().await.unwrap()["identity_diagnostics"]);
    // the same from a rebuild of the index
    fx.wipe_index().await;
    simmer::identity::clear_winner_cache();
    fx.svc.sync(SyncRequest { full: true }).await.unwrap();
    check(&fx.svc.sync_status().await.unwrap()["identity_diagnostics"]);
    // the file never moved, so its path-derived id is the old id: normalising writes it back
    let r = fx.svc.normalize_recipe_id("a.cook", IdWriteRequest::default(), WriteOptions::default()).await.unwrap();
    assert_eq!(r.files.first().and_then(|f| f.new_id).map(|u| u.to_string()).as_deref(), Some(id_a), "{r:?}");
    let st = fx.svc.sync_status().await.unwrap();
    assert!(!st["identity_diagnostics"].as_array().unwrap().iter().any(|d| d["class"] == "id_lost"), "{st}");
    assert_eq!(fx.svc.get_recipe(id_a).await.unwrap().summary.path, "a.cook");
}

