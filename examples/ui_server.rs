//! The real recipe server for the browser tests (tests/ui/real/*.test.cjs), and the
//! generator of the write-path fixtures the stub server replays
//! (tests/ui/fixtures/write-responses.json).
//!
//! It boots the real router (`routes::app`, with the auth gate) against `DATABASE_URL`
//! (the dev Postgres; its recipe tables are TRUNCATEd) and a throwaway bare repository in a
//! temp dir seeded with two recipes, listens on an ephemeral port on every interface and
//! prints `UI_SERVER_READY http://<address reachable from the docker host>:<port>`.
//!
//! Test-only routes under `/__test/` (not behind the gate, never part of the product):
//! * `POST /__test/login {"uid"}`: a real signed session cookie for `uid` (no LDAP), with
//!   the same body as `POST /api/login`;
//! * `POST /__test/external {"path", "content"|null, "message"}`: a commit pushed to the
//!   remote by someone else (as from Forgejo's editor);
//! * `POST /__test/arm {"kind"}`: inject a failure into the next writes:
//!   `busy` (every push of ours races a competing push, so the bounded retries run out:
//!   409 `remote_busy`), `decline` (the remote refuses pushes: 502 `not_saved`), `vanish`
//!   (the remote disappears when we commit: 502 `outcome_unknown`, then
//!   `GET /api/operations/{id}` answers `unknown` until `disarm`), `index` (indexing fails
//!   after the push: `saved_index_pending`);
//! * `POST /__test/disarm`: undo every injection (restore the remote, heal the index) and sync;
//! * `GET /__test/git/tree`: `{head, files}`, every file at the remote's `main`;
//! * `GET /__test/git/log`: `{commits: [{sha, subject, body, files: [{status, path}]}]}` of
//!   the remote's `main`, newest first;
//! * `GET /__test/git/show?path=<p>[&rev=<r>]`: a file's text at the remote's `main` (or `rev`), 404 if absent;
//! * `GET /__test/pending`: `{files}`, the names in the pending picture area;
//! * `POST /__test/shopping/conversion {"food_key", "from_unit", "to_unit", "factor"}`: a
//!   conversion the shopping lists know with source `ai` (a preview offers it as a suggestion);
//! * `POST /__test/page {"name", "content_type", "data" (base64)}` and `GET /__test/page/{name}`:
//!   a stand-in web page (and its picture) for URL drafts; drafts may fetch private addresses
//!   here (`DRAFT_URL_ALLOW_PRIVATE`), and `{origin}` in a page is replaced by the address it
//!   was requested at;
//! * `POST /__test/shutdown`.
//!
//! A picture service for "Create a picture with AI" (`--image-gen <model>`, optionally
//! `--image-gen-timeout <secs>`): the server is configured with
//! `IMAGE_GEN_BASE_URL=http://127.0.0.1:<port>/__imagestub/v1` and `IMAGE_GEN_MODEL=<model>`, so
//! its real image client calls this process. `POST /__imagestub/v1/images/generations` is a
//! relay: the request waits until the TEST answers it (the docker host's firewall stops the
//! container from calling a server the test starts on the host, so the test polls instead):
//! * `GET /__test/imagegen/next?wait_ms=<n>`: the next waiting request `{id, body}` (the JSON the
//!   image client sent), or 204 after `wait_ms` without one;
//! * `POST /__test/imagegen/reply {"id", "status", "json"|"text"}`: its answer (404 when the
//!   request is gone, e.g. the generation was cancelled and the client hung up);
//! * `GET /__test/imagegen/open`: `{ids}`, the requests still waiting for an answer whose caller
//!   is still connected.
//! Without `--image-gen` the feature is off (no `IMAGE_GEN_*`), as on an unconfigured server.
//!
//! `--shopping` switches shopping lists on (`[shopping] enabled`); without it they are off. The
//! shopping tables are emptied at every start either way. `--offline` (with `--shopping`) also
//! switches `[shopping] offline` on, so `GET /sw.js` is the real service worker. `--meal-plan`
//! switches the meal plan on (`[meal_plan] enabled`); its entries are emptied at every start.
//!
//! The text model is not reachable (`LLM_*` points at 127.0.0.1:1), so the template prompt is used.
//!
//! Usage: `DEV_DB=<db> dev/cargo.sh run -q --example ui_server [-- --image-gen sd-test]` (serve), or
//! `... --example ui_server -- --dump tests/ui/fixtures/write-responses.json` (write the
//! fixtures and exit).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use simmer::config::Config;
use simmer::models::SyncRequest;
use simmer::service::AppService;
use serde_json::{json, Value};
use tower::ServiceExt;

