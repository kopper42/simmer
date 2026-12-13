//! Crash and cancellation safety of
//! the write path, and lock ordering under concurrency.
//!
//! A crash is simulated by leaving the application clone in each intermediate state a killed
//! process can leave (dirty tree, half-written file, stale git lock, an unpushed commit that is
//! / is not on the remote) and then running a normal operation and a startup; a client
//! disconnect is simulated by dropping the operation's future at many different points
//! (`tokio::time::timeout`), which is what Axum does to a handler whose connection closed.
//!
//! Throwaway bare repositories and TEST_DATABASE_URL (skips when unset).

#[path = "review_correctness_support.rs"]
mod support;

use std::time::Duration;

use simmer::models::*;
use simmer::service::AppService;
use support::*;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const A: &str = "---\ntitle: Alpha\n---\nBoil @water{1%l}.\n";
const B: &str = "---\ntitle: Beta\n---\nFry @egg{2}.\n";
const C: &str = "---\ntitle: Gamma\n---\nMix @flour{100%g}.\n";

struct Fx {
    remote: Remote,
    svc: AppService,
}

async fn fixture() -> Option<Fx> {
    let url = db_url()?;
    let remote = Remote::new(&[("alpha.cook", A), ("beta.cook", B), ("gamma.cook", C)]);
    let svc = fresh_service(remote.config(&url, "app-clone")).await;
    Some(Fx { remote, svc })
}

