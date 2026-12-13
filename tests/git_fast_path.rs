//! The clean-clone fast path and the other git-process savings of the write and sync paths
//! (performance plan 1.4), and how many git processes the hot paths start. Counted by the
//! test-only `simmer::git::spawn_counter`, keyed by the clone directory, so other tests
//! running at the same time do not disturb the numbers.
//!
//! The counts below are upper bounds: a change that makes a no-op poll or a single save
//! start more git processes fails here and has to raise them on purpose.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::*;
use simmer::git::spawn_counter;

const RECIPE: &str = "---\ntitle: Soup\n---\n\nBoil @water{1%l} with @salt{1%tsp}.\n";

/// A no-op poll: fetch (with the ownership check), one rev-parse of HEAD, the remote and the
/// branch, and one status. Nothing else.
const POLL_SPAWNS: &[&str] = &["config", "fetch", "rev-parse", "status"];
/// A single-recipe update (by slug or path) or create on a clean clone, indexing included.
/// (24 since plan 2.1: the indexer lists the recipes and the pictures with one `ls-tree`
/// instead of two.)
const SAVE_MAX_SPAWNS: usize = 24;
/// A single-recipe update addressed by recipe id (adds `git grep` and one blob batch).
const SAVE_BY_ID_MAX_SPAWNS: usize = 26;

/// Run `f` and return its result with the git processes it started and how long it took.
async fn counted<T>(fx: &Fx, f: impl std::future::Future<Output = T>) -> (T, Vec<String>, Duration) {
    let before = spawn_counter::count(&fx.clone);
    let t = Instant::now();
    let r = f.await;
    let took = t.elapsed();
    let log = spawn_counter::log(&fx.clone)[before..].to_vec();
    (r, log, took)
}

fn update_text(n: usize) -> String {
    format!("---\ntitle: Soup\n---\n\nBoil @water{{{n}%l}} with @salt{{1%tsp}}.\n")
}

// ----- counts and timings ----------------------------------------------------------------

#[tokio::test]
async fn no_op_poll_takes_the_fast_path() {
    let (_g, fx) = fixture!(&[("soup.cook", RECIPE)]);
    fx.svc.sync_inner(false, "poll").await.unwrap();
    let mut best = Duration::MAX;
    for _ in 0..5 {
        let (r, log, took) = counted(&fx, fx.svc.sync_inner(false, "poll")).await;
        let r = r.unwrap();
        assert_eq!(r.old_head.as_deref(), Some(r.new_head.as_str()), "nothing to do");
        assert_eq!(r.new_head, fx.remote_head());
        assert_eq!(log, POLL_SPAWNS, "a no-op poll on a clean clone takes the fast path");
        best = best.min(took);
    }
    eprintln!("no-op poll: {} git processes, best of 5 {best:?}", POLL_SPAWNS.len());
    assert_eq!(fx.dirty(), "");
}

#[tokio::test]
async fn single_recipe_update_git_spawns() {
    let (_g, fx) = fixture!(&[("soup.cook", RECIPE)]);
    let mut best = Duration::MAX;
    let mut spawns = vec![];
    for i in 0..5 {
        let rev = fx.remote_blob("soup.cook");
        let (r, log, took) = counted(&fx, fx.svc.update_recipe_opts("soup", cook(&update_text(i + 2)), common::rev(&rev))).await;
        let r = r.unwrap();
        assert!(r.changed && r.indexed, "{r:?}");
        assert!(log.len() <= SAVE_MAX_SPAWNS, "{} git processes for one update: {log:?}", log.len());
        // the server-made operation id is not looked up in Git history on the first attempt
        // (the one `git log` left reads the commit time after the push)
        assert_eq!(log.iter().filter(|c| *c == "log").count(), 1, "{log:?}");
        best = best.min(took);
        spawns = log;
    }
    eprintln!("single-recipe update: {} git processes, best of 5 {best:?}: {spawns:?}", spawns.len());
    assert_eq!(fx.dirty(), "");
}

