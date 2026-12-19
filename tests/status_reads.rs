//! `readiness`, `sync_status` and `tag_listing` read the index state with few statements and
//! one `git rev-parse` (plan 2.3.2). Each test walks the states the index and the clone can be
//! in and asserts, in each, every field these bodies take from the database or the clone.
//! Needs `TEST_DATABASE_URL` (skips without it) and the `git` CLI.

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

    /// The commit at the tip of the test's own branch (what was pushed last).
    fn pushed(&self) -> String {
        git(&self.work, &["rev-parse", "HEAD"])
    }

    /// The fields of `readiness` and `sync_status` that come from the database or the clone
    /// (the rest is in-memory state these reads do not touch). Timestamps as whether they are
    /// set; diagnostics as their paths.
    async fn reads(&self) -> Value {
        let (ready, r) = self.svc.readiness().await;
        assert_eq!(json!(ready), r["ready"]);
        let s = self.svc.sync_status().await.unwrap();
        let (c, i) = (&r["checks"]["clone"], &r["checks"]["index"]);
        let paths = |v: &Value| v.as_array().unwrap().iter().map(|d| d["path"].clone()).collect::<Vec<_>>();
        json!({
            "ready": ready,
            "status": r["status"],
            "degraded": r["degraded"],
            "database": r["checks"]["database"]["ok"],
            "clone": [c["ok"], c["head"], c["remote_head"]],
            "index": [i["ok"], i["indexed_head"], i["caught_up"], i["stored_format_version"]],
            "heads": [s["indexed_head"], s["local_head"], s["remote_head"], s["remote_head_known"]],
            "in_sync": s["in_sync"],
            "indexing_pending": s["indexing_pending"],
            "stored_index_format_version": s["stored_index_format_version"],
            "recipes": s["recipes"],
            "stale_recipes": s["stale_recipes"],
            "diagnostics": paths(&s["diagnostics"]),
            "identity_diagnostics": s["identity_diagnostics"],
            "synced_at": s["last_successful_sync_at"].is_string(),
            "indexed_at": s["last_indexed_at"].is_string(),
        })
    }

    /// `tag_listing` for tags and for categories: the definitions' state, the groups and the
    /// items.
    async fn listings(&self) -> Value {
        let mut out = serde_json::Map::new();
        for kind in ["tag", "category"] {
            let l = self.svc.tag_listing(kind).await.unwrap();
            let d = &l.definitions;
            out.insert(
                kind.into(),
                json!({
                    "definitions": [json!(d.revision), json!(d.exists), json!(d.valid), json!(d.stale), json!(d.error), json!(d.source)],
                    "groups": l.groups.iter().map(|g| json!([g.name, g.tags])).collect::<Vec<_>>(),
                    "items": l.items.iter().map(|t| json!([t.name, t.recipes, t.defined, t.group])).collect::<Vec<_>>(),
                }),
            );
        }
        Value::Object(out)
    }
}