macro_rules! fx {
    () => {{
        let g = DB_LOCK.lock().await;
        match fixture().await {
            Some(f) => (f, g),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

impl Fx {
    fn clone_dir(&self) -> std::path::PathBuf {
        self.remote.tmp.path().join("app-clone")
    }

    async fn update(&self, path: &str, text: &str, key: Option<&str>) -> Result<MutationResult, simmer::error::AppError> {
        let rev = self.remote.blob(path).unwrap();
        let opts = WriteOptions { idempotency_key: key.map(str::to_string), expected_revision: Some(rev) };
        self.svc.update_recipe_opts(path, cook(text), opts).await
    }

    /// A commit made in the application clone with the application identity and trailers, as
    /// a write that was interrupted after `git commit` leaves it.
    fn leftover_commit(&self, path: &str, text: &str, op_id: Option<&str>) -> String {
        self.leftover_commit_as(APP_NAME, path, text, op_id)
    }

    /// [`Self::leftover_commit`] with another committer name (and the application's address).
    fn leftover_commit_as(&self, name: &str, path: &str, text: &str, op_id: Option<&str>) -> String {
        let d = self.clone_dir();
        std::fs::write(d.join(path), text).unwrap();
        git_as(&d, &["add", "-A"], name, APP_EMAIL).unwrap();
        let msg = match op_id {
            Some(op) => format!(
                "Update recipe: {path}\n\nRecipe-Server-Op-Id: {op}\nRecipe-Server-Caller: bearer\nRecipe-Server-Op-Type: update\nRecipe-Server-Request-Hash: 00ff"
            ),
            None => format!("Update recipe: {path}"),
        };
        git_as(&d, &["commit", "-q", "--no-verify", "-m", &msg], name, APP_EMAIL).unwrap();
        git_as(&d, &["rev-parse", "HEAD"], name, APP_EMAIL).unwrap().trim().to_string()
    }

    async fn indexed_blob(&self, path: &str) -> Option<String> {
        simmer::db::testing::opt_string(&self.svc.pool, "SELECT blob_sha FROM recipes WHERE path = $1", &[path]).await
    }

    /// The index agrees with the remote for every file, and the clone holds nothing of its own.
    async fn assert_consistent(&self, ctx: &str) {
        self.svc.sync(SyncRequest::default()).await.unwrap_or_else(|e| panic!("{ctx}: sync failed: {e}"));
        for p in ["alpha.cook", "beta.cook", "gamma.cook"] {
            assert_eq!(self.indexed_blob(p).await, self.remote.blob(p), "{ctx}: index of {p} differs from the remote");
        }
        let status = git(&self.clone_dir(), &["status", "--porcelain"]);
        assert!(status.trim().is_empty(), "{ctx}: clone left dirty after a sync: {status}");
        assert_eq!(git(&self.clone_dir(), &["rev-parse", "HEAD"]).trim(), self.remote.head(), "{ctx}: clone not at the remote head");
    }
}

// ----- leftover states ----------------------------------------------------------------------

#[tokio::test]
async fn dirty_tree_half_written_file_and_untracked_junk_are_never_committed_by_the_next_write() {
    let (fx, _g) = fx!();
    let d = fx.clone_dir();
    std::fs::write(d.join("alpha.cook"), "---\ntitle: Al").unwrap(); // half-written by a killed write
    std::fs::write(d.join("junk.cook"), "Untracked @junk.\n").unwrap();
    std::fs::create_dir_all(d.join("sub")).unwrap();
    std::fs::write(d.join("sub/also.cook"), "x\n").unwrap();
    let r = fx.update("beta.cook", "---\ntitle: Beta\n---\nFry @egg{3}.\n", None).await.unwrap();
    let changed = git(&fx.remote.bare, &["show", "--name-only", "--format=", r.commit.as_deref().unwrap()]);
    assert_eq!(changed.trim(), "beta.cook");
    assert_eq!(fx.remote.file("alpha.cook").as_deref(), Some(A));
    assert!(fx.remote.file("junk.cook").is_none());
    fx.assert_consistent("after dirty tree").await;
}

#[tokio::test]
async fn crash_after_push_before_the_tracking_ref_moved_is_classified_present_and_not_duplicated() {
    let (fx, _g) = fx!();
    let d = fx.clone_dir();
    let before = fx.remote.head();
    let text = "---\ntitle: Alpha\n---\nBoil @water{2%l}.\n";
    let c = fx.leftover_commit("alpha.cook", text, Some("lost-1"));
    // the push reached the remote, then the process died before git updated origin/main
    git_as(&d, &["push", "-q", "origin", &format!("{c}:refs/heads/main")], APP_NAME, APP_EMAIL).unwrap();
    git_as(&d, &["update-ref", "refs/remotes/origin/main", &before], APP_NAME, APP_EMAIL).unwrap();

    // the client asks what happened: saved
    let st = fx.svc.operation_status("lost-1").await.unwrap();
    assert_eq!(st.status, "saved", "{st:?}");
    // the next write succeeds and does not republish or drop the leftover
    fx.update("beta.cook", "---\ntitle: Beta\n---\nFry @egg{5}.\n", None).await.unwrap();
    assert_eq!(fx.remote.commits_with_op("lost-1"), 1);
    assert_eq!(fx.remote.file("alpha.cook").as_deref(), Some(text));
    fx.assert_consistent("after crash-after-push").await;
    // a retry of the lost request is a replay only if the request hash matches; this one was
    // forged with a dummy hash, so a real retry is (correctly) refused as a different request
    let retry = fx.update("alpha.cook", text, Some("lost-1")).await;
    assert!(retry.is_err() || retry.as_ref().unwrap().replayed, "{retry:?}");
    assert_eq!(fx.remote.commits_with_op("lost-1"), 1);
}

/// The default committer name was `recipe-server` before the rename to Simmer. A commit the old
/// version pushed inside the replay window is still an operation record; the same commit under
/// a stranger's name is not.
#[tokio::test]
async fn a_commit_made_under_the_name_from_before_the_rename_is_still_an_operation_record() {
    let (fx, _g) = fx!();
    let d = fx.clone_dir();
    let c = fx.leftover_commit_as(LEGACY_APP_NAME, "alpha.cook", "---\ntitle: Alpha\n---\nBoil @water{3%l}.\n", Some("old-name-1"));
    git_as(&d, &["push", "-q", "origin", &format!("{c}:refs/heads/main")], APP_NAME, APP_EMAIL).unwrap();
    let st = fx.svc.operation_status("old-name-1").await.unwrap();
    assert_eq!(st.status, "saved", "{st:?}");

    let c = fx.leftover_commit_as("someone else", "beta.cook", "---\ntitle: Beta\n---\nFry @egg{9}.\n", Some("stranger-1"));
    git_as(&d, &["push", "-q", "origin", &format!("{c}:refs/heads/main")], APP_NAME, APP_EMAIL).unwrap();
    let st = fx.svc.operation_status("stranger-1").await.unwrap();
    assert_ne!(st.status, "saved", "a commit by another name is never replay evidence: {st:?}");
}

#[tokio::test]
async fn unpushed_commit_absent_from_the_remote_is_discarded_and_a_retry_applies_it_once() {
    let (fx, _g) = fx!();
    let text = "---\ntitle: Gamma\n---\nMix @flour{200%g}.\n";
    fx.leftover_commit("gamma.cook", text, Some("lost-2"));
    let st = fx.svc.operation_status("lost-2").await.unwrap();
    assert_eq!(st.status, "not_saved", "{st:?}");
    fx.update("beta.cook", "---\ntitle: Beta\n---\nFry @egg{6}.\n", None).await.unwrap();
    assert_eq!(fx.remote.file("gamma.cook").as_deref(), Some(C), "the unpushed attempt was not published");
    assert_eq!(fx.remote.commits_with_op("lost-2"), 0);
    // the client retries with the same key, as the not_saved status tells it to
    let r = fx.update("gamma.cook", text, Some("lost-2")).await.unwrap();
    assert!(!r.replayed);
    assert_eq!(fx.remote.commits_with_op("lost-2"), 1);
    fx.assert_consistent("after unpushed-absent").await;
}

#[tokio::test]
async fn startup_with_every_kind_of_leftover_recovers_and_indexes_the_remote() {
    let (fx, _g) = fx!();
    let c = fx.leftover_commit("gamma.cook", "---\ntitle: Gamma\n---\nlocal only\n", Some("lost-3"));
    let d = fx.clone_dir();
    std::fs::write(d.join("alpha.cook"), "trunc").unwrap();
    std::fs::write(d.join(".git/index.lock"), "").unwrap();
    std::fs::create_dir_all(d.join(".git/rebase-merge")).unwrap();
    fx.remote.external(&[Ext::Write("beta.cook", "---\ntitle: Beta\n---\nexternal edit\n")], "external");
    // a restart: a new process (service instance) on the same clone and database
    let cfg = fx.remote.config(&db_url().unwrap(), "app-clone");
    let svc2 = AppService::connect(cfg).await.unwrap();
    svc2.init_repo().await.expect("startup recovers");
    assert!(git(&d, &["for-each-ref", "refs/simmer/orphaned/"]).contains(&c), "evidence kept");
    fx.assert_consistent("after restart with leftovers").await;
}

// ----- client disconnects: drop the write at many points ----------------------------------

#[tokio::test]
async fn dropping_a_write_at_any_await_point_leaves_a_state_the_next_operation_recovers() {
    let (fx, _g) = fx!();
    // how long one write takes here, to spread the cancellation points over it
    let t0 = std::time::Instant::now();
    fx.update("alpha.cook", "---\ntitle: Alpha\n---\nwarm-up\n", None).await.unwrap();
    let full = t0.elapsed().as_micros() as u64;
    let steps = 40u64;
    let mut cancelled = 0;
    let mut landed = 0;
    for i in 0..steps {
        let key = format!("cancel-{i}");
        let text = format!("---\ntitle: Alpha\n---\nversion {i}\n");
        let delay = Duration::from_micros(full * i / steps + 1);
        let fut = fx.update("alpha.cook", &text, Some(&key));
        match tokio::time::timeout(delay, fut).await {
            Ok(r) => {
                r.unwrap_or_else(|e| panic!("step {i}: write failed without cancellation: {e}"));
            }
            Err(_) => cancelled += 1,
        }
        // let killed git children be reaped
        tokio::time::sleep(Duration::from_millis(30)).await;
        let n = fx.remote.commits_with_op(&key);
        assert!(n <= 1, "step {i}: operation published {n} times");
        landed += n;
        // what the client is told when it asks afterwards matches the remote
        let st = fx.svc.operation_status(&key).await.unwrap();
        assert_eq!(st.status == "saved", n == 1, "step {i}: status {st:?} but {n} commit(s) on the remote");
        // the next operation (a different recipe) works
        let other = format!("---\ntitle: Beta\n---\nnext {i}\n");
        fx.update("beta.cook", &other, None).await.unwrap_or_else(|e| panic!("step {i}: next write failed after a cancelled one: {e}"));
        // and a retry of the cancelled request with the same key never duplicates it
        if n == 0 {
            let _ = fx.update("alpha.cook", &text, Some(&key)).await;
        } else {
            let r = fx.update("alpha.cook", &text, Some(&key)).await;
            // the retry carries the revision from before the first attempt, so a replay must
            // be recognised before the precondition (plan step 4)
            assert!(r.as_ref().is_ok_and(|r| r.replayed) || r.is_err(), "step {i}: {r:?}");
        }
        assert!(fx.remote.commits_with_op(&key) <= 1, "step {i}: duplicated by the retry");
        fx.assert_consistent(&format!("step {i}")).await;
    }
    eprintln!("cancelled {cancelled} of {steps} writes; {landed} cancelled-or-completed writes landed before the retry");
    assert!(cancelled > 0);
}

/// A write whose connection drops while `git push` waits for a slow remote: the child is killed
/// (kill_on_drop) but the remote side may still complete the update after the lock is released.
#[tokio::test]
async fn dropping_a_write_during_a_slow_push_is_resolved_by_the_operation_id() {
    let (fx, _g) = fx!();
    let hook = fx.remote.bare.join("hooks/pre-receive");
    std::fs::write(&hook, "#!/bin/sh\ncat >/dev/null\nsleep 1.5\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let text = "---\ntitle: Alpha\n---\nslow push\n";
    let r = tokio::time::timeout(Duration::from_millis(900), fx.update("alpha.cook", text, Some("slow-1"))).await;
    assert!(r.is_err(), "the write should still be pushing");
    // immediately, another writer
    let other = fx.update("beta.cook", "---\ntitle: Beta\n---\nconcurrent\n", None).await;
    eprintln!("next write while the abandoned push may still be running: {:?}", other.as_ref().map(|r| (&r.outcome, r.changed)).map_err(|e| e.to_string()));
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let n = fx.remote.commits_with_op("slow-1");
    eprintln!("abandoned push landed: {n}");
    assert!(n <= 1);
    let st = fx.svc.operation_status("slow-1").await.unwrap();
    assert_eq!(st.status == "saved", n == 1, "{st:?}");
    std::fs::remove_file(&hook).unwrap();
    let _ = fx.update("alpha.cook", text, Some("slow-1")).await;
    assert_eq!(fx.remote.commits_with_op("slow-1"), 1, "after the retry the operation is on the remote exactly once");
    fx.assert_consistent("after slow push").await;
}

// ----- concurrency: writes, syncs, a second process and external pushes ----------------------

#[tokio::test]
async fn concurrent_writes_syncs_second_process_and_external_pushes_do_not_deadlock_or_diverge() {
    let (fx, _g) = fx!();
    // a second "process" on the same clone (the mcp-stdio binary does exactly this)
    let cfg = fx.remote.config(&db_url().unwrap(), "app-clone");
    let svc2 = AppService::connect(cfg).await.unwrap().as_caller(Caller::stdio("stdio:test"));
    let work = async {
        let mut tasks = vec![];
        for w in 0..3 {
            let s = if w == 0 { svc2.clone() } else { fx.svc.clone() };
            let bare = fx.remote.bare.clone();
            let path = ["alpha.cook", "beta.cook", "gamma.cook"][w];
            tasks.push(tokio::spawn(async move {
                let mut ok = 0;
                for i in 0..6 {
                    let rev = git(&bare, &["rev-parse", &format!("main:{path}")]).trim().to_string();
                    let text = format!("---\ntitle: T{w}\n---\nwriter {w} round {i}\n");
                    match s.update_recipe_opts(path, cook(&text), WriteOptions { idempotency_key: Some(format!("cc-{w}-{i}")), expected_revision: Some(rev) }).await {
                        Ok(_) => ok += 1,
                        Err(e) => eprintln!("writer {w} round {i}: {e}"),
                    }
                }
                ok
            }));
        }
        for _ in 0..2 {
            let s = fx.svc.clone();
            tasks.push(tokio::spawn(async move {
                for _ in 0..6 {
                    let _ = s.sync(SyncRequest::default()).await;
                }
                0
            }));
        }
        for i in 0..4 {
            let p = format!("ext-{i}.cook");
            fx.remote.external(&[Ext::Write(&p, "External @salt.\n")], "external");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let mut ok = 0;
        for t in tasks {
            ok += t.await.unwrap();
        }
        ok
    };
    let ok = tokio::time::timeout(Duration::from_secs(120), work).await.expect("no deadlock within 120 s");
    eprintln!("{ok} of 18 writes succeeded");
    for w in 0..3 {
        for i in 0..6 {
            assert!(fx.remote.commits_with_op(&format!("cc-{w}-{i}")) <= 1);
        }
    }
    fx.assert_consistent("after the concurrent run").await;
    let n = simmer::db::testing::int(&fx.svc.pool, "SELECT count(*) FROM recipes", &[]).await;
    assert_eq!(n, 7);
}
