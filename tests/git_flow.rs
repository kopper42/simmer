//! Git layer write-safety tests: a throwaway bare repository acts as "origin" and
//! two application clones compete for it. No network, no Postgres.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use simmer::config::Config;
use simmer::git::{Change, GitRepo, OpTrailers, PushOutcome, RemotePresence, ORPHAN_REF_PREFIX};

/// Run git synchronously in `dir`, panicking on failure.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn git_ok(dir: &Path, args: &[&str]) -> bool {
    Command::new("git").arg("-C").arg(dir).args(args).output().unwrap().status.success()
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    origin: PathBuf,
}

impl Fixture {
    /// Bare origin with one initial commit on `main`.
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let origin = root.join("origin.git");
        git(&root, &["init", "-q", "--bare", "origin.git"]);
        git(&origin, &["symbolic-ref", "HEAD", "refs/heads/main"]);
        let seed = root.join("seed");
        git(&root, &["clone", "-q", origin.to_str().unwrap(), "seed"]);
        std::fs::write(seed.join("pancakes.cook"), "Mix @flour{200%g}.\n").unwrap();
        git(&seed, &["add", "-A"]);
        git(&seed, &["commit", "-q", "-m", "seed"]);
        git(&seed, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
        Fixture { _tmp: tmp, root, origin }
    }

    fn cfg(&self, clone: &str) -> Config {
        let mut c = Config::for_tests("postgres://unused");
        c.repo_url = self.origin.to_string_lossy().to_string();
        c.repo_dir = self.root.join(clone);
        c.repo_branch = "main".into();
        c
    }

    fn origin_head(&self) -> String {
        git(&self.origin, &["rev-parse", "refs/heads/main"])
    }

    fn origin_has(&self, commit: &str) -> bool {
        git_ok(&self.origin, &["merge-base", "--is-ancestor", commit, "refs/heads/main"])
    }
}

async fn cloned(fx: &Fixture, name: &str) -> GitRepo {
    let repo = GitRepo::new(fx.cfg(name));
    repo.lock().await.unwrap().ensure_clone().await.unwrap();
    repo
}

fn op(id: &str) -> OpTrailers {
    OpTrailers { op_id: id.into(), caller: "ldap:alice".into(), op_type: "create".into(), request_hash: format!("hash-{id}") }
}

#[tokio::test]
async fn rejected_push_keeps_local_commit_and_discard_restores_remote() {
    let fx = Fixture::new();
    let a = cloned(&fx, "a").await;
    let b = cloned(&fx, "b").await;

    let theirs = {
        let rb = b.lock().await.unwrap();
        rb.write_file("theirs.cook", "B wrote this.\n").await.unwrap();
        let c = rb.commit("Add recipe: Theirs", None, Some(&op("op-b"))).await.unwrap().unwrap();
        assert_eq!(rb.push().await, PushOutcome::Pushed(c.clone()));
        c
    };

    let ra = a.lock().await.unwrap();
    ra.write_file("mine.cook", "A wrote this.\n").await.unwrap();
    let mine = ra.commit("Add recipe: Mine", None, Some(&op("op-a"))).await.unwrap().unwrap();
    assert_eq!(ra.push().await, PushOutcome::Rejected);
    assert_eq!(fx.origin_head(), theirs);
    assert!(!fx.origin_has(&mine), "remote must not contain the rejected commit");
    assert!(!git_ok(&fx.origin, &["cat-file", "-e", &mine]), "rejected commit object must not be on the remote");

    // the local commit is still there, unpushed, and visible to inspect()
    assert_eq!(ra.head().await.unwrap(), mine);
    ra.fetch().await.unwrap();
    let st = ra.inspect().await.unwrap();
    assert_eq!(st.unpushed.len(), 1);
    assert_eq!(st.unpushed[0].commit, mine);
    assert_eq!(st.unpushed[0].op.as_ref().unwrap().op_id, "op-a");
    assert_eq!(st.behind, 1);
    assert!(!st.is_clean());
    assert_eq!(ra.remote_presence(&mine).await.unwrap(), RemotePresence::Absent);

    // discard returns to the fetched remote state
    assert_eq!(ra.discard_to_remote().await.unwrap(), theirs);
    assert!(ra.read_file("mine.cook").await.unwrap().is_none());
    assert_eq!(ra.read_file("theirs.cook").await.unwrap().as_deref(), Some("B wrote this.\n"));
    assert!(ra.inspect().await.unwrap().is_clean());
}

