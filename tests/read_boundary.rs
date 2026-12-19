//! Repository read/index boundary and command-line safety: index poisoning, symlinks
//! and other non-regular entries, and options smuggled into git commands. Needs `TEST_DATABASE_URL` (skips cleanly without it) and
//! the `git` CLI. Every test uses throwaway bare repositories in a temp dir as the remote.
//! Some tests spawn the real `simmer` binary (`CARGO_BIN_EXE_simmer`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use simmer::config::Config;
use simmer::db;
use simmer::models::{ListQuery, RecipeInput, StepInput};
use simmer::routes;
use simmer::service::AppService;
use serde_json::{json, Value};
use simmer::db::Pool;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tower::ServiceExt;

/// The tests share one database, so they run one at a time.
static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const GOOD: &str = ">> title: Good\n\nBoil @pasta{200%g} for ~{10%minutes}.\n";
const SECRET: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nPRIVATE KEY MATERIAL\n";
const BIN: &str = env!("CARGO_BIN_EXE_simmer");

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Env {
    tmp: tempfile::TempDir,
    remote: PathBuf,
    work: PathBuf,
    url: String,
    cfg: Config,
    svc: AppService,
    pool: Pool,
}

impl Env {
    fn push(&self, msg: &str) -> String {
        git(&self.work, &["add", "-A"]);
        git(&self.work, &["commit", "-q", "-m", msg]);
        git(&self.work, &["push", "-q", "origin", "HEAD:main"]);
        git(&self.work, &["rev-parse", "HEAD"])
    }

