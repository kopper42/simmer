//! Index recovery: diagnostics, stale marking, format-version and history-rewrite
//! reconciliation. Needs `TEST_DATABASE_URL` (skips cleanly without it) and the `git` CLI.
//! Every test uses a throwaway bare repository in a temp dir as the "remote".

use std::path::{Path, PathBuf};
use std::process::Command;

use simmer::config::Config;
use simmer::db;
use simmer::models::{ListQuery, SyncReport};
use simmer::service::AppService;
use simmer::db::Pool;

/// The tests share one database, so they run one at a time.
static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const GOOD_A: &str = ">> title: Alpha\n\nBoil @pasta{200%g} for ~{10%minutes}.\n";
const GOOD_A2: &str = ">> title: Alpha Two\n\nBoil @rice{150%g}.\n";
const GOOD_B: &str = ">> title: Bravo\n>> tags: quick\n\nFry @egg{2}.\n";
const GOOD_C: &str = ">> title: Charlie\n\nToast @bread{1%slice}.\n";
const GOOD_D: &str = ">> title: Delta\n\nStir @milk{1%l} in a #pot{}.\n";
/// Not valid UTF-8 (Latin-1 "è"): the parser itself rejects nothing, but this cannot be indexed.
const BAD_LATIN1: &[u8] = b">> title: Cr\xe8me\n\nWhisk @cream{1%cup}.\n";
/// Contains a NUL byte, which Postgres text columns cannot store.
const BAD_NUL: &[u8] = b">> title: Nul\n\nMix @flour{1%cup}\0.\n";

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

impl Env {
    /// Write (Some) or delete (None) files in the upstream working copy, commit and push.
    fn commit(&self, files: &[(&str, Option<&[u8]>)], msg: &str) -> String {
        for (path, content) in files {
            let p = self.work.join(path);
            match content {
                Some(c) => std::fs::write(&p, c).unwrap(),
                None => {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        git(&self.work, &["add", "-A"]);
        git(&self.work, &["commit", "-q", "-m", msg]);
        git(&self.work, &["push", "-q", "origin", "HEAD:main"]);
        git(&self.work, &["rev-parse", "HEAD"])
    }

    async fn sync(&self) -> SyncReport {
        self.svc.sync_inner(false, "test").await.expect("sync")
    }

    async fn state(&self, key: &str) -> Option<String> {
        db::get_state(&self.pool, key).await.unwrap()
    }
}

async fn reset_db(pool: &Pool) {
    db::testing::truncate(pool, &["recipes", "tags", "repo_state", "index_diagnostics"], "CASCADE").await;
}

/// A fresh database state, a bare remote with one initial commit, and a service whose
/// clone is not created yet (call `init_repo`).
async fn setup(initial: &[(&str, &[u8])]) -> Option<Env> {
    let url = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.is_empty())?;
    let pool = db::connect(&url).await.expect("connect to TEST_DATABASE_URL");
    db::migrate(&pool).await.expect("migrate");
    reset_db(&pool).await;

    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("remote.git");
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "--bare", "-b", "main"]);
    git(tmp.path(), &["clone", "-q", remote.to_str().unwrap(), work.to_str().unwrap()]);
    git(&work, &["checkout", "-q", "-B", "main"]);
    for (path, content) in initial {
        std::fs::write(work.join(path), content).unwrap();
    }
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
    ($initial:expr) => {
        match setup($initial).await {
            Some(e) => e,
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    };
}

async fn list_paths(svc: &AppService) -> Vec<String> {
    let l = svc.list_recipes(ListQuery { limit: Some(200), ..Default::default() }).await.unwrap();
    l.recipes.into_iter().map(|r| r.path).collect()
}

#[tokio::test]
async fn malformed_file_is_recorded_and_other_recipes_are_indexed() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("a.cook", GOOD_A.as_bytes()), ("b.cook", GOOD_B.as_bytes()), ("creme.cook", BAD_LATIN1), ("nul.cook", BAD_NUL)]);
    let rep = env.svc.init_repo().await.expect("a bad file must not fail the sync");
    assert_eq!((rep.added, rep.failed), (2, 2), "{rep:?}");
    assert_eq!(list_paths(&env.svc).await, vec!["a.cook", "b.cook"]);

    let diags = db::list_diagnostics(&env.pool).await.unwrap();
    let paths: Vec<_> = diags.iter().map(|d| d.path.as_str()).collect();
    assert_eq!(paths, vec!["creme.cook", "nul.cook"]);
    assert!(diags[0].message.contains("UTF-8"), "{}", diags[0].message);
    assert!(diags[1].message.contains("NUL"), "{}", diags[1].message);
    assert!(diags.iter().all(|d| !d.has_stale_row && d.commit_sha.as_deref() == Some(rep.new_head.as_str())));

    let status = env.svc.sync_status().await.unwrap();
    assert_eq!(status["diagnostics"].as_array().unwrap().len(), 2);
    assert_eq!(status["indexing_pending"], false);
    assert_eq!(status["index_format_version"], db::INDEX_FORMAT_VERSION);
    assert!(status["last_successful_sync_at"].is_string());
    assert_eq!(env.state("indexed_head").await.as_deref(), Some(rep.new_head.as_str()));
}

