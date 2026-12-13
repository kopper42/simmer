//! `readiness`, `sync_status` and `tag_listing` read the index state with fewer statements and
//! one `git rev-parse` (plan 2.3.2). Their bodies must be what the old reads gave in every
//! state: each test computes the old answer with the old reads (one `get_state` per key,
//! `count_recipes` and `count_stale`, one `git rev-parse --verify` per name) and compares the
//! serialized bodies. Needs `TEST_DATABASE_URL` (skips without it) and the `git` CLI.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};
use simmer::config::Config;
use simmer::db::{self, Pool};
use simmer::service::AppService;
use simmer::taxonomy;

/// The tests share one database, so they run one at a time.
static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const GOOD_A: &str = ">> title: Alpha\n>> tags: Quick\n\nBoil @pasta{200%g}.\n";
const GOOD_B: &str = ">> title: Bravo\n>> tags: slow\n\nFry @egg{2}.\n";
/// Not valid UTF-8: cannot be indexed on either backend.
const BAD: &[u8] = b">> title: Cr\xe8me\n\nWhisk @cream{1%cup}.\n";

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
    _tmp: tempfile::TempDir,
    work: PathBuf,
    svc: AppService,
    pool: Pool,
}

async fn setup() -> Option<Env> {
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
    std::fs::write(work.join("a.cook"), GOOD_A).unwrap();
    std::fs::write(work.join("README.md"), "recipes\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "initial"]);
    git(&work, &["push", "-q", "origin", "HEAD:main"]);

    let mut cfg = Config::for_tests(&url);
    cfg.repo_url = remote.to_string_lossy().to_string();
    cfg.repo_dir = tmp.path().join("clone");
    let svc = AppService::from_parts(pool.clone(), cfg);
    Some(Env { _tmp: tmp, work, svc, pool })
}

macro_rules! env_or_skip {
    () => {
        match setup().await {
            Some(e) => e,
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    };
}

impl Env {
    fn commit(&self, path: &str, content: &[u8], msg: &str) {
        std::fs::write(self.work.join(path), content).unwrap();
        git(&self.work, &["add", "-A"]);
        git(&self.work, &["commit", "-q", "-m", msg]);
        git(&self.work, &["push", "-q", "origin", "HEAD:main"]);
    }

    fn fetch(&self) {
        Command::new("git").arg("-C").arg(&self.svc.cfg.repo_dir).args(["fetch", "-q", "origin", "main"]).status().unwrap();
    }

    async fn set_state(&self, key: &str, value: &str) {
        db::testing::execute(&self.pool, "INSERT INTO repo_state (key, value) VALUES ($1, $2) ON CONFLICT (key) DO UPDATE SET value = excluded.value", &[key, value]).await;
    }

    /// The old `git_rev`: `rev-parse --verify --quiet <rev>^{commit}`, one name at a time.
    fn old_rev(&self, rev: &str) -> Option<String> {
        let out = Command::new("git").arg("-C").arg(&self.svc.cfg.repo_dir).args(["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")]).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
    }

    fn old_refs(&self) -> (Option<String>, Option<String>) {
        (self.old_rev("HEAD"), self.old_rev(&format!("origin/{}", self.svc.cfg.repo_branch)))
    }

    /// `readiness` as the old reads give it: the new body with every field that comes from
    /// the database or the clone replaced by the old reads' value (the rest is the in-memory
    /// state, which the change does not touch).
    async fn check_readiness(&self) -> Value {
        let (ready, body) = self.svc.readiness().await;
        let db_ok = db::ping(&self.pool).await.is_ok();
        let (local, remote) = self.old_refs();
        let (indexed, stored_ver) = if db_ok {
            (db::get_state(&self.pool, "indexed_head").await.ok().flatten(), db::get_state(&self.pool, "index_format_version").await.ok().flatten())
        } else {
            (None, None)
        };
        let version_current = stored_ver.as_deref() == Some(db::INDEX_FORMAT_VERSION.to_string().as_str());
        let target = remote.clone().or_else(|| local.clone());
        let caught_up = indexed.is_some() && indexed == target && version_current;
        let (clone_ok, index_ok) = (local.is_some(), indexed.is_some());
        let old_ready = db_ok && clone_ok && index_ok;
        let mut want = body.clone();
        want["ready"] = json!(old_ready);
        want["checks"]["database"] = json!({ "ok": db_ok });
        want["checks"]["clone"] = json!({ "ok": clone_ok, "head": local, "remote_head": remote });
        want["checks"]["index"]["ok"] = json!(index_ok);
        want["checks"]["index"]["indexed_head"] = json!(indexed);
        want["checks"]["index"]["caught_up"] = json!(caught_up);
        want["checks"]["index"]["stored_format_version"] = json!(stored_ver);
        let degraded = old_ready && !body["checks"]["remote"]["ok"].as_bool().unwrap();
        want["degraded"] = json!(degraded);
        let startup = body["startup"]["state"].as_str();
        let status = if degraded {
            "degraded"
        } else if old_ready {
            "ready"
        } else if !db_ok {
            "database_unavailable"
        } else if matches!(startup, Some("fetching" | "indexing" | "indexing_local_clone")) || (clone_ok && !index_ok && body["checks"]["remote"]["ok"] == true) {
            "indexing"
        } else {
            "not_ready"
        };
        want["status"] = json!(status);
        assert_eq!(ready, old_ready);
        assert_eq!(serde_json::to_string(&body).unwrap(), serde_json::to_string(&want).unwrap());
        body
    }

    /// `sync_status` as the old reads give it (see [`Env::check_readiness`]).
    async fn check_sync_status(&self) -> Value {
        let body = self.svc.sync_status().await.unwrap();
        let get = |k: &'static str| db::get_state(&self.pool, k);
        let indexed = get("indexed_head").await.unwrap();
        let stored = get("index_format_version").await.unwrap();
        let last_ok_at = get("last_successful_sync_at").await.unwrap();
        let last_indexed_at = get("last_indexed_at").await.unwrap();
        let (local, remote) = self.old_refs();
        let version_current = stored.as_deref() == Some(db::INDEX_FORMAT_VERSION.to_string().as_str());
        let target = remote.clone().or_else(|| local.clone());
        let mut want = body.clone();
        want["indexed_head"] = json!(indexed);
        want["local_head"] = json!(local);
        want["remote_head"] = json!(remote);
        want["remote_head_known"] = json!(remote);
        want["in_sync"] = json!(indexed.is_some() && indexed == local);
        want["indexing_pending"] = json!(indexed.is_none() || indexed != target || !version_current);
        want["stored_index_format_version"] = json!(stored);
        want["recipes"] = json!(db::count_recipes(&self.pool).await.unwrap());
        want["stale_recipes"] = json!(db::count_stale(&self.pool).await.unwrap());
        want["diagnostics"] = serde_json::to_value(db::list_diagnostics(&self.pool).await.unwrap()).unwrap();
        want["identity_diagnostics"] = serde_json::to_value(db::list_identity_diagnostics(&self.pool).await.unwrap()).unwrap();
        want["last_successful_sync_at"] = json!(last_ok_at);
        want["last_indexed_at"] = json!(last_indexed_at);
        assert_eq!(serde_json::to_string(&body).unwrap(), serde_json::to_string(&want).unwrap());
        body
    }

    /// `tag_listing` for tags and categories: the definitions and the groups as the old reads
    /// (one `get_state` per key) give them.
    async fn check_tag_listing(&self) {
        for kind in ["tag", "category"] {
            let l = self.svc.tag_listing(kind).await.unwrap();
            let get = |k: &'static str| db::get_state(&self.pool, k);
            let source = get(taxonomy::STATE_SOURCE).await.unwrap().unwrap_or_default();
            let stale = get(taxonomy::STATE_STALE).await.unwrap().as_deref() == Some("true");
            let error = get(taxonomy::STATE_ERROR).await.unwrap().filter(|e| !e.is_empty());
            let revision = match get(taxonomy::STATE_REVISION).await.unwrap() {
                Some(r) if !r.is_empty() => r,
                _ => match get("indexed_head").await.unwrap() {
                    Some(h) => taxonomy::read_at(&self.svc.cfg.repo_dir, &h).await.map(|s| s.revision()).unwrap_or_else(|_| taxonomy::ABSENT_REVISION.into()),
                    None => taxonomy::ABSENT_REVISION.into(),
                },
            };
            let d = &l.definitions;
            assert_eq!(d.revision, revision);
            assert_eq!(d.exists, revision != taxonomy::ABSENT_REVISION);
            assert_eq!((d.valid, d.stale, &d.error), (error.is_none(), stale, &error));
            assert_eq!(d.source, if source == "file" { "file" } else { "legacy" });
            let groups = if kind == "category" { vec![] } else { taxonomy::groups_from_state(get(taxonomy::STATE_GROUPS).await.unwrap().as_deref()) };
            assert_eq!(l.groups.len(), groups.len());
            for (a, b) in l.groups.iter().zip(&groups) {
                assert_eq!(a.name, b.name);
                let lower = |v: &Vec<String>| v.iter().map(|t| t.to_lowercase()).collect::<Vec<_>>();
                assert_eq!(lower(&a.tags), lower(&b.tags));
            }
            let items: Vec<_> = db::list_tags(&self.pool, kind)
                .await
                .unwrap()
                .into_iter()
                .map(|mut t| {
                    t.group = l.items.iter().find(|i| i.name == t.name).and_then(|i| i.group.clone());
                    t
                })
                .collect();
            assert_eq!(serde_json::to_string(&l.items).unwrap(), serde_json::to_string(&items).unwrap());
        }
    }

    async fn check_all(&self) -> (Value, Value) {
        let r = self.check_readiness().await;
        let s = self.check_sync_status().await;
        self.check_tag_listing().await;
        (r, s)
    }
}

#[tokio::test]
async fn bodies_are_the_old_reads_in_every_state() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!();

    // not cloned yet, nothing indexed
    let (r, s) = env.check_all().await;
    assert_eq!((r["checks"]["clone"]["ok"].clone(), s["local_head"].clone(), s["remote_head"].clone()), (json!(false), Value::Null, Value::Null));

    // cloned and indexed: caught up, one `rev-parse` gives both names
    env.svc.init_repo().await.unwrap();
    let (r, s) = env.check_all().await;
    assert_eq!(r["checks"]["index"]["caught_up"], true);
    assert_eq!(s["in_sync"], true);
    assert!(s["remote_head"].is_string());

    // the index is behind a fetched remote commit
    env.commit("b.cook", GOOD_B.as_bytes(), "add b");
    env.fetch();
    let (r, s) = env.check_all().await;
    assert_eq!((r["checks"]["index"]["caught_up"].clone(), s["indexing_pending"].clone()), (json!(false), json!(true)));
    assert_ne!(s["local_head"], s["remote_head"]);

    // a stale row and a diagnostic
    env.svc.sync_inner(false, "test").await.unwrap();
    env.commit("a.cook", BAD, "break a");
    env.svc.sync_inner(false, "test").await.unwrap();
    let (_, s) = env.check_all().await;
    assert_eq!(s["stale_recipes"], 1, "{s}");
    assert_eq!(s["diagnostics"].as_array().map(Vec::len), Some(1), "{s}");

    // an old index format and every taxonomy state key
    env.set_state("index_format_version", "0").await;
    env.set_state(taxonomy::STATE_SOURCE, "file").await;
    env.set_state(taxonomy::STATE_STALE, "true").await;
    env.set_state(taxonomy::STATE_ERROR, "bad yaml").await;
    env.set_state(taxonomy::STATE_REVISION, "").await;
    env.set_state(taxonomy::STATE_GROUPS, r#"[{"name":"Speed","tags":["quick","SLOW"]}]"#).await;
    let (r, s) = env.check_all().await;
    assert_eq!((r["checks"]["index"]["caught_up"].clone(), s["indexing_pending"].clone()), (json!(false), json!(true)));
    let l = env.svc.tag_listing("tag").await.unwrap();
    assert_eq!(l.groups[0].tags, vec!["Quick".to_string(), "slow".to_string()], "members show the index's names");

    // the remote-tracking ref is missing: reported missing, HEAD still found
    git(&env.svc.cfg.repo_dir, &["update-ref", "-d", "refs/remotes/origin/main"]);
    let (r, s) = env.check_all().await;
    assert_eq!((r["checks"]["clone"]["remote_head"].clone(), s["remote_head"].clone()), (Value::Null, Value::Null));
    assert!(s["local_head"].is_string());

    // the clone is gone
    std::fs::remove_dir_all(&env.svc.cfg.repo_dir).unwrap();
    let (r, s) = env.check_all().await;
    assert_eq!((r["checks"]["clone"]["head"].clone(), s["local_head"].clone()), (Value::Null, Value::Null));
}

#[tokio::test]
async fn a_database_that_cannot_be_asked() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!();
    env.svc.init_repo().await.unwrap();
    let before = env.svc.sync_status().await.unwrap();
    assert!(before["recipes"].is_number());
    env.pool.close().await;
    let r = env.check_readiness().await;
    assert_eq!((r["status"].clone(), r["checks"]["index"]["indexed_head"].clone()), (json!("database_unavailable"), Value::Null));
    assert!(r["checks"]["clone"]["head"].is_string(), "the refs are still read");
    // the same error as the first of the old reads (`get_state`) gives
    let old = db::get_state(&env.pool, "indexed_head").await.unwrap_err();
    let new = env.svc.sync_status().await.unwrap_err();
    assert_eq!((new.code(), new.to_string()), (old.code(), old.to_string()));
    let new = env.svc.tag_listing("tag").await.unwrap_err();
    let old = db::list_tags(&env.pool, "tag").await.unwrap_err();
    assert_eq!((new.code(), new.to_string()), (old.code(), old.to_string()));
}
