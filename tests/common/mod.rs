//! Shared fixture for the integration tests that write through the service: a throwaway bare
//! remote, a helper clone for "external" commits, the application clone and a service on
//! `TEST_DATABASE_URL` (tests skip when it is unset). Tests in one binary share the database,
//! so they hold [`DB_LOCK`] (the `fixture!` macro takes it).
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use simmer::config::Config;
use simmer::error::AppError;
use simmer::models::{BulkOptions, BulkResponse, Caller, RecipeInput, WriteOptions};
use simmer::service::AppService;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

pub mod oidc;
pub mod session;

pub static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_AUTHOR_NAME", "external")
        .env("GIT_AUTHOR_EMAIL", "external@example.invalid")
        .env("GIT_COMMITTER_NAME", "external")
        .env("GIT_COMMITTER_EMAIL", "external@example.invalid")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git must be installed");
    assert!(out.status.success(), "git {args:?} in {} failed: {}", dir.display(), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).to_string()
}

pub fn git_ok(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

pub struct Fx {
    pub tmp: TempDir,
    pub bare: PathBuf,
    pub clone: PathBuf,
    pub helper: PathBuf,
    pub cfg: Config,
    /// The service as the HTTP bearer principal.
    pub svc: AppService,
}

impl Fx {
    pub async fn new(files: &[(&str, &str)]) -> Option<Self> {
        Self::with(files, |_| {}).await
    }

    /// As [`Self::new`], with seed files of any content and a hook to adjust the configuration.
    pub async fn with<C: AsRef<[u8]>>(files: &[(&str, C)], tweak: impl FnOnce(&mut Config)) -> Option<Self> {
        let url = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty())?;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let bare = root.join("remote.git");
        let seed = root.join("seed");
        let helper = root.join("helper");
        let clone = root.join("app-clone");
        git(&root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
        git(&root, &["init", "-q", "-b", "main", seed.to_str().unwrap()]);
        std::fs::write(seed.join("README.md"), "test recipes\n").unwrap();
        for (p, c) in files {
            if let Some(parent) = seed.join(p).parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(seed.join(p), c).unwrap();
        }
        git(&seed, &["add", "-A"]);
        git(&seed, &["commit", "-q", "-m", "seed"]);
        git(&seed, &["push", "-q", bare.to_str().unwrap(), "main"]);
        git(&root, &["clone", "-q", bare.to_str().unwrap(), helper.to_str().unwrap()]);

        let mut cfg = Config::for_tests(&url);
        cfg.repo_url = format!("file://{}", bare.display());
        cfg.repo_dir = clone.clone();
        tweak(&mut cfg);
        let svc = AppService::connect(cfg.clone()).await.expect("connect + migrate test database");
        Self::wipe(&svc).await;
        simmer::identity::clear_winner_cache();
        svc.init_repo().await.expect("initial clone + index");
        let svc = svc.as_caller(Caller::bearer());
        Some(Self { tmp, bare, clone, helper, cfg, svc })
    }

    pub async fn wipe(svc: &AppService) {
        let tables =
            ["recipes", "ingredients", "cookware", "steps", "timers", "tags", "recipe_tags", "recipe_images", "image_files", "repo_state", "index_diagnostics", "operations", "search_words"];
        simmer::db::testing::truncate(&svc.pool, &tables, "RESTART IDENTITY CASCADE").await;
    }

    pub fn service_with(&self, cfg: Config) -> AppService {
        AppService::from_parts(self.svc.pool.clone(), cfg).as_caller(Caller::bearer())
    }

    pub fn with_dead_database(&self) -> AppService {
        let pool = simmer::db::testing::dead_pool(&self.svc.pool, std::time::Duration::from_millis(500));
        AppService::from_parts(pool, self.cfg.clone()).as_caller(Caller::bearer())
    }

    pub fn remote_head(&self) -> String {
        git(&self.bare, &["rev-parse", "main"]).trim().to_string()
    }

    pub fn commit_count(&self) -> usize {
        git(&self.bare, &["rev-list", "--count", "main"]).trim().parse().unwrap()
    }

    pub fn remote_file(&self, path: &str) -> Option<String> {
        git_ok(&self.bare, &["show", &format!("main:{path}")])
    }

    pub fn remote_blob(&self, path: &str) -> String {
        git(&self.bare, &["rev-parse", &format!("main:{path}")]).trim().to_string()
    }

    pub fn last_message(&self) -> String {
        git(&self.bare, &["log", "-1", "--format=%B", "main"])
    }

    pub fn last_trailers(&self) -> String {
        git(&self.bare, &["log", "-1", "--format=%(trailers:only,unfold)", "main"])
    }

    /// Commit (as `external`) whatever `f` does in the helper clone, and push it.
    pub fn external(&self, f: impl FnOnce(&Path), msg: &str) {
        git(&self.helper, &["pull", "-q", "--rebase", "origin", "main"]);
        f(&self.helper);
        git(&self.helper, &["add", "-A"]);
        git(&self.helper, &["commit", "-q", "-m", msg]);
        git(&self.helper, &["push", "-q", "origin", "HEAD:main"]);
    }

    /// Files changed by the remote's last commit.
    pub fn last_commit_files(&self) -> Vec<String> {
        let mut v: Vec<String> = git(&self.bare, &["show", "--name-only", "--format=", "main"]).lines().filter(|l| !l.is_empty()).map(str::to_string).collect();
        v.sort();
        v
    }

    /// Files changed by the remote's last commit, with their status letter (`A images/x.jpg`).
    pub fn last_commit_status(&self) -> Vec<String> {
        let mut v: Vec<String> =
            git(&self.bare, &["show", "--no-renames", "--name-status", "--format=", "main"]).lines().filter(|l| !l.trim().is_empty()).map(|l| l.replace('\t', " ")).collect();
        v.sort();
        v
    }

    pub fn commits_with_op(&self, op_id: &str) -> usize {
        git(&self.bare, &["log", "--format=%H", "-F", &format!("--grep=Recipe-Server-Op-Id: {op_id}"), "main"]).lines().count()
    }

    pub fn prepare_helper_commit(&self, files: &[(&str, Option<&str>)], msg: &str) {
        git(&self.helper, &["pull", "-q", "--rebase", "origin", "main"]);
        for (path, content) in files {
            let p = self.helper.join(path);
            match content {
                Some(c) => {
                    if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                        std::fs::remove_file(&p).unwrap();
                    }
                    if let Some(parent) = p.parent() {
                        std::fs::create_dir_all(parent).unwrap();
                    }
                    std::fs::write(p, c).unwrap()
                }
                None => std::fs::remove_file(p).unwrap(),
            }
        }
        git(&self.helper, &["add", "-A"]);
        git(&self.helper, &["commit", "-q", "-m", msg]);
    }

    pub fn external_commit(&self, files: &[(&str, Option<&str>)], msg: &str) -> String {
        self.prepare_helper_commit(files, msg);
        git(&self.helper, &["push", "-q", "origin", "HEAD:main"]);
        self.remote_head()
    }

    fn marker(&self) -> PathBuf {
        self.tmp.path().join("hook-fired")
    }

    pub fn hook_fired(&self) -> bool {
        self.marker().exists()
    }

    /// One-shot `reference-transaction` hook that runs `body` in transaction state `state`
    /// (`prepared`: refs not yet updated; `committed`: updated).
    fn install_hook(&self, state: &str, body: &str) {
        let hook = self.clone.join(".git/hooks/reference-transaction");
        std::fs::write(&hook, format!("#!/bin/sh\n[ \"$1\" = {state} ] || exit 0\n[ -e '{m}' ] && exit 0\n{body}\nexit 0\n", m = self.marker().display())).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// When the app creates its local commit (after its fetch and recomputation, before its
    /// push), push the helper's prepared commit to the remote first (one shot).
    pub fn arm_competing_push(&self) {
        self.install_hook("committed", &format!(
            "while read old new ref; do\n\
             if [ \"$ref\" = refs/heads/main ] && ! git merge-base --is-ancestor \"$new\" refs/remotes/origin/main 2>/dev/null; then\n\
             touch '{m}'\n\
             (unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX; git -C '{h}' push -q origin HEAD:main >/dev/null 2>&1)\n\
             fi\ndone",
            m = self.marker().display(),
            h = self.helper.display()
        ));
    }

    /// Where the fault injectors park the bare remote while it is "unreachable".
    fn moved(&self) -> PathBuf {
        self.tmp.path().join("remote.moved")
    }

    /// When the app creates its local commit, make the remote disappear: the push fails and
    /// the remote cannot be checked afterwards.
    pub fn arm_remote_vanishes_before_push(&self) {
        self.install_hook("committed", &format!(
            "while read old new ref; do\n\
             if [ \"$ref\" = refs/heads/main ] && ! git merge-base --is-ancestor \"$new\" refs/remotes/origin/main 2>/dev/null; then\n\
             touch '{m}'; mv '{b}' '{mv}'\n\
             fi\ndone",
            m = self.marker().display(),
            b = self.bare.display(),
            mv = self.moved().display()
        ));
    }

    /// When the app's push has landed (git is about to move the remote-tracking ref to our
    /// HEAD), make the remote disappear and kill the push process before the tracking ref
    /// moves: the push really landed, but the app sees a failed push, has no local evidence
    /// of success and cannot check the remote. (The hook also removes the ref lock file the
    /// killed process would leave behind; see the report on stale lock files.)
    pub fn arm_push_lands_then_remote_vanishes(&self) {
        self.install_hook("prepared", &format!(
            "while read old new ref; do\n\
             if [ \"$ref\" = refs/remotes/origin/main ] && [ \"$old\" != \"$new\" ] && [ \"$new\" = \"$(git rev-parse HEAD)\" ]; then\n\
             touch '{m}'; mv '{b}' '{mv}'; rm -f '{c}/.git/refs/remotes/origin/main.lock'; kill -9 $PPID\n\
             fi\ndone",
            m = self.marker().display(),
            b = self.bare.display(),
            mv = self.moved().display(),
            c = self.clone.display()
        ));
    }

    pub fn restore_remote(&self) {
        std::fs::rename(self.moved(), &self.bare).unwrap();
    }

    pub async fn indexed_head(&self) -> Option<String> {
        simmer::db::get_state(&self.svc.pool, "indexed_head").await.unwrap()
    }

    /// Make every write of the index marker fail until [`Self::heal_index`].
    pub async fn break_index(&self) {
        if self.svc.pool.is_sqlite() {
            // the same rule as two triggers (SQLite has no trigger functions and no INSERT OR UPDATE)
            self.heal_index().await;
            for event in ["INSERT", "UPDATE"] {
                let sql = format!(
                    "CREATE TRIGGER mutation_flow_fail_index_{} BEFORE {event} ON repo_state
                     WHEN NEW.key = 'indexed_head' AND EXISTS (SELECT 1 FROM repo_state WHERE key = 'mutation_flow_fail_index')
                     BEGIN SELECT RAISE(ABORT, 'injected index failure'); END",
                    event.to_lowercase()
                );
                simmer::db::testing::execute(&self.svc.pool, &sql, &[]).await;
            }
            simmer::db::testing::execute(&self.svc.pool, "INSERT INTO repo_state (key, value) VALUES ('mutation_flow_fail_index', 'on')", &[]).await;
            return;
        }
        for sql in [
            "CREATE OR REPLACE FUNCTION mutation_flow_fail_index() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
               IF EXISTS (SELECT 1 FROM repo_state WHERE key = 'mutation_flow_fail_index') THEN
                 RAISE EXCEPTION 'injected index failure';
               END IF;
               RETURN NEW;
             END $$",
            "DROP TRIGGER IF EXISTS mutation_flow_fail_index ON repo_state",
            "CREATE TRIGGER mutation_flow_fail_index BEFORE INSERT OR UPDATE ON repo_state FOR EACH ROW
             WHEN (NEW.key = 'indexed_head') EXECUTE FUNCTION mutation_flow_fail_index()",
            "INSERT INTO repo_state (key, value) VALUES ('mutation_flow_fail_index', 'on')",
        ] {
            simmer::db::testing::execute(&self.svc.pool, sql, &[]).await;
        }
    }

    pub async fn heal_index(&self) {
        let pool = &self.svc.pool;
        simmer::db::testing::execute(pool, "DELETE FROM repo_state WHERE key = 'mutation_flow_fail_index'", &[]).await;
        if pool.is_sqlite() {
            simmer::db::testing::execute(pool, "DROP TRIGGER IF EXISTS mutation_flow_fail_index_insert", &[]).await;
            simmer::db::testing::execute(pool, "DROP TRIGGER IF EXISTS mutation_flow_fail_index_update", &[]).await;
        } else {
            simmer::db::testing::execute(pool, "DROP TRIGGER IF EXISTS mutation_flow_fail_index ON repo_state", &[]).await;
        }
    }
    /// Make the remote refuse every push (a `pre-receive` hook) until [`Self::accept_pushes`].
    pub fn refuse_pushes(&self) {
        let hook = self.bare.join("hooks/pre-receive");
        std::fs::write(&hook, "#!/bin/sh\necho 'injected: pushes are refused' >&2\nexit 1\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    pub fn accept_pushes(&self) {
        let _ = std::fs::remove_file(self.bare.join("hooks/pre-receive"));
    }

    pub async fn truncate_operations(&self) {
        simmer::db::testing::truncate(&self.svc.pool, &["operations"], "").await;
    }

    /// Paths of the clone's work tree that differ from its HEAD (should be none after an op).
    pub fn dirty(&self) -> String {
        git(&self.clone, &["status", "--porcelain"])
    }
}

#[macro_export]
macro_rules! fixture {
    ($files:expr) => {{
        let guard = common::DB_LOCK.lock().await;
        match common::Fx::new($files).await {
            Some(f) => (guard, f),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

/// A whole-file request.
pub fn cook(text: &str) -> RecipeInput {
    RecipeInput { cook: Some(text.to_string()), ..Default::default() }
}

pub fn key(k: &str) -> WriteOptions {
    WriteOptions { idempotency_key: Some(k.into()), expected_revision: None }
}

pub fn rev(r: &str) -> WriteOptions {
    WriteOptions { idempotency_key: None, expected_revision: Some(r.into()) }
}

pub fn key_rev(k: &str, r: &str) -> WriteOptions {
    WriteOptions { idempotency_key: Some(k.into()), expected_revision: Some(r.into()) }
}

pub fn preview() -> BulkOptions {
    BulkOptions { preview: true, ..Default::default() }
}

pub fn with_token(token: &str) -> BulkOptions {
    BulkOptions { preview_token: Some(token.into()), ..Default::default() }
}

pub fn with_token_key(token: &str, key: &str) -> BulkOptions {
    BulkOptions { preview_token: Some(token.into()), idempotency_key: Some(key.into()), ..Default::default() }
}

pub fn as_preview<T: std::fmt::Debug>(r: BulkResponse<T>) -> simmer::models::BulkPreview {
    match r {
        BulkResponse::Preview(p) => p,
        BulkResponse::Done(d) => panic!("expected a preview, got {d:?}"),
    }
}

pub fn as_done<T>(r: BulkResponse<T>) -> T {
    match r {
        BulkResponse::Done(d) => d,
        BulkResponse::Preview(p) => panic!("expected an execution, got a preview {p:?}"),
    }
}

pub fn error_json(e: &AppError) -> Value {
    e.to_json()["error"].clone()
}

/// Paths listed under `key` (`changed`, `appeared`, `disappeared`) of a set conflict.
pub fn conflict_paths(e: &AppError, key: &str) -> Vec<String> {
    error_json(e)[key].as_array().unwrap_or(&vec![]).iter().map(|v| v["path"].as_str().unwrap_or_default().to_string()).collect()
}

/// The session [`http`] sends, set by [`app`].
static WEB_LOGIN: std::sync::Mutex<Option<session::Login>> = std::sync::Mutex::new(None);

/// The complete app (with the gate) for [`http`] and [`mcp`]: `http` then sends the session
/// of a logged-in user (`tester`), whose changes are attributed to `user:tester`. The
/// sessions are kept in memory, so the service's database is not asked about them.
pub fn app(svc: &AppService) -> axum::Router {
    let (svc, login) = session::offline(svc, session::USER, false);
    *WEB_LOGIN.lock().unwrap() = Some(login);
    simmer::routes::app(svc)
}

/// [`app`] with `tester` an administrator.
pub fn admin_app(svc: &AppService) -> axum::Router {
    let (svc, login) = session::offline(svc, session::USER, true);
    *WEB_LOGIN.lock().unwrap() = Some(login);
    simmer::routes::app(svc)
}

/// A JSON request as the logged-in user of [`app`] (anonymous on a router built otherwise).
pub async fn http(app: &axum::Router, method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    if let Some(login) = WEB_LOGIN.lock().unwrap().as_ref() {
        for (k, v) in login.headers() {
            b = b.header(k, v);
        }
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
    let resp = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// A request as the logged-in user of [`app`], answered with text.
pub async fn http_text(app: &axum::Router, method: &str, uri: &str) -> (StatusCode, String) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(login) = WEB_LOGIN.lock().unwrap().as_ref() {
        for (k, v) in login.headers() {
            b = b.header(k, v);
        }
    }
    let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Call an MCP tool through `/mcp`. Returns (is_error, structured content).
pub async fn mcp(app: &axum::Router, tool: &str, args: Value) -> (bool, Value) {
    let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": args } });
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .header("host", "localhost")
                .header("authorization", "Bearer test-token")
                .body(Body::from(req.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).to_string();
    assert!(status.is_success(), "MCP HTTP status {status}: {text}");
    let json_text = if text.trim_start().starts_with('{') {
        text.clone()
    } else {
        text.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim).find(|l| l.starts_with('{')).unwrap_or_default().to_string()
    };
    let v: Value = serde_json::from_str(&json_text).unwrap_or_else(|e| panic!("bad MCP response {text:?}: {e}"));
    let result = v.get("result").unwrap_or_else(|| panic!("no result: {v}"));
    (result["isError"].as_bool().unwrap_or(false), result["structuredContent"].clone())
}