#[tokio::test]
async fn previously_good_file_that_breaks_is_marked_stale_and_fixing_it_clears_both() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("a.cook", GOOD_A.as_bytes()), ("b.cook", GOOD_B.as_bytes())]);
    env.svc.init_repo().await.unwrap();

    env.commit(&[("a.cook", Some(BAD_LATIN1)), ("b.cook", Some(GOOD_C.as_bytes()))], "break a, change b");
    let rep = env.sync().await;
    assert_eq!((rep.updated, rep.failed), (1, 1), "{rep:?}");

    let d = env.svc.get_recipe("a").await.unwrap();
    assert!(d.summary.stale);
    assert_eq!(d.summary.title, "Alpha", "last-known-good parsed data is kept");
    let diag = d.summary.diagnostic.as_ref().expect("diagnostic on the detail");
    assert!(diag.message.contains("UTF-8"));
    assert_ne!(diag.blob_sha, d.summary.blob_sha, "the diagnostic names the current blob, not the indexed one");
    let current = String::from_utf8_lossy(BAD_LATIN1).to_string();
    assert_eq!(d.cook_source, current, "detail returns the current raw source, not the stale text");
    assert_eq!(env.svc.get_cook("a", false).await.unwrap().1, current);
    assert_eq!(env.svc.export_json().await.unwrap().iter().find(|f| f.path == "a.cook").unwrap().content, current);

    let list = env.svc.list_recipes(ListQuery::default()).await.unwrap();
    let a = list.recipes.iter().find(|r| r.path == "a.cook").unwrap();
    let b = list.recipes.iter().find(|r| r.path == "b.cook").unwrap();
    assert!(a.stale && a.diagnostic.is_some());
    assert!(!b.stale && b.diagnostic.is_none() && b.title == "Charlie", "the other file indexes normally");
    assert!(db::list_diagnostics(&env.pool).await.unwrap()[0].has_stale_row);

    // restoring the exact last-known-good blob (unchanged-blob path) clears everything
    env.commit(&[("a.cook", Some(GOOD_A.as_bytes()))], "fix a");
    let rep = env.sync().await;
    assert_eq!(rep.failed, 0, "{rep:?}");
    let d = env.svc.get_recipe("a").await.unwrap();
    assert!(!d.summary.stale && d.summary.diagnostic.is_none());
    assert_eq!(d.cook_source, GOOD_A);
    assert!(db::list_diagnostics(&env.pool).await.unwrap().is_empty());

    // break it again, then fix with new content (rewrite path)
    env.commit(&[("a.cook", Some(BAD_NUL))], "break a again");
    env.sync().await;
    assert!(env.svc.get_recipe("a").await.unwrap().summary.stale);
    env.commit(&[("a.cook", Some(GOOD_A2.as_bytes()))], "fix a differently");
    env.sync().await;
    let d = env.svc.get_recipe("a").await.unwrap();
    assert!(!d.summary.stale && d.summary.diagnostic.is_none());
    assert_eq!(d.summary.title, "Alpha Two");
    assert_eq!(db::count_stale(&env.pool).await.unwrap(), 0);

    // a deleted file loses its diagnostic as well
    env.commit(&[("x.cook", Some(BAD_LATIN1))], "add bad x");
    env.sync().await;
    assert_eq!(db::list_diagnostics(&env.pool).await.unwrap().len(), 1);
    env.commit(&[("x.cook", None)], "remove x");
    env.sync().await;
    assert!(db::list_diagnostics(&env.pool).await.unwrap().is_empty());
}