#[tokio::test]
async fn declined_and_unknown_outcomes() {
    let fx = Fixture::new();
    let a = cloned(&fx, "a").await;
    let ra = a.lock().await.unwrap();

    // a pre-receive hook refusing everything -> Declined
    let hook = fx.origin.join("hooks/pre-receive");
    std::fs::write(&hook, "#!/bin/sh\necho no >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    ra.write_file("x.cook", "x\n").await.unwrap();
    let c = ra.commit("Add recipe: X", None, None).await.unwrap().unwrap();
    assert!(matches!(ra.push().await, PushOutcome::Declined(_)));
    std::fs::remove_file(&hook).unwrap();

    // origin unreachable -> Unknown, and presence cannot be checked
    let moved = fx.root.join("origin-away.git");
    std::fs::rename(&fx.origin, &moved).unwrap();
    assert!(matches!(ra.push().await, PushOutcome::Unknown(_)));
    assert!(matches!(ra.remote_presence(&c).await.unwrap(), RemotePresence::Unreachable(_)));
    std::fs::rename(&moved, &fx.origin).unwrap();
    assert_eq!(ra.remote_presence(&c).await.unwrap(), RemotePresence::Absent);
    // the commit is still there as evidence
    assert_eq!(ra.head().await.unwrap(), c);
    assert_eq!(ra.push().await, PushOutcome::Pushed(c.clone()));
    assert_eq!(ra.remote_presence(&c).await.unwrap(), RemotePresence::Present);
    // pushing the same commit again is "already there"
    assert_eq!(ra.push().await, PushOutcome::Pushed(c));
}

#[tokio::test]
async fn lock_excludes_other_instances() {
    let fx = Fixture::new();
    let r1 = cloned(&fx, "a").await;
    let r2 = GitRepo::new(fx.cfg("a"));
    assert!(GitRepo::lock_path(&fx.cfg("a").repo_dir).exists());

    let held = r1.lock().await.unwrap();
    assert!(r2.try_lock().await.unwrap().is_none(), "a second instance must not get the lock");
    let r2 = std::sync::Arc::new(r2);
    let waiter = {
        let r2 = r2.clone();
        tokio::spawn(async move {
            let _g = r2.lock().await.unwrap();
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiter.is_finished(), "lock() must wait while another instance holds the lock");
    drop(held);
    tokio::time::timeout(Duration::from_secs(10), waiter).await.expect("lock acquired after release").unwrap();
    assert!(r2.try_lock().await.unwrap().is_some());
}

#[tokio::test]
async fn paths_with_spaces_and_unicode_round_trip() {
    let fx = Fixture::new();
    let a = cloned(&fx, "a").await;
    let r = a.lock().await.unwrap();
    let before = r.head().await.unwrap();
    let p1 = "Desserts/Crème brûlée & “quotes”.cook";
    let p2 = "with space/tab\there 日本.cook";
    r.write_file(p1, "Torch @sugar{2%tbsp}.\n").await.unwrap();
    r.write_file(p2, "Mix.\n").await.unwrap();
    let c = r.commit_and_push("Add two", None, None).await.unwrap().unwrap();

    let tree = r.ls_tree_cook(&c).await.unwrap();
    assert!(tree.contains_key(p1), "{tree:?}");
    assert!(tree.contains_key(p2), "{tree:?}");
    assert!(tree.contains_key("pancakes.cook"));

    let mut changes = r.diff_names(&before, &c).await.unwrap();
    changes.sort_by_key(|c| format!("{c:?}"));
    assert_eq!(changes, vec![Change::Added(p1.into()), Change::Added(p2.into())]);

    assert_eq!(r.blob_sha_at(&c, p1).await.unwrap().as_ref(), tree.get(p1));
    assert_eq!(r.blob_sha(p1).await.unwrap().as_ref(), tree.get(p1));
    assert_eq!(r.read_file_at(&c, p1).await.unwrap().as_deref(), Some("Torch @sugar{2%tbsp}.\n"));
    assert!(r.path_exists_at(&c, p2).await.unwrap());
    // absent at the older revision, and directories are not files
    assert!(!r.path_exists_at(&before, p1).await.unwrap());
    assert_eq!(r.read_file_at(&before, p1).await.unwrap(), None);
    assert!(!r.path_exists_at(&c, "Desserts").await.unwrap());
    assert!(r.blob_sha_at("no-such-rev", p1).await.is_err());

    // Git objects, not the work tree: a local uncommitted edit is not seen
    r.write_file(p1, "local only\n").await.unwrap();
    assert_eq!(r.read_file_at("HEAD", p1).await.unwrap().as_deref(), Some("Torch @sugar{2%tbsp}.\n"));
    r.remove_file(p2).await.unwrap();
    assert!(r.path_exists_at("HEAD", p2).await.unwrap());

    let deleted = r.commit_and_push("Edit and delete", None, None).await.unwrap().unwrap();
    let changes = r.diff_names(&c, &deleted).await.unwrap();
    assert!(changes.contains(&Change::Modified(p1.into())));
    assert!(changes.contains(&Change::Deleted(p2.into())));
}

#[tokio::test]
async fn leftover_state_is_reported_then_preserved_on_sync() {
    let fx = Fixture::new();
    let a = cloned(&fx, "a").await;
    let r = a.lock().await.unwrap();
    assert!(r.inspect().await.unwrap().is_clean());

    // simulate a crash after commit, before push, plus a half-written file
    r.write_file("crashed.cook", "half\n").await.unwrap();
    let orphan = r.commit("Add recipe: Crashed", None, Some(&op("op-crash"))).await.unwrap().unwrap();
    r.write_file("dirty file.cook", "dirty\n").await.unwrap();
    std::fs::create_dir_all(fx.cfg("a").repo_dir.join(".git/rebase-merge")).unwrap();

    let st = r.inspect().await.unwrap();
    assert!(!st.is_clean());
    assert_eq!(st.unpushed.len(), 1);
    assert_eq!(st.unpushed[0].commit, orphan);
    assert_eq!(st.unpushed[0].subject, "Add recipe: Crashed");
    assert_eq!(st.unpushed[0].op.as_ref().unwrap().op_id, "op-crash");
    assert_eq!(st.dirty_paths, vec!["dirty file.cook".to_string()]);
    assert!(st.rebase_in_progress);
    assert_eq!(st.branch.as_deref(), Some("main"));
    // inspect changes nothing
    assert_eq!(r.head().await.unwrap(), orphan);

    // sync_to_remote keeps the evidence under a ref, then resets
    let head = r.sync_to_remote().await.unwrap();
    assert_eq!(head, fx.origin_head());
    assert!(r.inspect().await.unwrap().is_clean());
    let dir = fx.cfg("a").repo_dir;
    let kept = git(&dir, &["rev-parse", &format!("{ORPHAN_REF_PREFIX}{orphan}")]);
    assert_eq!(kept, orphan);
    assert!(!fx.origin_has(&orphan));
}

#[tokio::test]
async fn reset_refuses_a_clone_that_is_not_ours() {
    let fx = Fixture::new();
    let a = cloned(&fx, "a").await;
    {
        let r = a.lock().await.unwrap();
        r.write_file("keep.cook", "precious\n").await.unwrap();
        r.commit("local work", None, None).await.unwrap().unwrap();
    }
    let dir = fx.cfg("a").repo_dir;
    let local = git(&dir, &["rev-parse", "HEAD"]);

    let mut other = fx.cfg("a");
    other.repo_url = "ssh://git@example.invalid/someone/else.git".into();
    let foreign = GitRepo::new(other);
    let r = foreign.lock().await.unwrap();
    assert!(r.verify_ownership().await.is_err());
    assert!(r.discard_to_remote().await.is_err());
    assert!(r.sync_to_remote().await.is_err());
    assert!(r.ensure_clone().await.is_err());
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), local, "nothing may be reset");
}

#[tokio::test]
async fn real_interrupted_rebase_is_detected_and_cleared() {
    let fx = Fixture::new();
    let a = cloned(&fx, "a").await;
    let b = cloned(&fx, "b").await;
    {
        let rb = b.lock().await.unwrap();
        rb.write_file("pancakes.cook", "B edit.\n").await.unwrap();
        rb.commit_and_push("B", None, None).await.unwrap().unwrap();
    }
    let dir = fx.cfg("a").repo_dir;
    let r = a.lock().await.unwrap();
    r.write_file("pancakes.cook", "A edit.\n").await.unwrap();
    let mine = r.commit("A", None, Some(&op("op-rebase"))).await.unwrap().unwrap();
    r.fetch().await.unwrap();
    // someone (an old binary, an operator) started a rebase that conflicted
    assert!(!git_ok(&dir, &["-c", "user.name=T", "-c", "user.email=t@example.invalid", "rebase", "origin/main"]));

    let st = r.inspect().await.unwrap();
    assert!(st.rebase_in_progress);
    assert_eq!(st.branch, None, "HEAD is detached during a rebase");
    assert!(!st.is_clean());
    assert!(st.dirty_paths.contains(&"pancakes.cook".to_string()), "{st:?}");
    assert!(st.unpushed.iter().any(|c| c.commit == mine), "the branch tip is still unpushed: {st:?}");

    let head = r.sync_to_remote().await.unwrap();
    assert_eq!(head, fx.origin_head());
    let st = r.inspect().await.unwrap();
    assert!(st.is_clean(), "{st:?}");
    assert_eq!(st.branch.as_deref(), Some("main"));
    assert_eq!(git(&dir, &["rev-parse", &format!("{ORPHAN_REF_PREFIX}{mine}")]), mine);
    assert!(!fx.origin_has(&mine));
}
