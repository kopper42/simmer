//! Shared helpers for the tests/review_correctness_*.rs files.
//! Included with `#[path = "review_correctness_support.rs"] mod support;`.
//! Compiled on its own as well, where it contains no tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

use simmer::config::Config;
use simmer::models::*;
use simmer::service::AppService;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tempfile::TempDir;

/// The application's commit identity in `Config::for_tests` (trailers count only from it).
pub const APP_NAME: &str = "Simmer";
/// The default name before the rename; its commits still count (`git::LEGACY_AUTHOR_NAME`).
pub const LEGACY_APP_NAME: &str = "recipe-server";
pub const APP_EMAIL: &str = "simmer@example.org";

pub fn git_as(dir: &Path, args: &[&str], name: &str, email: &str) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false", "-c", "core.quotepath=off"])
        .args(args)
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git must be installed");
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(format!("git {args:?} in {}: {}", dir.display(), String::from_utf8_lossy(&out.stderr)))
    }
}

/// git as an external user (as if editing in Forgejo); panics on failure.
pub fn git(dir: &Path, args: &[&str]) -> String {
    git_as(dir, args, "external", "external@example.invalid").unwrap()
}

pub fn git_ok(dir: &Path, args: &[&str]) -> Option<String> {
    git_as(dir, args, "external", "external@example.invalid").ok()
}

pub fn db_url() -> Option<String> {
    std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty())
}

/// URL of a sibling database `<test db>_<suffix>`, created empty when `fresh` (dropped first).
/// Postgres only (its one user builds a database of an old Postgres schema).
pub async fn sibling_db(suffix: &str, fresh: bool) -> Option<String> {
    let base = db_url()?;
    let (prefix, name) = base.rsplit_once('/').expect("database url has a path");
    let name = name.split('?').next().unwrap_or(name);
    let new_name = format!("{name}_{suffix}");
    let admin: PgPool = PgPoolOptions::new().max_connections(1).connect(&base).await.ok()?;
    if fresh {
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE IF EXISTS \"{new_name}\" WITH (FORCE)"))).execute(&admin).await;
    }
    let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)").bind(&new_name).fetch_one(&admin).await.ok()?;
    if !exists {
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{new_name}\""))).execute(&admin).await.expect("create sibling database");
    }
    admin.close().await;
    Some(format!("{prefix}/{new_name}"))
}

/// Empty the projection and caches (not session_epochs).
pub async fn reset(pool: &simmer::db::Pool) {
    simmer::db::testing::truncate(pool, &["recipes", "tags", "repo_state", "index_diagnostics", "operations"], "RESTART IDENTITY CASCADE").await;
}

pub enum Ext<'a> {
    Write(&'a str, &'a str),
    WriteBytes(&'a str, &'a [u8]),
    Remove(&'a str),
    /// Mv and Cp are skipped when the source does not exist (any more).
    Mv(&'a str, &'a str),
    Cp(&'a str, &'a str),
    Symlink(&'a str, &'a str),
}

/// A throwaway bare "remote" plus a helper clone for external commits.
pub struct Remote {
    pub tmp: TempDir,
    pub bare: PathBuf,
    pub helper: PathBuf,
}

impl Remote {
    pub fn new(files: &[(&str, &str)]) -> Self {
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
        Self { tmp, bare, helper }
    }

    pub fn url(&self) -> String {
        format!("file://{}", self.bare.display())
    }

    pub fn config(&self, db: &str, clone_name: &str) -> Config {
        let mut cfg = Config::for_tests(db);
        cfg.repo_url = self.url();
        cfg.repo_dir = self.tmp.path().join(clone_name);
        cfg
    }