#[tokio::test]
async fn format_version_change_forces_a_full_reindex() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("a.cook", GOOD_A.as_bytes()), ("b.cook", GOOD_B.as_bytes()), ("bad.cook", BAD_NUL)]);
    let first = env.svc.init_repo().await.unwrap();
    assert!(first.full);
    assert_eq!(env.state("index_format_version").await, Some(db::INDEX_FORMAT_VERSION.to_string()));

    // no blob changes: a normal sync does nothing
    let idle = env.sync().await;
    assert_eq!((idle.full, idle.unchanged, idle.updated), (false, 0, 0));

    // an older stored version (as after deploying a parser change) forces a re-parse of everything
    let mut conn = db::acquire(&env.pool).await.unwrap();
    db::set_state(&mut conn, "index_format_version", "1").await.unwrap();
    drop(conn);
    assert_eq!(env.svc.sync_status().await.unwrap()["indexing_pending"], true);
    let rep = env.sync().await;
    assert!(rep.full, "{rep:?}");
    assert!(rep.full_reason.as_deref().unwrap_or("").contains("format version"), "{rep:?}");
    assert_eq!((rep.updated, rep.unchanged, rep.failed), (2, 0, 1), "unchanged blobs are re-parsed: {rep:?}");
    assert_eq!(env.state("index_format_version").await, Some(db::INDEX_FORMAT_VERSION.to_string()));
    assert_eq!(env.svc.sync_status().await.unwrap()["indexing_pending"], false);
}

#[tokio::test]
async fn rewritten_history_triggers_full_reconciliation() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("a.cook", GOOD_A.as_bytes()), ("b.cook", GOOD_B.as_bytes()), ("bad.cook", BAD_LATIN1)]);
    env.svc.init_repo().await.unwrap();
    let old = env.state("indexed_head").await.unwrap();

    // force-push an unrelated history: a changed, b and bad.cook gone, c new
    git(&env.work, &["checkout", "-q", "--orphan", "rewrite"]);
    git(&env.work, &["rm", "-q", "-rf", "--cached", "."]);
    for f in ["a.cook", "b.cook", "bad.cook", "README.md"] {
        let _ = std::fs::remove_file(env.work.join(f));
    }
    std::fs::write(env.work.join("a.cook"), GOOD_A2).unwrap();
    std::fs::write(env.work.join("c.cook"), GOOD_C).unwrap();
    git(&env.work, &["add", "-A"]);
    git(&env.work, &["commit", "-q", "-m", "rewritten"]);
    git(&env.work, &["push", "-q", "--force", "origin", "rewrite:main"]);
    let new = git(&env.work, &["rev-parse", "HEAD"]);

    let rep = env.sync().await;
    assert!(rep.full, "{rep:?}");
    assert!(rep.full_reason.as_deref().unwrap_or("").contains("not an ancestor"), "{rep:?}");
    assert_eq!(rep.old_head.as_deref(), Some(old.as_str()));
    assert_eq!((rep.added, rep.updated, rep.deleted), (1, 1, 1), "{rep:?}");
    assert_eq!(list_paths(&env.svc).await, vec!["a.cook", "c.cook"]);
    assert_eq!(env.svc.get_recipe("a").await.unwrap().summary.title, "Alpha Two");
    assert!(db::list_diagnostics(&env.pool).await.unwrap().is_empty(), "diagnostic of a removed file is dropped");
    assert_eq!(env.state("indexed_head").await.as_deref(), Some(new.as_str()));

    // an indexed commit the clone has never seen also falls back to a full reconciliation
    let mut conn = db::acquire(&env.pool).await.unwrap();
    db::set_state(&mut conn, "indexed_head", "0123456789abcdef0123456789abcdef01234567").await.unwrap();
    drop(conn);
    let rep = env.sync().await;
    assert!(rep.full && rep.full_reason.is_some(), "{rep:?}");
    assert_eq!(rep.unchanged, 2);
}