const PASTA: &str = "---\ntitle: Garlic Pasta\ndescription: Quick weeknight pasta.\nservings: 4-6 people\ntags: [quick, vegetarian]\ncategory: Dinner\nprep time: 10 minutes\ncook time: 15 minutes\nsource: Grandma\nx-origin: family notebook\n---\n\n== Sauce ==\n\nHeat @olive oil{2%tbsp} in a #large pan{}.\nAdd @garlic{3%cloves}(minced) and stir for ~{2%minutes}.\n\n> Don't burn the garlic.\n\n== Pasta ==\n\nBoil @spaghetti{200%g} in #pot for ~boil{10%minutes}, then add @salt{=1%tsp}.\n";
const BREAD: &str = ">> title: Bread\n>> servings: 2\n>> tags: baking\n\nMix @flour{500%g}, @water{350%ml}, @yeast{7%g} and @salt{10%g}.\n\nDust the counter with @flour{20%g} and knead for ~{10%minutes}.\n";

fn git(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_AUTHOR_NAME", "external")
        .env("GIT_AUTHOR_EMAIL", "external@example.invalid")
        .env("GIT_COMMITTER_NAME", "external")
        .env("GIT_COMMITTER_EMAIL", "external@example.invalid")
        .output()?;
    anyhow::ensure!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// One request of the server's image client waiting for the test's answer.
struct StubCall {
    id: u64,
    body: Value,
    answer: tokio::sync::oneshot::Sender<(u16, Result<Value, String>)>,
}

/// The relay between the image client and the test (see the module docs).
#[derive(Default)]
struct ImageRelay {
    seq: std::sync::atomic::AtomicU64,
    /// Requests not yet handed to the test.
    queue: std::sync::Mutex<std::collections::VecDeque<StubCall>>,
    /// Requests handed to the test, waiting for its reply.
    open: std::sync::Mutex<std::collections::HashMap<u64, tokio::sync::oneshot::Sender<(u16, Result<Value, String>)>>>,
    arrived: tokio::sync::Notify,
}

#[derive(Clone)]
struct Env {
    svc: AppService,
    relay: Arc<ImageRelay>,
    pages: Arc<std::sync::Mutex<std::collections::HashMap<String, (String, Vec<u8>)>>>,
    root: PathBuf,
    bare: PathBuf,
    moved: PathBuf,
    helper: PathBuf,
    clone: PathBuf,
    secret: String,
}

impl Env {
    fn hook(&self) -> PathBuf {
        self.clone.join(".git/hooks/reference-transaction")
    }
    fn marker(&self) -> PathBuf {
        self.root.join("hook-fired")
    }
    fn install_hook(&self, state: &str, body: &str, one_shot: bool) -> anyhow::Result<()> {
        let guard = if one_shot { format!("[ -e '{}' ] && exit 0\n", self.marker().display()) } else { String::new() };
        std::fs::write(self.hook(), format!("#!/bin/sh\n[ \"$1\" = {state} ] || exit 0\n{guard}{body}\nexit 0\n"))?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(self.hook(), std::fs::Permissions::from_mode(0o755))?;
        Ok(())
    }
    /// A local commit of ours (a new branch tip that the remote-tracking ref does not contain).
    fn on_our_commit(&self, action: &str) -> String {
        format!(
            "while read old new ref; do\n\
             if [ \"$ref\" = refs/heads/main ] && ! git merge-base --is-ancestor \"$new\" refs/remotes/origin/main 2>/dev/null; then\n\
             {action}\nfi\ndone"
        )
    }
    async fn arm(&self, kind: &str) -> anyhow::Result<()> {
        let _ = std::fs::remove_file(self.marker());
        match kind {
            "busy" => self.install_hook(
                "committed",
                &self.on_our_commit(&format!(
                    "(unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX; cd '{h}' && git pull -q --rebase origin main >/dev/null 2>&1; \
                     git -c user.name=external -c user.email=external@example.invalid commit -q --allow-empty -m 'competing edit' && git push -q origin HEAD:main >/dev/null 2>&1)",
                    h = self.helper.display()
                )),
                false,
            )?,
            "vanish" => self.install_hook(
                "committed",
                &self.on_our_commit(&format!("touch '{m}'; mv '{b}' '{mv}'", m = self.marker().display(), b = self.bare.display(), mv = self.moved.display())),
                true,
            )?,
            "decline" => {
                let hook = self.bare.join("hooks/pre-receive");
                std::fs::write(&hook, "#!/bin/sh\necho 'protected branch: pushes are not allowed right now' >&2\nexit 1\n")?;
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755))?;
            }
            "index" => {
                for sql in [
                    "CREATE OR REPLACE FUNCTION ui_server_fail_index() RETURNS trigger LANGUAGE plpgsql AS $$
                     BEGIN RAISE EXCEPTION 'injected index failure'; END $$",
                    "DROP TRIGGER IF EXISTS ui_server_fail_index ON repo_state",
                    "CREATE TRIGGER ui_server_fail_index BEFORE INSERT OR UPDATE ON repo_state FOR EACH ROW
                     WHEN (NEW.key = 'indexed_head') EXECUTE FUNCTION ui_server_fail_index()",
                ] {
                    simmer::db::testing::try_execute(&self.svc.pool, sql, &[]).await?;
                }
            }
            other => anyhow::bail!("unknown injection {other:?}"),
        }
        Ok(())
    }
    async fn disarm(&self) -> anyhow::Result<()> {
        let _ = std::fs::remove_file(self.hook());
        let _ = std::fs::remove_file(self.bare.join("hooks/pre-receive"));
        if self.moved.exists() && !self.bare.exists() {
            std::fs::rename(&self.moved, &self.bare)?;
        }
        simmer::db::testing::try_execute(&self.svc.pool, "DROP TRIGGER IF EXISTS ui_server_fail_index ON repo_state", &[]).await?;
        self.svc.sync(SyncRequest::default()).await?;
        Ok(())
    }
    fn external(&self, path: &str, content: Option<&str>, message: &str) -> anyhow::Result<()> {
        git(&self.helper, &["pull", "-q", "--rebase", "origin", "main"])?;
        let p = self.helper.join(path);
        match content {
            Some(c) => {
                if let Some(d) = p.parent() {
                    std::fs::create_dir_all(d)?;
                }
                std::fs::write(&p, c)?
            }
            None => std::fs::remove_file(&p)?,
        }
        git(&self.helper, &["add", "-A"])?;
        git(&self.helper, &["commit", "-q", "-m", message])?;
        git(&self.helper, &["push", "-q", "origin", "HEAD:main"])?;
        Ok(())
    }
    async fn session(&self, uid: &str) -> anyhow::Result<(String, String)> {
        let epochs = self.svc.auth.epochs.current(uid).await?;
        let sess = simmer::auth::new_session_with(uid, epochs, false);
        Ok((simmer::auth::encode(&self.secret, &sess), sess.csrf))
    }
}