    fn write(&self, path: &str, content: &[u8]) {
        let p = self.work.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    fn clone_dir(&self) -> &Path {
        &self.cfg.repo_dir
    }

    /// Environment for the real binary, pointing at this test's remote, clone and database.
    fn bin(&self, args: &[&str]) -> tokio::process::Command {
        let mut c = tokio::process::Command::new(BIN);
        c.args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", self.tmp.path())
            .env("DATABASE_URL", &self.url)
            .env("REPO_URL", self.remote.to_string_lossy().to_string())
            .env("REPO_DIR", self.clone_dir())
            .env("REPO_BRANCH", "main")
            .env("IMPORT_ROOTS", self.tmp.path())
            .env("RUST_LOG", "warn")
            .kill_on_drop(true);
        c
    }

    async fn paths(&self) -> Vec<String> {
        let l = self.svc.list_recipes(ListQuery { limit: Some(200), ..Default::default() }).await.unwrap();
        l.recipes.into_iter().map(|r| r.path).collect()
    }
}

async fn setup_with(initial: &[(&str, &[u8])], tweak: impl FnOnce(&mut Config)) -> Option<Env> {
    let url = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.is_empty())?;
    let pool = db::connect(&url).await.expect("connect to TEST_DATABASE_URL");
    db::migrate(&pool).await.expect("migrate");
    db::testing::truncate(&pool, &["recipes", "tags", "repo_state", "index_diagnostics"], "CASCADE").await;

    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("remote.git");
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    git(tmp.path(), &["clone", "-q", remote.to_str().unwrap(), work.to_str().unwrap()]);
    git(&work, &["checkout", "-q", "-B", "main"]);
    for (path, content) in initial {
        let p = work.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    std::fs::write(work.join("README.md"), "recipes\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "initial"]);
    git(&work, &["push", "-q", "origin", "HEAD:main"]);

    let mut cfg = Config::for_tests(&url);
    cfg.repo_url = remote.to_string_lossy().to_string();
    cfg.repo_dir = tmp.path().join("clone");
    tweak(&mut cfg);
    let svc = AppService::from_parts(pool.clone(), cfg.clone());
    Some(Env { tmp, remote, work, url, cfg, svc, pool })
}

macro_rules! env_or_skip {
    ($initial:expr) => {
        env_or_skip!($initial, |_| {})
    };
    ($initial:expr, $tweak:expr) => {
        match setup_with($initial, $tweak).await {
            Some(e) => e,
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    };
}

/// GET through the complete app (auth layer included) with no credentials.
async fn get_open(svc: &AppService, uri: &str) -> (StatusCode, Vec<u8>) {
    let app = routes::app(svc.clone());
    let mut req = Request::builder().method("GET").uri(uri).body(Body::empty()).unwrap();
    req.extensions_mut().insert(ConnectInfo("192.168.1.20:50000".parse::<std::net::SocketAddr>().unwrap()));
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    (status, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

fn recipe(title: &str) -> RecipeInput {
    RecipeInput { title: Some(title.into()), steps: vec![StepInput::Text("Stir @salt{1%pinch}.".into())], ..Default::default() }
}

// ----- symlinks and other non-regular entries --------------------------------------------

#[cfg(unix)]
#[tokio::test]
async fn committed_symlink_to_a_secret_is_never_indexed_or_served() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("good.cook", GOOD.as_bytes())]);
    // the scenario: a file outside the repository that the service user can read
    let secret = env.tmp.path().join("id_ed25519_forgejo");
    std::fs::write(&secret, SECRET).unwrap();
    std::os::unix::fs::symlink(&secret, env.work.join("leak.cook")).unwrap();
    let head = env.push("add symlink");

    let rep = env.svc.init_repo().await.expect("a symlink must not fail the sync");
    assert_eq!(rep.new_head, head);
    assert_eq!(env.paths().await, vec!["good.cook"], "the symlink must not be indexed");

    // open HTTP reads: not found, and not in either export format
    for uri in ["/api/recipes/leak", "/api/recipes/leak.cook", "/api/recipes/leak/cook"] {
        let (st, body) = get_open(&env.svc, uri).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{uri}");
        assert!(!contains(&body, "PRIVATE KEY"), "{uri}");
    }
    let (st, body) = get_open(&env.svc, "/api/export?format=json").await;
    assert_eq!(st, StatusCode::OK);
    assert!(!contains(&body, "PRIVATE KEY") && !contains(&body, "leak.cook"));
    assert!(contains(&body, "good.cook"));
    let (st, zip_bytes) = get_open(&env.svc, "/api/export").await;
    assert_eq!(st, StatusCode::OK);
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).unwrap();
    let names: Vec<String> = (0..zip.len()).map(|i| zip.by_index(i).unwrap().name().unwrap().to_string()).collect();
    assert_eq!(names, vec!["good.cook"]);
    let (_, search) = get_open(&env.svc, "/api/recipes?q=PRIVATE").await;
    assert!(!contains(&search, "leak"));

    // the diagnostic says what it is and where to find it
    let d = db::list_diagnostics(&env.pool).await.unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].path, "leak.cook");
    assert_eq!(d[0].class, "not_regular_file");
    assert_eq!(d[0].severity, "error");
    assert!(d[0].message.contains("not a regular file") && d[0].message.contains("symbolic link"), "{}", d[0].message);
    assert_eq!(d[0].blob_sha, git(&env.work, &["rev-parse", "HEAD:leak.cook"]));
    assert_eq!(d[0].file_commit.as_deref(), Some(head.as_str()));
    assert_eq!(d[0].commit_sha.as_deref(), Some(head.as_str()));
    assert!(!d[0].has_stale_row);

    // Git-object reads refuse the entry; the listing tells regular files from symlinks
    let repo = env.svc.git.lock().await.unwrap();
    let tree = repo.ls_tree_cook("HEAD").await.unwrap();
    assert!(tree.contains_key("good.cook") && !tree.contains_key("leak.cook"));
    let all = repo.ls_tree_entries("HEAD").await.unwrap();
    assert_eq!(all["leak.cook"].mode, "120000");
    assert!(!all["leak.cook"].is_regular_file() && all["good.cook"].is_regular_file());
    assert!(repo.read_file("leak.cook").await.is_err());
    assert!(repo.read_file_at("HEAD", "leak.cook").await.is_err());
    assert_eq!(repo.read_file("good.cook").await.unwrap().as_deref(), Some(GOOD));
}