/// Content of the projection that must not depend on how it was built. `commit_sha` and
/// timestamps are excluded: incremental indexing records the commit where each file last
/// changed, a rebuild records the rebuild commit.
async fn snapshot(pool: &Pool) -> (Vec<String>, Vec<String>) {
    let pool = match pool {
        Pool::Pg(p) => p,
        sqlite => return snapshot_sqlite(sqlite).await,
    };
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT row_to_json(x)::text FROM (
            SELECT r.id, r.path, r.slug, r.title, r.description, r.servings, r.servings_text, r.prep_minutes,
                   r.cook_minutes, r.total_minutes, r.source, r.metadata, r.body, r.source_text, r.content_hash,
                   r.blob_sha, r.stale, r.stale_blob_sha, r.search_doc::text AS search_doc,
                   (SELECT json_agg(json_build_object('p', i.position, 's', i.step_position, 'q', i.quantity,
                            'u', i.unit, 'n', i.name, 'k', i.name_key) ORDER BY i.position)
                      FROM ingredients i WHERE i.recipe_path = r.path) AS ingredients,
                   (SELECT json_agg(s.text ORDER BY s.position) FROM steps s WHERE s.recipe_path = r.path) AS steps,
                   (SELECT json_agg(c.name ORDER BY c.position) FROM cookware c WHERE c.recipe_path = r.path) AS cookware,
                   (SELECT json_agg(t.seconds ORDER BY t.position) FROM timers t WHERE t.recipe_path = r.path) AS timers,
                   (SELECT json_agg(t.kind || ':' || t.name ORDER BY t.kind, t.name)
                      FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id WHERE rt.recipe_path = r.path) AS tags
            FROM recipes r ORDER BY r.path) x",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let diags: Vec<String> = sqlx::query_scalar(
        "SELECT row_to_json(x)::text FROM (SELECT path, blob_sha, message, source_text FROM index_diagnostics ORDER BY path) x",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    (rows, diags)
}

/// The same content read from SQLite: one JSON object per row, arrays in the same order;
/// `search_doc` is the row of the full-text table.
async fn snapshot_sqlite(pool: &Pool) -> (Vec<String>, Vec<String>) {
    let rows = db::testing::strings(
        pool,
        "SELECT json_object('id', r.id, 'path', r.path, 'slug', r.slug, 'title', r.title, 'description', r.description,
                'servings', r.servings, 'servings_text', r.servings_text, 'prep_minutes', r.prep_minutes,
                'cook_minutes', r.cook_minutes, 'total_minutes', r.total_minutes, 'source', r.source, 'metadata', json(r.metadata),
                'body', json(r.body), 'source_text', r.source_text, 'content_hash', r.content_hash,
                'blob_sha', r.blob_sha, 'stale', r.stale, 'stale_blob_sha', r.stale_blob_sha,
                'title_key', r.title_key, 'description_key', r.description_key,
                'search_doc', (SELECT json_array(f.title, f.labels, f.body) FROM recipes_fts f WHERE f.rowid = r.seq),
                'ingredients', (SELECT json_group_array(json_object('p', i.position, 's', i.step_position, 'q', i.quantity,
                                       'u', i.unit, 'n', i.name, 'k', i.name_key) ORDER BY i.position)
                                  FROM ingredients i WHERE i.recipe_path = r.path),
                'steps', (SELECT json_group_array(s.text ORDER BY s.position) FROM steps s WHERE s.recipe_path = r.path),
                'cookware', (SELECT json_group_array(c.name ORDER BY c.position) FROM cookware c WHERE c.recipe_path = r.path),
                'timers', (SELECT json_group_array(t.seconds ORDER BY t.position) FROM timers t WHERE t.recipe_path = r.path),
                'tags', (SELECT json_group_array(t.kind || ':' || t.name ORDER BY t.kind, t.name)
                           FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id WHERE rt.recipe_path = r.path))
           FROM recipes r ORDER BY r.path",
        &[],
    )
    .await;
    let diags = db::testing::strings(
        pool,
        "SELECT json_object('path', path, 'blob_sha', blob_sha, 'message', message, 'source_text', source_text) FROM index_diagnostics ORDER BY path",
        &[],
    )
    .await;
    // every row of the full-text table belongs to a recipe
    let orphans = db::testing::int(pool, "SELECT count(*) FROM recipes_fts WHERE rowid NOT IN (SELECT seq FROM recipes)", &[]).await;
    assert_eq!(orphans, 0, "search rows without a recipe");
    (rows, diags)
}