fn fail(e: impl std::fmt::Display) -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "error": { "code": "test_harness", "message": e.to_string() } }))).into_response()
}

async fn t_login(State(env): State<Arc<Env>>, Json(b): Json<Value>) -> Response {
    let uid = b["uid"].as_str().unwrap_or("alice").to_string();
    match env.session(&uid).await {
        Ok((token, csrf)) => {
            let mut r = Json(json!({ "uid": uid, "csrf": csrf, "admin": false })).into_response();
            r.headers_mut().insert(header::SET_COOKIE, simmer::auth::session_set_cookie(&token, false).parse().unwrap());
            r
        }
        Err(e) => fail(e),
    }
}

/// A conversion the household has, as the AI model would have proposed it (source `ai`, not
/// confirmed): a preview then offers it as a `known` suggestion.
async fn t_shopping_conversion(State(env): State<Arc<Env>>, Json(b): Json<Value>) -> Response {
    let s = |k: &str| b[k].as_str().unwrap_or_default().to_string();
    let factor = b["factor"].as_f64().unwrap_or(1.0).to_string();
    let sql = "INSERT INTO user_state.shopping_food_conversion (food_key, from_unit, to_unit, factor, source) VALUES ($1, $2, $3, $4::double precision, 'ai')";
    match simmer::db::testing::try_execute(&env.svc.pool, sql, &[&s("food_key"), &s("from_unit"), &s("to_unit"), &factor]).await {
        Ok(_) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(anyhow::anyhow!("{e}")),
    }
}