#[tokio::test]
async fn the_bodies_report_every_state_of_the_index_and_the_clone() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!();
    let fmt = db::INDEX_FORMAT_VERSION.to_string();
    let absent = taxonomy::ABSENT_REVISION;
    // no definitions file in any state: the definitions are absent and valid, from the database
    let no_definitions = json!({
        "tag": { "definitions": [absent, false, true, false, null, "legacy"], "groups": [], "items": [] },
        "category": { "definitions": [absent, false, true, false, null, "legacy"], "groups": [], "items": [] },
    });
    let c1 = env.pushed();

    // not cloned yet, nothing indexed
    assert_eq!(
        env.reads().await,
        json!({
            "ready": false, "status": "not_ready", "degraded": false, "database": true,
            "clone": [false, null, null], "index": [false, null, false, null],
            "heads": [null, null, null, null], "in_sync": false, "indexing_pending": true,
            "stored_index_format_version": null, "recipes": 0, "stale_recipes": 0,
            "diagnostics": [], "identity_diagnostics": [], "synced_at": false, "indexed_at": false,
        })
    );
    assert_eq!(env.listings().await, no_definitions);

    // cloned and indexed: caught up, one `rev-parse` gives both names
    env.svc.init_repo().await.unwrap();
    assert_eq!(
        env.reads().await,
        json!({
            "ready": true, "status": "ready", "degraded": false, "database": true,
            "clone": [true, c1, c1], "index": [true, c1, true, fmt],
            "heads": [c1, c1, c1, c1], "in_sync": true, "indexing_pending": false,
            "stored_index_format_version": fmt, "recipes": 1, "stale_recipes": 0,
            "diagnostics": [], "identity_diagnostics": [], "synced_at": true, "indexed_at": true,
        })
    );
    let mut quick = no_definitions.clone();
    quick["tag"]["items"] = json!([["Quick", 1, false, null]]);
    assert_eq!(env.listings().await, quick);

    // the index is behind a fetched remote commit: still ready, in step with HEAD, not caught up
    env.commit("b.cook", GOOD_B.as_bytes(), "add b");
    env.fetch();
    let c2 = env.pushed();
    assert_eq!(
        env.reads().await,
        json!({
            "ready": true, "status": "ready", "degraded": false, "database": true,
            "clone": [true, c1, c2], "index": [true, c1, false, fmt],
            "heads": [c1, c1, c2, c2], "in_sync": true, "indexing_pending": true,
            "stored_index_format_version": fmt, "recipes": 1, "stale_recipes": 0,
            "diagnostics": [], "identity_diagnostics": [], "synced_at": true, "indexed_at": true,
        })
    );
    assert_eq!(env.listings().await, quick);

    // a stale row and a diagnostic: the broken a.cook keeps its row (and its tag), marked stale
    env.svc.sync_inner(false, "test").await.unwrap();
    env.commit("a.cook", BAD, "break a");
    env.svc.sync_inner(false, "test").await.unwrap();
    let c3 = env.pushed();
    assert_eq!(
        env.reads().await,
        json!({
            "ready": true, "status": "ready", "degraded": false, "database": true,
            "clone": [true, c3, c3], "index": [true, c3, true, fmt],
            "heads": [c3, c3, c3, c3], "in_sync": true, "indexing_pending": false,
            "stored_index_format_version": fmt, "recipes": 2, "stale_recipes": 1,
            "diagnostics": ["a.cook"], "identity_diagnostics": [], "synced_at": true, "indexed_at": true,
        })
    );
    let mut both = no_definitions.clone();
    both["tag"]["items"] = json!([["Quick", 1, false, null], ["slow", 1, false, null]]);
    assert_eq!(env.listings().await, both);

    // an old index format and every taxonomy state key
    env.set_state("index_format_version", "0").await;
    env.set_state(taxonomy::STATE_SOURCE, "file").await;
    env.set_state(taxonomy::STATE_STALE, "true").await;
    env.set_state(taxonomy::STATE_ERROR, "bad yaml").await;
    env.set_state(taxonomy::STATE_REVISION, "").await;
    env.set_state(taxonomy::STATE_GROUPS, r#"[{"name":"Speed","tags":["quick","SLOW"]}]"#).await;
    let old_format = json!({
        "ready": true, "status": "ready", "degraded": false, "database": true,
        "clone": [true, c3, c3], "index": [true, c3, false, "0"],
        "heads": [c3, c3, c3, c3], "in_sync": true, "indexing_pending": true,
        "stored_index_format_version": "0", "recipes": 2, "stale_recipes": 1,
        "diagnostics": ["a.cook"], "identity_diagnostics": [], "synced_at": true, "indexed_at": true,
    });
    assert_eq!(env.reads().await, old_format);
    // an empty revision falls back to the definitions at the indexed head (there are none);
    // the group's members show the index's names
    let invalid = json!({
        "tag": {
            "definitions": [absent, false, false, true, "bad yaml", "file"],
            "groups": [["Speed", ["Quick", "slow"]]],
            "items": [["Quick", 1, false, "Speed"], ["slow", 1, false, "Speed"]],
        },
        "category": { "definitions": [absent, false, false, true, "bad yaml", "file"], "groups": [], "items": [] },
    });
    assert_eq!(env.listings().await, invalid);

    // the remote-tracking ref is missing: reported missing, HEAD still found
    git(&env.svc.cfg.repo_dir, &["update-ref", "-d", "refs/remotes/origin/main"]);
    let mut no_remote = old_format.clone();
    no_remote["clone"] = json!([true, c3, null]);
    no_remote["heads"] = json!([c3, c3, null, null]);
    assert_eq!(env.reads().await, no_remote);
    assert_eq!(env.listings().await, invalid);

    // the clone is gone: not ready; the index state is still reported
    std::fs::remove_dir_all(&env.svc.cfg.repo_dir).unwrap();
    let mut no_clone = old_format.clone();
    no_clone["ready"] = json!(false);
    no_clone["status"] = json!("not_ready");
    no_clone["clone"] = json!([false, null, null]);
    no_clone["heads"] = json!([c3, null, null, null]);
    no_clone["in_sync"] = json!(false);
    assert_eq!(env.reads().await, no_clone);
    assert_eq!(env.listings().await, invalid);
}

#[tokio::test]
async fn a_database_that_cannot_be_asked() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!();
    env.svc.init_repo().await.unwrap();
    let before = env.svc.sync_status().await.unwrap();
    assert!(before["recipes"].is_number());
    let c1 = env.pushed();
    env.pool.close().await;
    let (ready, r) = env.svc.readiness().await;
    assert!(!ready);
    assert_eq!((r["status"].clone(), r["degraded"].clone(), r["checks"]["database"]["ok"].clone()), (json!("database_unavailable"), json!(false), json!(false)));
    let (c, i) = (&r["checks"]["clone"], &r["checks"]["index"]);
    assert_eq!([c["ok"].clone(), c["head"].clone(), c["remote_head"].clone()], [json!(true), json!(c1), json!(c1)], "the refs are still read");
    assert_eq!([i["ok"].clone(), i["indexed_head"].clone(), i["caught_up"].clone(), i["stored_format_version"].clone()], [json!(false), Value::Null, json!(false), Value::Null]);
    // the database's own error, passed on unchanged
    let old = db::get_state(&env.pool, "indexed_head").await.unwrap_err();
    let new = env.svc.sync_status().await.unwrap_err();
    assert_eq!(new.code(), "database_error");
    assert_eq!((new.code(), new.to_string()), (old.code(), old.to_string()));
    let new = env.svc.tag_listing("tag").await.unwrap_err();
    let old = db::list_tags(&env.pool, "tag").await.unwrap_err();
    assert_eq!((new.code(), new.to_string()), (old.code(), old.to_string()));
}