#[tokio::test]
async fn rebuilding_from_an_empty_database_matches_incremental_indexing() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("a.cook", GOOD_A.as_bytes()), ("b.cook", GOOD_B.as_bytes())]);
    env.svc.init_repo().await.unwrap();
    env.commit(&[("x.cook", Some(BAD_LATIN1)), ("b.cook", Some(GOOD_C.as_bytes()))], "bad x, change b");
    assert!(!env.sync().await.full);
    env.commit(&[("a.cook", None), ("d.cook", Some(GOOD_D.as_bytes())), ("y.cook", Some(BAD_NUL))], "delete a, add d and bad y");
    assert!(!env.sync().await.full);
    let head = env.state("indexed_head").await.unwrap();
    let incremental = snapshot(&env.pool).await;
    assert_eq!(incremental.0.len(), 2);
    assert_eq!(incremental.1.len(), 2);

    reset_db(&env.pool).await;
    let rep = env.sync().await;
    assert!(rep.full && rep.full_reason.as_deref() == Some("no indexed commit yet"), "{rep:?}");
    assert_eq!(env.state("indexed_head").await.as_deref(), Some(head.as_str()));
    let rebuilt = snapshot(&env.pool).await;
    assert_eq!(rebuilt.0, incremental.0, "recipe rows differ");
    assert_eq!(rebuilt.1, incremental.1, "diagnostics differ");
    // Note: a *stale* row cannot be reproduced by a rebuild, because the last-known-good
    // version is not in the current tree. A rebuild yields only the diagnostic for it.
}

#[tokio::test]
async fn health_is_liveness_and_readiness_reports_dependencies() {
    let _g = DB_LOCK.lock().await;
    let env = env_or_skip!(&[("a.cook", GOOD_A.as_bytes())]);
    assert_eq!(env.svc.health().await["status"], "ok");
    let (ready, body) = env.svc.readiness().await;
    assert!(!ready, "no clone and no index yet: {body}");
    assert_eq!(body["checks"]["database"]["ok"], true);
    assert_eq!(body["checks"]["clone"]["ok"], false);

    env.svc.init_repo().await.unwrap();
    let (ready, body) = env.svc.readiness().await;
    assert!(ready, "{body}");
    assert_eq!(body["checks"]["index"]["caught_up"], true);

    // a new remote commit that has been fetched but not indexed: still ready, not caught up
    env.commit(&[("b.cook", Some(GOOD_B.as_bytes()))], "add b");
    Command::new("git").arg("-C").arg(&env.svc.cfg.repo_dir).args(["fetch", "-q", "origin", "main"]).status().unwrap();
    let (ready, body) = env.svc.readiness().await;
    assert!(ready, "{body}");
    assert_eq!(body["checks"]["index"]["caught_up"], false);
    assert_eq!(env.svc.sync_status().await.unwrap()["indexing_pending"], true);
}
