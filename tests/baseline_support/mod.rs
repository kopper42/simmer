//! Test support for baseline characterisation tests: a throwaway bare "remote", an external
//! helper clone (to simulate Forgejo edits and competing pushes), and an [`AppService`]
//! pointed at `TEST_DATABASE_URL` with its own application clone.
//!
//! No source change was needed: `Config` has public fields and `AppService::connect` /
//! `AppService::from_parts` are public. Tests that use this share one database, so they
//! serialise on [`DB_LOCK`] and truncate the index tables first.
//!
//! The index tables include `index_diagnostics`; sessions must carry the current session epochs
//! ([`Fixture::session_headers`]); and the competing-push injector uses a `post-commit`
//! hook because the Git layer pushes and commits with `--no-verify` (which skips
//! `pre-push`, but not `post-commit`).
//!
//! The operations cache and identity diagnostics are emptied with
//! the index tables (a rebuilt database has neither), and helpers for revisions and keys.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use simmer::config::Config;
use simmer::service::AppService;
use tempfile::TempDir;

pub static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn db_url() -> Option<String> {
    std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty())
}

/// Run git in `dir` as an external (non-bot) author; panics on failure.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let (ok, out, err) = git_raw(dir, args);
    assert!(ok, "git {args:?} in {} failed: {err}", dir.display());
    out
}

pub fn git_raw(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "external")
        .env("GIT_AUTHOR_EMAIL", "external@example.invalid")
        .env("GIT_COMMITTER_NAME", "external")
        .env("GIT_COMMITTER_EMAIL", "external@example.invalid")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git must be installed");
    (out.status.success(), String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
}

pub struct Fixture {
    pub tmp: TempDir,
    pub bare: PathBuf,
    /// The application's clone (REPO_DIR).
    pub clone: PathBuf,
    /// An unrelated clone used to make "external" commits (Forgejo web edits, other writers).
    pub helper: PathBuf,
    pub import_root: PathBuf,
    pub cfg: Config,
    pub svc: AppService,
}

impl Fixture {
    /// Seed a bare repo with `files`, reset the test database, start a service and run its
    /// startup sync (`init_repo`). Returns None when TEST_DATABASE_URL is unset.
    pub async fn new(files: &[(&str, &str)]) -> Option<Self> {
        let url = db_url()?;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let bare = root.join("remote.git");
        let seed = root.join("seed");
        let helper = root.join("helper");
        let clone = root.join("app-clone");
        let import_root = root.join("import");
        std::fs::create_dir_all(&import_root).unwrap();
        git(&root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
        git(&root, &["init", "-q", "-b", "main", seed.to_str().unwrap()]);
        std::fs::write(seed.join("README.md"), "test recipes\n").unwrap();
        for (p, c) in files {
            let full = seed.join(p);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, c).unwrap();
        }
        git(&seed, &["add", "-A"]);
        git(&seed, &["commit", "-q", "-m", "seed"]);
        git(&seed, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&seed, &["push", "-q", "origin", "main"]);
        git(&root, &["clone", "-q", bare.to_str().unwrap(), helper.to_str().unwrap()]);

        let mut cfg = Config::for_tests(&url);
        cfg.repo_url = format!("file://{}", bare.display());
        cfg.repo_dir = clone.clone();
        cfg.import_roots = vec![import_root.clone()];

        let svc = AppService::connect(cfg.clone()).await.expect("connect + migrate test database");
        simmer::db::testing::truncate(
            &svc.pool,
            &["recipes", "ingredients", "cookware", "steps", "timers", "tags", "recipe_tags", "repo_state", "index_diagnostics", "identity_diagnostics", "operations"],
            "RESTART IDENTITY CASCADE",
        )
        .await;
        svc.init_repo().await.expect("initial clone + index");
        Some(Self { tmp, bare, clone, helper, import_root, cfg, svc })
    }

    /// A service sharing the clone but with a database that refuses connections.
    pub fn with_dead_database(&self) -> AppService {
        let pool = simmer::db::testing::dead_pool(&self.svc.pool, Duration::from_millis(500));
        AppService::from_parts(pool, self.cfg.clone())
    }

    /// Commit and push from the helper clone. `None` content deletes the file.
    pub fn external_commit(&self, files: &[(&str, Option<&[u8]>)], msg: &str) -> String {
        self.prepare_external_commit(files, msg);
        git(&self.helper, &["push", "-q", "origin", "HEAD:main"]);
        self.remote_head()
    }

    /// Commit in the helper clone without pushing (used with [`Self::push_helper_on_next_app_push`]).
    pub fn prepare_external_commit(&self, files: &[(&str, Option<&[u8]>)], msg: &str) {
        git(&self.helper, &["pull", "-q", "--rebase", "origin", "main"]);
        for (p, c) in files {
            let full = self.helper.join(p);
            match c {
                Some(bytes) => {
                    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
                    std::fs::write(full, bytes).unwrap();
                }
                None => {
                    let _ = std::fs::remove_file(full);
                }
            }
        }
        git(&self.helper, &["add", "-A"]);
        git(&self.helper, &["commit", "-q", "-m", msg]);
    }