#[cfg(unix)]
#[tokio::test]
async fn writes_refuse_symlinked_directories_and_symlinked_targets() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("good.cook", GOOD.as_bytes())]);
    let outside = env.tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let secret = env.tmp.path().join("secret.txt");
    std::fs::write(&secret, SECRET).unwrap();
    std::os::unix::fs::symlink(&outside, env.work.join("desserts")).unwrap();
    std::os::unix::fs::symlink(&secret, env.work.join("leak.cook")).unwrap();
    env.push("symlinked dir and file");
    env.svc.init_repo().await.unwrap();

    {
        let repo = env.svc.git.lock().await.unwrap();
        let e = repo.write_file("desserts/cake.cook", "Bake.\n").await.unwrap_err();
        assert!(e.to_string().contains("symbolic link"), "{e}");
        assert!(!outside.join("cake.cook").exists(), "nothing may be written outside the clone");
        let e = repo.write_file("leak.cook", "overwrite\n").await.unwrap_err();
        assert!(e.to_string().contains("symbolic link"), "{e}");
        assert!(repo.remove_file("leak.cook").await.is_err());
        assert!(repo.remove_file("desserts/x.cook").await.is_err());
        assert_eq!(std::fs::read_to_string(&secret).unwrap(), SECRET, "the symlink target is untouched");
        assert!(std::fs::symlink_metadata(env.clone_dir().join("leak.cook")).unwrap().file_type().is_symlink());
        // ordinary writes still work, including new subdirectories
        repo.write_file("mains/stew.cook", "Simmer.\n").await.unwrap();
        repo.remove_file("mains/stew.cook").await.unwrap();
        repo.remove_file("does/not/exist.cook").await.unwrap();
    }

    // through the service: creating a recipe whose path is the symlink is refused
    let mut input = recipe("Leak");
    input.slug = Some("leak".into());
    assert!(env.svc.create_recipe(input).await.is_err());
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), SECRET);
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
}

// ----- index poisoning -------------------------------------------------------------------

/// `n` bytes of pseudo-random lowercase letters (incompressible enough to defeat TOAST).
fn noise(n: usize, seed: u64) -> String {
    let mut x = seed;
    (0..n)
        .map(|_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (b'a' + ((x >> 33) % 26) as u8) as char
        })
        .collect()
}

/// About `bytes` of distinct words.
fn distinct_words(bytes: usize) -> String {
    let mut s = String::with_capacity(bytes + 16);
    let mut i: u64 = 0;
    while s.len() < bytes {
        let mut w = String::from("q");
        let mut n = i;
        loop {
            w.push((b'a' + (n % 26) as u8) as char);
            n /= 26;
            if n == 0 {
                break;
            }
        }
        s.push_str(&w);
        s.push(' ');
        i += 1;
    }
    s
}