/// Ends the process with status 0. A named fn, not `|| async { exit(0) }`: that block's output
/// is `!`, which axum takes as a response only from Rust 1.100 on (`Infallible` is `!` there).
async fn t_shutdown() {
    std::process::exit(0)
}

async fn t_external(State(env): State<Arc<Env>>, Json(b): Json<Value>) -> Response {
    let path = b["path"].as_str().unwrap_or_default();
    match env.external(path, b["content"].as_str(), b["message"].as_str().unwrap_or("external edit")) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(e),
    }
}

async fn t_arm(State(env): State<Arc<Env>>, Json(b): Json<Value>) -> Response {
    match env.arm(b["kind"].as_str().unwrap_or_default()).await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(e),
    }
}

async fn t_disarm(State(env): State<Arc<Env>>) -> Response {
    match env.disarm().await {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => fail(e),
    }
}

/// The remote's repository (it may have been moved away by `vanish`).
fn remote(env: &Env) -> PathBuf {
    if env.bare.exists() { env.bare.clone() } else { env.moved.clone() }
}

async fn t_git_tree(State(env): State<Arc<Env>>) -> Response {
    let r = remote(&env);
    let run = || -> anyhow::Result<Value> {
        let head = git(&r, &["rev-parse", "main"])?.trim().to_string();
        let files: Vec<String> = git(&r, &["ls-tree", "-r", "--name-only", "main"])?.lines().map(str::to_string).collect();
        Ok(json!({ "head": head, "files": files }))
    };
    match run() {
        Ok(v) => Json(v).into_response(),
        Err(e) => fail(e),
    }
}

async fn t_git_log(State(env): State<Arc<Env>>) -> Response {
    let r = remote(&env);
    let run = || -> anyhow::Result<Value> {
        let out = git(&r, &["log", "--format=%x1e%H%x1f%s%x1f%b%x1f", "--name-status", "--no-renames", "main"])?;
        let mut commits = vec![];
        for rec in out.split('\u{1e}').filter(|x| !x.trim().is_empty()) {
            let f: Vec<&str> = rec.splitn(4, '\u{1f}').collect();
            let files: Vec<Value> = f
                .get(3)
                .unwrap_or(&"")
                .lines()
                .filter_map(|l| l.split_once('\t'))
                .map(|(st, p)| json!({ "status": st.trim(), "path": p.trim() }))
                .collect();
            commits.push(json!({ "sha": f[0].trim(), "subject": f.get(1).unwrap_or(&""), "body": f.get(2).unwrap_or(&"").trim(), "files": files }));
        }
        Ok(json!({ "commits": commits }))
    };
    match run() {
        Ok(v) => Json(v).into_response(),
        Err(e) => fail(e),
    }
}