    /// Install a one-shot hook in the APP clone that pushes the helper's prepared commit
    /// right after the app creates its local commit, so the app's following push is
    /// rejected as stale (the remote advanced between the app's fetch and its push).
    ///
    /// Originally a `pre-push` hook; the Git layer runs `git push --no-verify` and
    /// `git commit --no-verify`, which skip `pre-push`/`pre-commit`, so it is now a
    /// `post-commit` hook (not skipped by `--no-verify`). The interleaving is the same:
    /// app fetch -> app commit -> competing push -> app push.
    pub fn push_helper_on_next_app_push(&self) {
        let hook = self.clone.join(".git/hooks/post-commit");
        let marker = self.tmp.path().join("hook-fired");
        let script = format!(
            "#!/bin/sh\n[ -e '{m}' ] && exit 0\ntouch '{m}'\nunset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX GIT_CONFIG_PARAMETERS\n\
             GIT_COMMITTER_NAME=external GIT_COMMITTER_EMAIL=external@example.invalid git -C '{h}' push -q origin HEAD:main >/dev/null 2>&1\nexit 0\n",
            m = marker.display(),
            h = self.helper.display()
        );
        std::fs::write(&hook, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    pub fn hook_fired(&self) -> bool {
        self.tmp.path().join("hook-fired").exists()
    }

    pub fn remote_head(&self) -> String {
        git(&self.bare, &["rev-parse", "main"]).trim().to_string()
    }

    /// Full commit messages on the remote, newest first.
    pub fn remote_messages(&self) -> Vec<String> {
        git(&self.bare, &["log", "--format=%B%x00", "main"])
            .split('\0')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    pub fn remote_file(&self, path: &str) -> Option<String> {
        let (ok, out, _) = git_raw(&self.bare, &["show", &format!("main:{path}")]);
        ok.then_some(out)
    }

    /// A session cookie + CSRF header pair for `uid`, minted with the session epochs that
    /// are current in the test database (cookies without them are rejected).
    pub async fn session_headers(&self, uid: &str) -> Vec<(&'static str, String)> {
        let epochs = self.svc.auth.epochs.current(uid).await.expect("session epochs");
        let sess = simmer::auth::new_session_with(uid, epochs, false);
        let secret = self.cfg.session_secret.clone().expect("test session secret");
        vec![
            ("cookie", format!("{}={}", simmer::auth::SESSION_COOKIE, simmer::auth::encode(&secret, &sess))),
            ("x-csrf-token", sess.csrf.clone()),
        ]
    }

    pub async fn diagnostics(&self) -> Vec<(String, String)> {
        simmer::db::list_diagnostics(&self.svc.pool).await.unwrap().into_iter().map(|d| (d.path, d.message)).collect()
    }

    pub async fn indexed_head(&self) -> Option<String> {
        simmer::db::get_state(&self.svc.pool, "indexed_head").await.unwrap()
    }

    /// Simulate a database rebuild: empty every index table (as a fresh database would be).
    pub async fn wipe_index(&self) {
        simmer::db::testing::truncate(
            &self.svc.pool,
            &["recipes", "ingredients", "cookware", "steps", "timers", "tags", "recipe_tags", "repo_state", "index_diagnostics", "identity_diagnostics", "operations"],
            "RESTART IDENTITY CASCADE",
        )
        .await;
    }
}

impl Fixture {
    /// Blob sha of `path` at the remote head (the revision a client would have read).
    pub fn remote_blob(&self, path: &str) -> String {
        git(&self.bare, &["rev-parse", &format!("main:{path}")]).trim().to_string()
    }

    pub fn commit_count(&self) -> usize {
        git(&self.bare, &["rev-list", "--count", "main"]).trim().parse().unwrap()
    }

    /// Trailers of the newest remote commit as git itself parses them (`Key: value` lines).
    pub fn remote_trailers(&self, rev: &str) -> Vec<String> {
        git(&self.bare, &["log", "-1", "--format=%(trailers:only,unfold)", rev]).lines().map(str::to_string).filter(|s| !s.is_empty()).collect()
    }

    /// A service on the same clone and database with a modified configuration.
    pub fn service_with(&self, f: impl FnOnce(&mut Config)) -> AppService {
        let mut cfg = self.cfg.clone();
        f(&mut cfg);
        AppService::from_parts(self.svc.pool.clone(), cfg)
    }
}

/// WriteOptions with an expected revision (and optionally an idempotency key).
pub fn rev(r: &str) -> simmer::models::WriteOptions {
    simmer::models::WriteOptions { expected_revision: Some(r.to_string()), idempotency_key: None }
}

pub fn key(k: &str) -> simmer::models::WriteOptions {
    simmer::models::WriteOptions { expected_revision: None, idempotency_key: Some(k.to_string()) }
}

pub fn cook(input: &str) -> simmer::models::RecipeInput {
    simmer::models::RecipeInput { cook: Some(input.to_string()), ..Default::default() }
}