#[tokio::test]
async fn every_per_file_failure_class_becomes_a_diagnostic_and_blocks_nothing() {
    let _g = DB_LOCK.lock().await;
    let big_search = format!(">> title: Encyclopedia\n\nMix @flour{{1%cup}} {}.\n", distinct_words(1_500_000));
    let huge_tag = format!(">> title: Tagged\n>> tags: {}\n\nStir.\n", noise(40_000, 7));
    let oversize = format!(">> title: Oversize\n\n{}\n", "Stir well. ".repeat(250_000));
    let overflow = ">> title: Overflow\n>> prep time: 99999999999:00\n>> cook time: 3000000000 minutes\n\nWait ~{99999999999999%hours} then ~{99999999999999%hours}.\n";
    let env = env_or_skip!(&[], |c: &mut Config| c.security.index_max_file_bytes = 2_000_000);
    env.write("good.cook", GOOD.as_bytes());
    env.write("latin1.cook", b">> title: Cr\xe8me\n\nWhisk.\n");
    env.write("nul.cook", b">> title: Nul\n\nMix\0.\n");
    env.write("big-search.cook", big_search.as_bytes());
    env.write("huge-tag.cook", huge_tag.as_bytes());
    env.write("oversize.cook", oversize.as_bytes());
    env.write(".hidden/secret.cook", GOOD.as_bytes());
    env.write("desserts/.draft.cook", GOOD.as_bytes());
    env.write("overflow.cook", overflow.as_bytes());
    let head = env.push("one of everything");

    let rep = env.svc.init_repo().await.expect("per-file failures must not fail the sync");
    assert_eq!(rep.new_head, head);
    assert_eq!(db::get_state(&env.pool, "indexed_head").await.unwrap().as_deref(), Some(head.as_str()), "the marker advances");
    // Two of the failures are limits of Postgres: an index row has a maximum size (the huge
    // tag) and so has a tsvector (the long search text). SQLite has neither limit, so there
    // both files are indexed in full, without a diagnostic.
    let sqlite = env.pool.is_sqlite();
    if sqlite {
        assert_eq!(env.paths().await, vec!["big-search.cook", "good.cook", "overflow.cook", "huge-tag.cook"], "{rep:?}");
    } else {
        assert_eq!(env.paths().await, vec!["big-search.cook", "good.cook", "overflow.cook"], "{rep:?}");
    }

    let d = db::list_diagnostics(&env.pool).await.unwrap();
    let got: Vec<(&str, &str, &str)> = d.iter().map(|d| (d.path.as_str(), d.class.as_str(), d.severity.as_str())).collect();
    let mut expected = vec![
        (".hidden/secret.cook", "rejected_path", "error"),
        ("desserts/.draft.cook", "rejected_path", "error"),
        ("huge-tag.cook", "database", "error"),
        ("latin1.cook", "invalid_utf8", "error"),
        ("nul.cook", "nul_byte", "error"),
        ("oversize.cook", "too_large", "error"),
        ("big-search.cook", "search_truncated", "warning"),
    ];
    if sqlite {
        expected.retain(|(path, _, _)| !matches!(*path, "huge-tag.cook" | "big-search.cook"));
    }
    assert_eq!(got, expected);
    for x in &d {
        assert_eq!(x.blob_sha, git(&env.work, &["rev-parse", &format!("HEAD:{}", x.path)]), "{}", x.path);
        assert_eq!(x.file_commit.as_deref(), Some(head.as_str()));
        assert!(!x.message.is_empty());
    }
    assert!(d.iter().find(|x| x.class == "too_large").unwrap().message.contains("INDEX_MAX_FILE_BYTES"));
    // Postgres' text ("index row ...") is logged under an error id, not shown
    // (tests/sqlite_backend.rs checks the same for a file SQLite rejects)
    if !sqlite {
        let db_msg = &d.iter().find(|x| x.class == "database").unwrap().message;
        assert!(db_msg.contains("the index rejected this file") && db_msg.contains("error id") && !db_msg.contains("index row"), "{d:?}");
    }

    // the truncated recipe is served in full and searchable by its early words
    let r = env.svc.get_recipe("big-search").await.unwrap();
    assert_eq!(r.cook_source, big_search);
    let hits = env.svc.list_recipes(ListQuery { q: Some("qa".into()), ..Default::default() }).await.unwrap();
    assert!(hits.recipes.iter().any(|h| h.path == "big-search.cook"));

    // numeric overflow saturates
    let o = env.svc.get_recipe("overflow").await.unwrap();
    assert_eq!(o.summary.prep_minutes, Some(i32::MAX));
    assert_eq!(o.summary.cook_minutes, Some(i32::MAX));
    assert_eq!(o.summary.total_minutes, Some(i32::MAX));
    // the step's timers (beyond any i32) are read from the stored body, not cut to an i32
    let secs: Vec<Option<u64>> = o.steps.iter().map(|s| s.timer_seconds).collect();
    assert!(matches!(secs.as_slice(), [Some(s)] if *s > i32::MAX as u64), "{secs:?}");

    // later writes and later syncs work
    let m = env.svc.create_recipe(recipe("After Poison")).await.expect("writes are not blocked");
    assert!(m.changed && m.recipe.is_some());
    git(&env.work, &["pull", "-q", "--ff-only", "origin", "main"]);
    env.write("later.cook", b">> title: Later\n\nFry.\n");
    let later_head = env.push("later");
    let rep = env.svc.sync_inner(false, "test").await.unwrap();
    assert_eq!((rep.added, rep.failed), (1, 0), "{rep:?}");
    assert_eq!(rep.new_head, later_head);
    // a full forced reindex records the same set (warnings kept, nothing new)
    env.svc.sync_inner(true, "test").await.unwrap();
    assert_eq!(db::list_diagnostics(&env.pool).await.unwrap().len(), if sqlite { 5 } else { 7 });

    // fixing the files clears their diagnostics
    std::fs::remove_dir_all(env.work.join(".hidden")).unwrap();
    env.write("nul.cook", b">> title: Nul\n\nMix.\n");
    env.write("latin1.cook", ">> title: Crème\n\nWhisk.\n".as_bytes());
    env.push("fix");
    env.svc.sync_inner(false, "test").await.unwrap();
    let left: Vec<String> = db::list_diagnostics(&env.pool).await.unwrap().into_iter().map(|d| d.path).collect();
    if sqlite {
        assert_eq!(left, vec!["desserts/.draft.cook", "oversize.cook"]);
    } else {
        assert_eq!(left, vec!["desserts/.draft.cook", "huge-tag.cook", "oversize.cook", "big-search.cook"]);
    }
}