async fn t_git_show(State(env): State<Arc<Env>>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let r = remote(&env);
    let rev = q.get("rev").cloned().unwrap_or_else(|| "main".into());
    let path = q.get("path").cloned().unwrap_or_default();
    match git(&r, &["show", &format!("{rev}:{path}")]) {
        Ok(t) => t.into_response(),
        Err(e) => (StatusCode::NOT_FOUND, e.to_string()).into_response(),
    }
}

async fn t_pending(State(env): State<Arc<Env>>) -> Response {
    let mut files: Vec<String> = std::fs::read_dir(env.svc.cfg.pending_dir())
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    files.sort();
    Json(json!({ "files": files })).into_response()
}

async fn t_page_put(State(env): State<Arc<Env>>, Json(b): Json<Value>) -> Response {
    use base64::Engine;
    let name = b["name"].as_str().unwrap_or("page.html").to_string();
    let ct = b["content_type"].as_str().unwrap_or("text/html; charset=utf-8").to_string();
    let Ok(data) = base64::engine::general_purpose::STANDARD.decode(b["data"].as_str().unwrap_or_default()) else { return fail("bad base64") };
    env.pages.lock().unwrap().insert(name, (ct, data));
    Json(json!({ "ok": true })).into_response()
}

async fn t_page_get(State(env): State<Arc<Env>>, axum::extract::Path(name): axum::extract::Path<String>, headers: axum::http::HeaderMap) -> Response {
    let Some((ct, mut data)) = env.pages.lock().unwrap().get(&name).cloned() else { return StatusCode::NOT_FOUND.into_response() };
    if ct.starts_with("text/") {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("127.0.0.1");
        data = String::from_utf8_lossy(&data).replace("{origin}", &format!("http://{host}")).into_bytes();
    }
    ([(header::CONTENT_TYPE, ct)], data).into_response()
}

/// `POST /__imagestub/v1/images/generations`: hand the request to the test and wait for its answer.
async fn stub_generate(State(env): State<Arc<Env>>, Json(body): Json<Value>) -> Response {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let id = env.relay.seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    env.relay.queue.lock().unwrap().push_back(StubCall { id, body, answer: tx });
    env.relay.arrived.notify_one();
    match rx.await {
        Ok((status, Ok(v))) => (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), Json(v)).into_response(),
        Ok((status, Err(text))) => (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), [(header::CONTENT_TYPE, "text/plain")], text).into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn t_imagegen_next(State(env): State<Arc<Env>>, axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>) -> Response {
    let wait = std::time::Duration::from_millis(q.get("wait_ms").and_then(|v| v.parse().ok()).unwrap_or(1000).min(10_000));
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let notified = env.relay.arrived.notified();
        if let Some(c) = env.relay.queue.lock().unwrap().pop_front() {
            env.relay.open.lock().unwrap().insert(c.id, c.answer);
            return Json(json!({ "id": c.id, "body": c.body })).into_response();
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            return StatusCode::NO_CONTENT.into_response();
        }
    }
}

async fn t_imagegen_reply(State(env): State<Arc<Env>>, Json(b): Json<Value>) -> Response {
    let id = b["id"].as_u64().unwrap_or_default();
    let status = b["status"].as_u64().unwrap_or(200) as u16;
    let answer = match b.get("text").and_then(Value::as_str) {
        Some(t) => Err(t.to_string()),
        None => Ok(b.get("json").cloned().unwrap_or(Value::Null)),
    };
    let Some(tx) = env.relay.open.lock().unwrap().remove(&id) else { return (StatusCode::NOT_FOUND, Json(json!({ "gone": true }))).into_response() };
    match tx.send((status, answer)) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, Json(json!({ "gone": true }))).into_response(),
    }
}

async fn t_imagegen_open(State(env): State<Arc<Env>>) -> Response {
    let mut open = env.relay.open.lock().unwrap();
    open.retain(|_, tx| !tx.is_closed());
    let mut ids: Vec<u64> = open.keys().copied().collect();
    ids.sort();
    Json(json!({ "ids": ids })).into_response()
}