#[tokio::test]
async fn single_recipe_create_git_spawns() {
    let (_g, fx) = fixture!(&[("soup.cook", RECIPE)]);
    let mut best = Duration::MAX;
    let mut spawns = vec![];
    for i in 0..5 {
        let text = format!("---\ntitle: Stew {i}\n---\n\nBoil @water{{1%l}}.\n");
        let (r, log, took) = counted(&fx, fx.svc.create_recipe(cook(&text))).await;
        let r = r.unwrap();
        assert!(r.changed && r.indexed, "{r:?}");
        // indexing may add one identity history lookup for the seed file, which has no
        // persistent id (`git log -G id:`), depending on what the winner cache holds
        assert!(log.len() <= SAVE_MAX_SPAWNS + 1, "{} git processes for one create: {log:?}", log.len());
        best = best.min(took);
        spawns = log;
    }
    eprintln!("single-recipe create: {} git processes, best of 5 {best:?}: {spawns:?}", spawns.len());
    assert_eq!(fx.dirty(), "");
}

#[tokio::test]
async fn single_recipe_update_by_id_git_spawns() {
    let (_g, fx) = fixture!(&[("soup.cook", RECIPE)]);
    let created = fx.svc.create_recipe(cook("---\ntitle: Stew\n---\n\nBoil @water{1%l}.\n")).await.unwrap();
    let id = created.id.unwrap().to_string();
    let path = created.path.unwrap();
    let mut best = Duration::MAX;
    let mut spawns = vec![];
    for i in 0..5 {
        let rev = fx.remote_blob(&path);
        let text = format!("---\ntitle: Stew\n---\n\nBoil @water{{{}%l}}.\n", i + 2);
        let (r, log, took) = counted(&fx, fx.svc.update_recipe_opts(&id, cook(&text), common::rev(&rev))).await;
        let r = r.unwrap();
        assert!(r.changed && r.indexed, "{r:?}");
        assert_eq!(r.path.as_deref(), Some(path.as_str()));
        // the candidates' blobs are read once (one batch), not once per lookup
        assert_eq!(log[..log.iter().position(|c| c == "add").unwrap()].iter().filter(|c| *c == "cat-file --batch").count(), 1, "{log:?}");
        assert!(log.len() <= SAVE_BY_ID_MAX_SPAWNS, "{} git processes for one update by id: {log:?}", log.len());
        best = best.min(took);
        spawns = log;
    }
    eprintln!("single-recipe update by id: {} git processes, best of 5 {best:?}: {spawns:?}", spawns.len());
    assert_eq!(fx.dirty(), "");
}

// ----- everything outside the fast path is repaired as before -----------------------------

/// The clone is what the full recovery makes of it: `HEAD` attached to `main` at the remote
/// head, the branch there too, nothing in the work tree, no operation state left.
fn assert_repaired(fx: &Fx) {
    let c = &fx.clone;
    assert_eq!(git(c, &["symbolic-ref", "HEAD"]).trim(), "refs/heads/main", "HEAD is attached to the configured branch again");
    let remote = fx.remote_head();
    assert_eq!(git(c, &["rev-parse", "HEAD"]).trim(), remote);
    assert_eq!(git(c, &["rev-parse", "refs/heads/main"]).trim(), remote);
    assert_eq!(git(c, &["rev-parse", "origin/main"]).trim(), remote);
    assert_eq!(fx.dirty(), "", "the work tree is clean");
    for m in ["rebase-merge", "rebase-apply", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"] {
        assert!(!c.join(".git").join(m).exists(), ".git/{m} is gone");
    }
}

/// The ways a clone can be off while all three refs still name the same commit.
#[derive(Clone, Copy, Debug)]
enum Damage {
    DetachedHead,
    OtherBranch,
    ChangedFile,
    UntrackedFile,
    MergeHead,
    CherryPickHead,
    RevertHead,
    RebaseMerge,
}

const ALL_DAMAGE: &[Damage] = &[
    Damage::DetachedHead,
    Damage::OtherBranch,
    Damage::ChangedFile,
    Damage::UntrackedFile,
    Damage::MergeHead,
    Damage::CherryPickHead,
    Damage::RevertHead,
    Damage::RebaseMerge,
];