// ----- migrations -------------------------------------------------------------------------

#[tokio::test]
async fn concurrent_migrations_and_a_newer_schema_is_refused_clearly() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("good.cook", GOOD.as_bytes())]);

    // concurrent runs serialise (Postgres: sqlx's advisory lock; SQLite: one write transaction);
    // on a fresh database if we may create one
    let fresh = db::testing::TempDatabase::create(&env.url, &format!("rb_migrate_{}", std::process::id())).await;
    let target = fresh.as_ref().map(|f| f.url.clone()).unwrap_or_else(|| env.url.clone());
    {
        let (p1, p2, p3) = (db::connect(&target).await.unwrap(), db::connect(&target).await.unwrap(), db::connect(&target).await.unwrap());
        let (a, b, c) = tokio::join!(db::migrate(&p1), db::migrate(&p2), db::migrate(&p3));
        a.unwrap();
        b.unwrap();
        c.unwrap();
        let n = db::testing::int(&p1, "SELECT count(*) FROM _sqlx_migrations", &[]).await;
        assert_eq!(n, db::latest_known_migration_of(&p1));
        p1.close().await;
        p2.close().await;
        p3.close().await;
    }
    match fresh {
        Some(f) => f.remove().await,
        None => eprintln!("cannot CREATE DATABASE; concurrent migrations checked on the existing database only"),
    }

    // a migration this binary does not know: library and CLI paths refuse with a clear message
    let future = env.pool.pick(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (99990001, 'from the future', true, '\\x00', 0)",
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (99990001, 'from the future', true, x'00', 0)",
    );
    db::testing::execute(&env.pool, future, &[]).await;
    let lib = db::migrate(&env.pool).await;
    let out = env.bin(&["sync"]).output().await.unwrap();
    let stdio = env.bin(&["mcp-stdio"]).stdin(Stdio::null()).output().await.unwrap();
    db::testing::execute(&env.pool, "DELETE FROM _sqlx_migrations WHERE version = 99990001", &[]).await;
    let msg = lib.unwrap_err().to_string();
    assert!(msg.contains("newer than this simmer binary"), "{msg}");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("newer than this simmer binary"), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!stdio.status.success());
    assert!(String::from_utf8_lossy(&stdio.stderr).contains("newer than this simmer binary"));
    assert!(!env.clone_dir().exists(), "a refused start must not touch the clone");
}

// ----- command-line entry points ----------------------------------------------------------

#[tokio::test]
async fn export_dir_reads_the_index_and_never_touches_or_waits_for_the_clone() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("good.cook", GOOD.as_bytes()), ("sub/two.cook", b">> title: Two\n\nFry.\n")]);
    env.svc.init_repo().await.unwrap();
    // simulate another process mid-write: lock held, an uncommitted file and a local commit
    let repo = env.svc.git.lock().await.unwrap();
    repo.write_file("local.cook", "Local.\n").await.unwrap();
    let local = repo.commit("Add recipe: Local", None, None).await.unwrap().unwrap();
    repo.write_file("pending.cook", "Pending.\n").await.unwrap();

    let out_dir = env.tmp.path().join("export");
    let out = tokio::time::timeout(Duration::from_secs(60), env.bin(&["export-dir", out_dir.to_str().unwrap()]).output())
        .await
        .expect("export-dir must not wait for the repository lock")
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::read_to_string(out_dir.join("good.cook")).unwrap(), GOOD);
    assert!(out_dir.join("sub/two.cook").exists());
    assert!(!out_dir.join("local.cook").exists(), "export comes from the index");
    // the clone is exactly as the writer left it
    assert_eq!(repo.head().await.unwrap(), local);
    assert_eq!(std::fs::read_to_string(env.clone_dir().join("pending.cook")).unwrap(), "Pending.\n");
    drop(repo);

    // a symlink planted in the export target is not written through
    let out2 = env.tmp.path().join("export2");
    std::fs::create_dir_all(&out2).unwrap();
    let elsewhere = env.tmp.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&elsewhere, out2.join("sub")).unwrap();
    let out = env.bin(&["export-dir", out2.to_str().unwrap()]).output().await.unwrap();
    assert!(!out.status.success());
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[tokio::test]
async fn cli_sync_waits_for_an_in_flight_write_and_does_not_wipe_it() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("good.cook", GOOD.as_bytes())]);
    env.svc.init_repo().await.unwrap();

    let repo = env.svc.git.lock().await.unwrap();
    repo.write_file("inflight.cook", ">> title: In Flight\n\nStir.\n").await.unwrap();
    let mut child = env.bin(&["sync"]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(child.try_wait().unwrap().is_none(), "sync must wait for the repository lock");
    assert!(env.clone_dir().join("inflight.cook").exists(), "the in-flight file must not be wiped");
    let c = repo.commit_and_push("Add recipe: In Flight", None, None).await.unwrap().unwrap();
    drop(repo);

    let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output()).await.unwrap().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let rep: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rep["new_head"], json!(c));
    assert_eq!(git(&env.remote, &["rev-parse", "main"]), c);
    assert!(env.paths().await.contains(&"inflight.cook".to_string()));
}