/// Settings from the command line: `--image-gen <model>` turns the picture service relay on.
struct Opts {
    image_gen: Option<(String, u64)>,
    /// `--shopping`: shopping lists on (`[shopping] enabled`).
    shopping: bool,
    /// `--offline`: the lists without a connection (`[shopping] offline`).
    offline: bool,
    /// `--meal-plan`: the meal plan on (`[meal_plan] enabled`).
    meal_plan: bool,
}

async fn setup(port: u16, opts: &Opts) -> anyhow::Result<(tempfile::TempDir, Env)> {
    let url = std::env::var("DATABASE_URL").or_else(|_| std::env::var("TEST_DATABASE_URL"))?;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().to_path_buf();
    let bare = root.join("remote.git");
    let seed = root.join("seed");
    let helper = root.join("helper");
    let clone = root.join("app-clone");
    git(&root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()])?;
    git(&root, &["init", "-q", "-b", "main", seed.to_str().unwrap()])?;
    std::fs::write(seed.join("garlic-pasta.cook"), PASTA)?;
    std::fs::write(seed.join("bread.cook"), BREAD)?;
    git(&seed, &["add", "-A"])?;
    git(&seed, &["commit", "-q", "-m", "seed"])?;
    git(&seed, &["push", "-q", bare.to_str().unwrap(), "main"])?;
    git(&root, &["clone", "-q", bare.to_str().unwrap(), helper.to_str().unwrap()])?;
    let mut cfg = Config::for_tests(&url);
    cfg.repo_url = format!("file://{}", bare.display());
    cfg.repo_dir = clone.clone();
    // URL drafts in the browser tests fetch a stand-in page from this server itself
    cfg.drafts.url_allow_private = true;
    cfg.shopping.enabled = opts.shopping;
    cfg.shopping.offline = opts.offline;
    cfg.meal_plan.enabled = opts.meal_plan;
    if let Some((model, timeout)) = &opts.image_gen {
        cfg.image_gen.base_url = Some(format!("http://127.0.0.1:{port}/__imagestub/v1"));
        cfg.image_gen.model = Some(model.clone());
        cfg.image_gen.timeout_secs = *timeout;
        cfg.image_gen.validate()?;
    }
    let secret = cfg.session_secret.clone().unwrap_or_default();
    let svc = AppService::connect(cfg).await?;
    anyhow::ensure!(!svc.pool.is_sqlite(), "this development server needs a Postgres DATABASE_URL (its failure injection is a Postgres trigger)");
    simmer::db::testing::try_execute(&svc.pool, "DROP TRIGGER IF EXISTS ui_server_fail_index ON repo_state", &[]).await?;
    let tables =
        ["recipes", "ingredients", "tags", "recipe_tags", "image_files", "repo_state", "index_diagnostics", "operations"];
    simmer::db::testing::truncate(&svc.pool, &tables, "RESTART IDENTITY CASCADE").await;
    // the shopping lists of an earlier run (made on first use: the store, its aisles, the default list)
    let shopping: Vec<String> = [
        "outbox", "outbox_cursor", "list_write", "item_history", "sync_link", "list_destination", "item_source", "item", "list_recipe", "list", "aisle",
        "store", "staple", "food_aisle", "food_conversion", "density_confirmed", "setting",
    ]
    .iter()
    .map(|n| format!("user_state.shopping_{n}"))
    .collect();
    simmer::db::testing::truncate(&svc.pool, &shopping.iter().map(String::as_str).collect::<Vec<_>>(), "CASCADE").await;
    // the meal plan of an earlier run (its counter row stays: the migration makes it once)
    simmer::db::testing::truncate(&svc.pool, &["user_state.meal_plan_entry", "user_state.shopping_list_plan_declined"], "CASCADE").await;
    svc.init_repo().await?;
    let env = Env { svc, relay: Default::default(), pages: Default::default(), moved: root.join("remote.moved"), root, bare, helper, clone, secret };
    Ok((tmp, env))
}