fn damage(c: &Path, d: Damage) {
    let head = git(c, &["rev-parse", "HEAD"]).trim().to_string();
    match d {
        Damage::DetachedHead => {
            git(c, &["checkout", "-q", "--detach", "HEAD"]);
        }
        Damage::OtherBranch => {
            git(c, &["checkout", "-q", "-B", "other"]);
        }
        Damage::ChangedFile => std::fs::write(c.join("soup.cook"), "half written\n").unwrap(),
        Damage::UntrackedFile => std::fs::write(c.join("stray.cook"), "stray\n").unwrap(),
        Damage::MergeHead => std::fs::write(c.join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap(),
        Damage::CherryPickHead => std::fs::write(c.join(".git/CHERRY_PICK_HEAD"), format!("{head}\n")).unwrap(),
        Damage::RevertHead => std::fs::write(c.join(".git/REVERT_HEAD"), format!("{head}\n")).unwrap(),
        Damage::RebaseMerge => std::fs::create_dir_all(c.join(".git/rebase-merge")).unwrap(),
    }
    // the three refs still agree, so equal shas alone would have taken the fast path
    let remote = git(c, &["rev-parse", "origin/main"]).trim().to_string();
    assert_eq!(git(c, &["rev-parse", "HEAD"]).trim(), remote, "{d:?}");
    assert_eq!(git(c, &["rev-parse", "refs/heads/main"]).trim(), remote, "{d:?}");
}

#[tokio::test]
async fn a_poll_repairs_every_clone_state_outside_the_fast_path() {
    let (_g, fx) = fixture!(&[("soup.cook", RECIPE)]);
    fx.svc.sync_inner(false, "poll").await.unwrap();
    for &d in ALL_DAMAGE {
        damage(&fx.clone, d);
        let (r, log, _) = counted(&fx, fx.svc.sync_inner(false, "poll")).await;
        let r = r.unwrap_or_else(|e| panic!("{d:?}: {e}"));
        assert_eq!(r.new_head, fx.remote_head(), "{d:?}");
        assert!(log.contains(&"checkout".to_string()) && log.contains(&"reset".to_string()), "{d:?} takes the full recovery: {log:?}");
        assert_repaired(&fx);
        // and the next poll is back on the fast path
        let (_, log, _) = counted(&fx, fx.svc.sync_inner(false, "poll")).await;
        assert_eq!(log, POLL_SPAWNS, "after repairing {d:?}");
    }
}

#[tokio::test]
async fn a_save_repairs_every_clone_state_outside_the_fast_path() {
    let (_g, fx) = fixture!(&[("soup.cook", RECIPE)]);
    for (i, &d) in ALL_DAMAGE.iter().enumerate() {
        damage(&fx.clone, d);
        let rev = fx.remote_blob("soup.cook");
        let text = update_text(i + 2);
        let (r, log, _) = counted(&fx, fx.svc.update_recipe_opts("soup", cook(&text), common::rev(&rev))).await;
        let r = r.unwrap_or_else(|e| panic!("{d:?}: {e}"));
        assert!(r.changed && r.indexed, "{d:?}: {r:?}");
        assert!(log.contains(&"checkout".to_string()) && log.contains(&"reset".to_string()), "{d:?} takes the full recovery: {log:?}");
        assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(text.as_str()), "{d:?}: the save is the update, built on the remote text");
        assert_eq!(fx.last_commit_files(), vec!["soup.cook".to_string()], "{d:?}: nothing of the damage was committed");
        assert_repaired(&fx);
        if matches!(d, Damage::OtherBranch) {
            git(&fx.clone, &["branch", "-q", "-D", "other"]);
        }
    }
}

#[tokio::test]
async fn a_save_on_a_clean_clone_still_removes_empty_directories() {
    let (_g, fx) = fixture!(&[("soup.cook", RECIPE)]);
    std::fs::create_dir_all(fx.clone.join("left/over")).unwrap();
    let rev = fx.remote_blob("soup.cook");
    let (r, log, _) = counted(&fx, fx.svc.update_recipe_opts("soup", cook(&update_text(5)), common::rev(&rev))).await;
    assert!(r.unwrap().changed);
    assert!(!log.contains(&"checkout".to_string()), "an empty directory does not leave the fast path: {log:?}");
    assert!(!fx.clone.join("left").exists(), "as the full reset did, `git clean -fd` removes it");
    assert_repaired(&fx);
}

// ----- idempotency lookups ----------------------------------------------------------------