/// Minimal MCP client over the binary's stdio.
struct Stdio2 {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
}

impl Stdio2 {
    async fn start(env: &Env) -> Self {
        let mut child = env.bin(&["mcp-stdio"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut s = Self { child, stdin, lines };
        let init = s
            .call(1, "initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "read-boundary-test", "version": "1"}}))
            .await;
        assert!(init.get("result").is_some(), "{init}");
        s.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).await;
        s
    }

    async fn send(&mut self, v: Value) {
        self.stdin.write_all(format!("{v}\n").as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await;
        loop {
            let line = tokio::time::timeout(Duration::from_secs(120), self.lines.next_line()).await.expect("MCP reply").unwrap().expect("stdout open");
            let v: Value = match serde_json::from_str(&line) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if v.get("id") == Some(&json!(id)) {
                return v;
            }
        }
    }
}

#[tokio::test]
async fn two_mcp_stdio_processes_write_concurrently_without_losing_or_mixing_commits() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("good.cook", GOOD.as_bytes())]);
    let before = git(&env.remote, &["rev-parse", "main"]);
    // two real processes on one clone and one database (both run init_repo at startup)
    let (mut a, mut b) = tokio::join!(Stdio2::start(&env), Stdio2::start(&env));
    let create = |title: &str| json!({"name": "recipes_create", "arguments": {"title": title, "steps": [format!("Cook the {title}.")]}});
    for round in 0..3u64 {
        let (ta, tb) = (format!("Alpha {round}"), format!("Bravo {round}"));
        let (ra, rb) = tokio::join!(a.call(10 + round, "tools/call", create(&ta)), b.call(10 + round, "tools/call", create(&tb)));
        for r in [&ra, &rb] {
            assert!(r.get("result").is_some() && r["result"]["isError"] != json!(true), "{r}");
        }
    }
    drop(a.stdin);
    drop(b.stdin);
    let _ = tokio::time::timeout(Duration::from_secs(20), a.child.wait()).await;
    let _ = tokio::time::timeout(Duration::from_secs(20), b.child.wait()).await;

    // six commits, each adding exactly its own file, none lost
    let log = git(&env.remote, &["log", "--format=%H", &format!("{before}..main")]);
    let commits: Vec<&str> = log.lines().collect();
    assert_eq!(commits.len(), 6, "{log}");
    let mut files = vec![];
    for c in &commits {
        let subject = git(&env.remote, &["log", "-1", "--format=%s", c]);
        let changed = git(&env.remote, &["diff-tree", "--no-commit-id", "--name-status", "-r", c]);
        let lines: Vec<&str> = changed.lines().collect();
        assert_eq!(lines.len(), 1, "commit {c} ({subject}) must touch only its own file: {changed}");
        let file = lines[0].trim_start_matches("A\t").to_string();
        let title = subject.trim_start_matches("Add recipe: ");
        assert_eq!(file, format!("{}.cook", title.to_lowercase().replace(' ', "-")), "{subject}");
        files.push(file);
    }
    files.sort();
    let mut expect: Vec<String> = (0..3).flat_map(|r| [format!("alpha-{r}.cook"), format!("bravo-{r}.cook")]).collect();
    expect.sort();
    assert_eq!(files, expect);
    // and the index has all of them
    env.svc.sync_inner(false, "test").await.unwrap();
    let paths = env.paths().await;
    for f in &expect {
        assert!(paths.contains(f), "{f} missing from {paths:?}");
    }
}