fn app(env: &Env) -> Router {
    let shared = Arc::new(env.clone());
    let test = Router::new()
        .route("/__test/login", post(t_login))
        .route("/__test/external", post(t_external))
        .route("/__test/arm", post(t_arm))
        .route("/__test/disarm", post(t_disarm))
        .route("/__test/git/tree", get(t_git_tree))
        .route("/__test/git/log", get(t_git_log))
        .route("/__test/git/show", get(t_git_show))
        .route("/__test/pending", get(t_pending))
        .route("/__test/page", post(t_page_put))
        .route("/__test/page/{name}", get(t_page_get))
        .route("/__test/imagegen/next", get(t_imagegen_next))
        .route("/__test/imagegen/reply", post(t_imagegen_reply))
        .route("/__test/imagegen/open", get(t_imagegen_open))
        .route("/__imagestub/v1/images/generations", post(stub_generate))
        .route("/__test/shopping/conversion", post(t_shopping_conversion))
        .route("/__test/shutdown", post(t_shutdown))
        .with_state(shared);
    simmer::routes::app(env.svc.clone()).merge(test)
}

/// The address of this container on the network it shares with the database (reachable
/// from the docker host), or 127.0.0.1 outside docker.
fn reachable_ip() -> String {
    let probe = std::net::UdpSocket::bind("0.0.0.0:0").and_then(|s| {
        s.connect("recipe-dev-pg:5432")?;
        s.local_addr()
    });
    match probe {
        Ok(a) if !a.ip().is_unspecified() => a.ip().to_string(),
        _ => "127.0.0.1".into(),
    }
}

// ----- fixture dump ----------------------------------------------------------------------------