    /// One external commit, pushed. Returns the new remote head. `None` when nothing changed.
    pub fn external(&self, ops: &[Ext], msg: &str) -> Option<String> {
        let h = &self.helper;
        git(h, &["fetch", "-q", "origin"]);
        git(h, &["reset", "-q", "--hard", "origin/main"]);
        git(h, &["clean", "-fdq"]);
        for op in ops {
            match op {
                Ext::Write(p, c) => {
                    let f = h.join(p);
                    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
                    let _ = std::fs::remove_file(&f);
                    std::fs::write(f, c).unwrap();
                }
                Ext::WriteBytes(p, c) => {
                    let f = h.join(p);
                    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
                    let _ = std::fs::remove_file(&f);
                    std::fs::write(f, c).unwrap();
                }
                Ext::Remove(p) => {
                    let _ = std::fs::remove_file(h.join(p));
                }
                Ext::Mv(a, b) => {
                    if !h.join(a).exists() {
                        continue;
                    }
                    let to = h.join(b);
                    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                    let _ = std::fs::remove_file(&to);
                    std::fs::rename(h.join(a), to).unwrap();
                }
                Ext::Cp(a, b) => {
                    if !h.join(a).exists() {
                        continue;
                    }
                    let to = h.join(b);
                    std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                    let _ = std::fs::remove_file(&to);
                    std::fs::copy(h.join(a), to).unwrap();
                }
                Ext::Symlink(target, link) => {
                    let l = h.join(link);
                    std::fs::create_dir_all(l.parent().unwrap()).unwrap();
                    let _ = std::fs::remove_file(&l);
                    std::os::unix::fs::symlink(target, l).unwrap();
                }
            }
        }
        git(h, &["add", "-A"]);
        if git_ok(h, &["diff", "--cached", "--quiet"]).is_some() {
            return None;
        }
        git(h, &["commit", "-q", "-m", msg]);
        // the application may push between the fetch above and this push (tests that write
        // concurrently): then rebase onto the new remote head and push again, as a person
        // would; any other failure still panics
        for _ in 0..20 {
            match git_as(h, &["push", "-q", "origin", "main"], "external", "external@example.invalid") {
                Ok(_) => return Some(self.head()),
                Err(e) if e.contains("[rejected]") => {
                    eprintln!("external push rejected (the remote moved); rebasing and pushing again");
                    git(h, &["pull", "-q", "--rebase", "origin", "main"])
                }
                Err(e) => panic!("{e}"),
            };
        }
        panic!("the external push kept being rejected")
    }

    pub fn head(&self) -> String {
        git(&self.bare, &["rev-parse", "main"]).trim().to_string()
    }

    pub fn file(&self, path: &str) -> Option<String> {
        git_ok(&self.bare, &["show", &format!("main:{path}")])
    }

    pub fn blob(&self, path: &str) -> Option<String> {
        git_ok(&self.bare, &["rev-parse", &format!("main:{path}")]).map(|s| s.trim().to_string())
    }

    pub fn commit_count(&self) -> usize {
        git(&self.bare, &["rev-list", "--count", "main"]).trim().parse().unwrap()
    }

    /// Number of commits on the remote whose message carries `Recipe-Server-Op-Id: <op_id>`.
    pub fn commits_with_op(&self, op_id: &str) -> usize {
        let out = git(&self.bare, &["log", "--format=%H", "-F", &format!("--grep=Recipe-Server-Op-Id: {op_id}"), "main"]);
        out.lines().filter(|l| !l.trim().is_empty()).count()
    }
}

/// Connect (runs migrations), empty the index and index the remote from scratch.
pub async fn fresh_service(cfg: Config) -> AppService {
    let svc = AppService::connect(cfg).await.expect("connect + migrate");
    reset(&svc.pool).await;
    simmer::identity::clear_winner_cache();
    svc.init_repo().await.expect("initial clone + index");
    svc.as_caller(Caller::bearer())
}

pub fn cook(text: &str) -> RecipeInput {
    RecipeInput { cook: Some(text.to_string()), ..Default::default() }
}

pub fn with_rev(r: &str) -> WriteOptions {
    WriteOptions { idempotency_key: None, expected_revision: Some(r.into()) }
}

pub fn with_key(k: &str) -> WriteOptions {
    WriteOptions { idempotency_key: Some(k.into()), expected_revision: None }
}

pub fn with_key_rev(k: &str, r: &str) -> WriteOptions {
    WriteOptions { idempotency_key: Some(k.into()), expected_revision: Some(r.into()) }
}

/// Three real recipes (tests/fixtures).
pub fn real_recipes() -> Vec<(&'static str, &'static str)> {
    vec![
        ("garlic-pasta.cook", include_str!("fixtures/garlic-pasta.cook")),
        ("timer-test.cook", include_str!("fixtures/timer-test.cook")),
        ("countdown-test.cook", include_str!("fixtures/countdown-test.cook")),
    ]
}