#[tokio::test]
async fn a_supplied_key_still_replays() {
    let (_g, fx) = fixture!(&[("soup.cook", RECIPE)]);
    let rev = fx.remote_blob("soup.cook");
    let first = fx.svc.update_recipe_opts("soup", cook(&update_text(3)), key_rev("k-fast-replay", &rev)).await.unwrap();
    let commits = fx.commit_count();
    // without the cached record the replay must come from Git history
    fx.truncate_operations().await;
    let again = fx.svc.update_recipe_opts("soup", cook(&update_text(3)), key_rev("k-fast-replay", &rev)).await.unwrap();
    assert!(again.replayed && !first.replayed);
    assert_eq!(again.commit, first.commit);
    assert_eq!(fx.commit_count(), commits, "a replay makes no new commit");
    assert_eq!(fx.commits_with_op("k-fast-replay"), 1);
    // a different request under the same key is still refused
    let err = fx.svc.update_recipe_opts("soup", cook(&update_text(4)), key_rev("k-fast-replay", &rev)).await.unwrap_err();
    assert!(matches!(err, simmer::error::AppError::IdempotencyMismatch { .. }), "{err:?}");
}

#[tokio::test]
async fn a_keyless_save_succeeds_through_a_rejected_push() {
    let (_g, fx) = fixture!(&[("soup.cook", RECIPE), ("bread.cook", "---\ntitle: Bread\n---\nKnead @flour{500%g}.\n")]);
    let rev = fx.remote_blob("soup.cook");
    fx.prepare_helper_commit(&[("bread.cook", Some("---\ntitle: Bread\n---\nKnead @flour{600%g}.\n"))], "competing edit to bread");
    fx.arm_competing_push();
    let before = fx.commit_count();
    let text = update_text(7);
    let (r, log, _) = counted(&fx, fx.svc.update_recipe_opts("soup", cook(&text), common::rev(&rev))).await;
    let r = r.unwrap();
    assert!(fx.hook_fired(), "the competing push happened between fetch and push");
    assert!(r.changed && !r.replayed, "{r:?}");
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(text.as_str()));
    assert!(fx.remote_file("bread.cook").unwrap().contains("600%g"), "the competing commit stays");
    assert_eq!(fx.commit_count(), before + 2, "theirs and exactly one of ours");
    assert_eq!(fx.commits_with_op(&r.operation_id), 1);
    // the history lookup is skipped on the first attempt only: two commits, two pushes, and a
    // `git log` between the first push and the second commit
    let commits: Vec<usize> = log.iter().enumerate().filter(|(_, c)| *c == "commit").map(|(i, _)| i).collect();
    let pushes: Vec<usize> = log.iter().enumerate().filter(|(_, c)| *c == "push").map(|(i, _)| i).collect();
    assert_eq!((commits.len(), pushes.len()), (2, 2), "{log:?}");
    assert!(!log[..commits[0]].contains(&"log".to_string()), "no history lookup before the first attempt: {log:?}");
    assert!(log[pushes[0]..commits[1]].contains(&"log".to_string()), "the retry looks the id up: {log:?}");
    assert_repaired(&fx);
}

// ----- the index check, run once per text ---------------------------------------------------

#[tokio::test]
async fn a_nul_escape_in_a_value_is_still_refused_on_create_and_update() {
    let (_g, fx) = fixture!(&[("soup.cook", RECIPE)]);
    let before = fx.commit_count();
    let bad = "---\ntitle: \"Stew\\0Pot\"\n---\n\nBoil @water{1%l}.\n";
    let e = fx.svc.create_recipe(cook(bad)).await.unwrap_err();
    assert!(matches!(e, simmer::error::AppError::BadRequest(ref m) if m.contains("NUL character")), "{e:?}");
    let bad = "---\ntitle: Soup\nsource: \"a\\0b\"\n---\n\nBoil @water{1%l}.\n";
    let rev = fx.remote_blob("soup.cook");
    let e = fx.svc.update_recipe_opts("soup", cook(bad), common::rev(&rev)).await.unwrap_err();
    assert!(matches!(e, simmer::error::AppError::BadRequest(ref m) if m.contains("NUL character")), "{e:?}");
    assert_eq!(fx.commit_count(), before, "nothing was committed");
    assert_eq!(fx.dirty(), "");
}