async fn call(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)], body: Option<Value>) -> (u16, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app.clone().oneshot(b.body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty)).unwrap()).await.unwrap();
    let status = resp.status().as_u16();
    let bytes = axum::body::to_bytes(resp.into_body(), 64 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn dump(env: &Env, out: &Path) -> anyhow::Result<()> {
    let app = app(env);
    let (token, csrf) = env.session("alice").await?;
    let cookie = format!("{}={token}", simmer::auth::SESSION_COOKIE);
    let h = |extra: &[(&'static str, String)]| -> Vec<(&'static str, String)> {
        let mut v = vec![("cookie", cookie.clone()), ("x-csrf-token", csrf.clone())];
        v.extend(extra.iter().cloned());
        v
    };
    async fn go(app: &Router, m: &str, u: &str, h: Vec<(&'static str, String)>, b: Option<Value>) -> Value {
        let hh: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let (s, v) = call(app, m, u, &hh, b).await;
        json!({ "status": s, "body": v })
    }
    let mut d = serde_json::Map::new();
    let toast = json!({ "title": "Toast", "body": "Toast @bread{2%slices}.\n", "tags": ["quick"] });
    d.insert("create_saved".into(), go(&app, "POST", "/api/recipes", h(&[("idempotency-key", "k-dump-create".into())]), Some(toast.clone())).await);
    d.insert("create_replayed".into(), go(&app, "POST", "/api/recipes", h(&[("idempotency-key", "k-dump-create".into())]), Some(toast.clone())).await);
    d.insert("create_key_reused".into(), go(&app, "POST", "/api/recipes", h(&[("idempotency-key", "k-dump-create".into())]), Some(json!({ "title": "Other", "body": "X.\n" }))).await);
    d.insert("create_already_exists".into(), go(&app, "POST", "/api/recipes", h(&[]), Some(toast.clone())).await);
    let pasta = simmer::db::get_stored(&env.svc.pool, &simmer::db::resolve(&env.svc.pool, "garlic-pasta").await?).await?;
    let new_text = PASTA.replace("200%g", "250%g");
    d.insert("update_revision_required".into(), go(&app, "PUT", "/api/recipes/garlic-pasta", h(&[]), Some(json!({ "cook": new_text }))).await);
    // saved, so that the next request names a revision that is no longer current
    go(&app, "PUT", "/api/recipes/garlic-pasta", h(&[("if-match", format!("\"{}\"", pasta.blob_sha))]), Some(json!({ "cook": new_text, "expected_revision": pasta.blob_sha }))).await;
    d.insert(
        "update_revision_mismatch".into(),
        go(&app, "PUT", "/api/recipes/garlic-pasta", h(&[]), Some(json!({ "cook": PASTA, "expected_revision": pasta.blob_sha }))).await,
    );
    let toast_rev = d["create_saved"]["body"]["revision"].as_str().unwrap_or_default().to_string();
    d.insert("create_nul_refused".into(), go(&app, "POST", "/api/recipes", h(&[]), Some(json!({ "cook": "---\ntitle: Nul\n---\nA \u{0} b.\n" }))).await);
    env.arm("busy").await?;
    d.insert("update_remote_busy".into(), go(&app, "PUT", "/api/recipes/toast", h(&[("idempotency-key", "k-dump-busy".into())]), Some(json!({ "cook": "---\ntitle: Toast\n---\nToast it.\n", "expected_revision": toast_rev }))).await);
    env.disarm().await?;
    let toast_rev = simmer::db::get_stored(&env.svc.pool, &simmer::db::resolve(&env.svc.pool, "toast").await?).await?.blob_sha;
    env.arm("decline").await?;
    d.insert("update_not_saved".into(), go(&app, "PUT", "/api/recipes/toast", h(&[("idempotency-key", "k-dump-declined".into())]), Some(json!({ "cook": "---\ntitle: Toast\n---\nToast it.\n", "expected_revision": toast_rev }))).await);
    d.insert("operation_not_saved".into(), go(&app, "GET", "/api/operations/k-dump-declined", vec![], None).await);
    env.disarm().await?;
    env.arm("vanish").await?;
    d.insert("update_outcome_unknown".into(), go(&app, "PUT", "/api/recipes/toast", h(&[("idempotency-key", "k-dump-unknown".into())]), Some(json!({ "cook": "---\ntitle: Toast\n---\nToast it well.\n", "expected_revision": toast_rev }))).await);
    d.insert("operation_unknown".into(), go(&app, "GET", "/api/operations/k-dump-unknown", vec![], None).await);
    env.disarm().await?;
    env.arm("index").await?;
    go(&app, "POST", "/api/recipes", h(&[("idempotency-key", "k-dump-pending".into())]), Some(json!({ "title": "Jam", "body": "Boil @fruit{1%kg}.\n" }))).await;
    env.disarm().await?;
    d.insert("operation_saved_indexed".into(), go(&app, "GET", "/api/operations/k-dump-pending", vec![], None).await);
    // the generated values (sha, ids, times) differ on every run; the shapes are what matter
    let text = serde_json::to_string_pretty(&Value::Object(d))?;
    std::fs::write(out, text + "\n")?;
    eprintln!("wrote {}", out.display());
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".into())).with_writer(std::io::stderr).init();
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned());
    let opts = Opts {
        image_gen: arg("--image-gen").map(|m| (m, arg("--image-gen-timeout").and_then(|t| t.parse().ok()).unwrap_or(120))),
        shopping: args.iter().any(|a| a == "--shopping"),
        offline: args.iter().any(|a| a == "--offline"),
        meal_plan: args.iter().any(|a| a == "--meal-plan"),
    };
    let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await?;
    let port = listener.local_addr()?.port();
    let (_tmp, env) = setup(port, &opts).await?;
    if let Some(i) = args.iter().position(|a| a == "--dump") {
        let out = PathBuf::from(args.get(i + 1).cloned().unwrap_or_else(|| "tests/ui/fixtures/write-responses.json".into()));
        return dump(&env, &out).await;
    }
    println!("UI_SERVER_READY http://{}:{port}", reachable_ip());
    use std::io::Write;
    std::io::stdout().flush()?;
    axum::serve(listener, app(&env).into_make_service_with_connect_info::<SocketAddr>()).await?;
    Ok(())
}
