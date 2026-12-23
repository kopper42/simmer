//! The upgrade from the last `recipe-server` version (schema 0001 only, path-derived ids,
//! database-only tags) to the current code.
//!
//! The old database is reconstructed exactly as the old binary leaves it: migration 0001 applied
//! by sqlx (with sqlx's own `_sqlx_migrations` bookkeeping row and the SHA-384 checksum of the
//! file, which equals what the real old binary wrote), old-style rows with
//! uuid-v5 ids, `recipe_tags` keyed by recipe id, and declared (database-only) tags. Then the
//! new code starts against it.
//!
//! Uses a sibling database `<TEST_DATABASE_URL db>_rc_upgrade`; skips when TEST_DATABASE_URL is unset.

#[path = "review_correctness_support.rs"]
mod support;

use simmer::db;
use simmer::service::AppService;
use sha2::{Digest, Sha384};
use sqlx::postgres::PgPoolOptions;
use support::*;

const MIGRATION_0001: &str = include_str!("../migrations/0001_init.sql");
/// Checksum the real old binary stored for 0001 (`_sqlx_migrations.checksum`).
const OLD_BINARY_CHECKSUM_0001: &str = "53008c8b95c553a8c67322f0e3c1e853252d7ba642eecb7653c063fd9977521a0520e082456fd7cc2b5b4bb8154ad5f2";

async fn old_database(url: &str, head: &str) {
    let pool = PgPoolOptions::new().max_connections(1).connect(url).await.unwrap();
    sqlx::raw_sql(MIGRATION_0001).execute(&pool).await.unwrap();
    // sqlx 0.9's bookkeeping table, as created by `sqlx::migrate!` in the old binary
    sqlx::raw_sql(
        "CREATE TABLE _sqlx_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
         success BOOLEAN NOT NULL, checksum BYTEA NOT NULL, execution_time BIGINT NOT NULL)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let checksum = Sha384::digest(MIGRATION_0001.as_bytes()).to_vec();
    assert_eq!(hex::encode(&checksum), OLD_BINARY_CHECKSUM_0001, "0001 must be byte-identical to the deployed file");
    sqlx::query("INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (1, 'init', true, $1, 1000)")
        .bind(&checksum)
        .execute(&pool)
        .await
        .unwrap();
    // old-style projection rows: id = uuid v5 of the path
    for (path, text) in real_recipes() {
        let id = db::recipe_id(path);
        let slug = path.trim_end_matches(".cook");
        sqlx::query(
            "INSERT INTO recipes (id, path, slug, title, body, source_text, content_hash, blob_sha, commit_sha, search_doc)
             VALUES ($1, $2, $3, $3, '[]'::jsonb, $4, 'x', 'x', $5, to_tsvector('simple', $3))",
        )
        .bind(id)
        .bind(path)
        .bind(slug)
        .bind(text)
        .bind(head)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO ingredients (recipe_id, position, name, name_key) VALUES ($1, 0, 'x', 'x')").bind(id).execute(&pool).await.unwrap();
    }
    for (name, kind, declared) in [("pasta", "tag", false), ("test", "tag", false), ("weeknight", "tag", true), ("Holiday", "category", true), ("quick", "tag", true)] {
        sqlx::query("INSERT INTO tags (name, kind, declared) VALUES ($1, $2, $3)").bind(name).bind(kind).bind(declared).execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO recipe_tags SELECT r.id, t.id FROM recipes r, tags t WHERE r.path = 'garlic-pasta.cook' AND t.name IN ('pasta', 'quick')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO repo_state (key, value) VALUES ('indexed_head', $1)").bind(head).execute(&pool).await.unwrap();
    pool.close().await;
}

/// The first start after the upgrade empties the recipe tables (0006 drops them) and only the
/// reindex refills them. If the remote is unreachable at that first start, the service used to
/// have no recipes and stay unready until the poller succeeded (SYNC_INTERVAL_SECS later), so
/// install-release.sh gave up and switched back to the legacy binary, which refuses the
/// migrated schema.
///
/// FIXED: when the fetch fails but a usable clone exists, startup indexes
/// the clone's remote-tracking head (the last fetched state): the service is ready, serves the
/// recipes it served before, and `/ready` reports the remote as unreachable (`degraded`).
/// Writes fail cleanly (`not_saved`, nothing committed). Part b: the startup sync is retried
/// with a short backoff, and once the remote is back the service leaves degraded mode and
/// writes work again.
#[tokio::test]
async fn first_start_after_upgrade_with_the_remote_unreachable_serves_the_local_clone_degraded() {
    if db::testing::skip_on_sqlite("an upgrade from the first Postgres schema (migration 0001); SQLite starts from one schema and has no older one") {
        return;
    }
    let Some(url) = sibling_db("rc_upgrade2", true).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let remote = Remote::new(&real_recipes());
    let head = remote.head();
    old_database(&url, &head).await;
    let cfg = remote.config(&url, "app-clone");
    git(remote.tmp.path(), &["clone", "-q", &remote.url(), cfg.repo_dir.to_str().unwrap()]);
    // the remote goes away (Forgejo restarting during the deploy)
    let moved = remote.tmp.path().join("remote-away.git");
    std::fs::rename(&remote.bare, &moved).unwrap();
    let svc = AppService::connect(cfg).await.unwrap();
    let r = svc.init_repo().await.expect("startup indexes the local clone");
    assert_eq!(r.new_head, head);
    assert!(svc.remote_unreachable());
    let (ready, body) = svc.readiness().await;
    // FIXED: ready, serving the three recipes from before the upgrade, degraded
    assert!(ready, "{body}");
    assert_eq!(body["status"], serde_json::json!("degraded"), "{body}");
    assert_eq!(body["degraded"], serde_json::json!(true));
    assert_eq!(body["checks"]["remote"]["ok"], serde_json::json!(false), "{body}");
    // a fixed text: `/ready` is open to everyone, git's message (paths, host) is in the log
    assert_eq!(body["checks"]["remote"]["error"], serde_json::json!("cannot reach the recipe repository"), "{body}");
    assert_eq!(body["checks"]["index"]["indexed_head"], serde_json::json!(head));
    let n = db::testing::int(&svc.pool, "SELECT count(*) FROM recipes", &[]).await;
    assert_eq!(n, 3);
    let st = svc.sync_status().await.unwrap();
    assert_eq!(st["remote_reachable"], serde_json::json!(false), "{st}");
    // writes fail cleanly with a clear error and commit nothing
    let e = svc.create_recipe(cook("---\ntitle: During the outage\n---\n\nStep.\n")).await.unwrap_err();
    assert_eq!(e.code(), "not_saved", "{e}");
    assert!(e.to_string().contains("cannot reach the recipe repository, nothing was saved"), "{e}");

    // part b: the startup sync is retried with a short backoff; the remote comes back
    let retry = svc.clone();
    let task = tokio::spawn(async move { retry.retry_startup_sync(std::time::Duration::from_millis(50), std::time::Duration::from_millis(200)).await });
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(!task.is_finished(), "keeps retrying while the remote is away");
    let (_, body) = svc.readiness().await;
    assert_eq!(body["startup"]["state"], serde_json::json!("retrying"), "{body}");
    std::fs::rename(&moved, &remote.bare).unwrap();
    let attempts = tokio::time::timeout(std::time::Duration::from_secs(30), task).await.expect("retry finishes").unwrap();
    assert!(attempts >= 2, "{attempts}");
    assert!(!svc.remote_unreachable());
    let (ready, body) = svc.readiness().await;
    assert!(ready && body["status"] == serde_json::json!("ready") && body["degraded"] == serde_json::json!(false), "{body}");
    assert_eq!(body["startup"]["state"], serde_json::json!("done"), "{body}");
    assert!(svc.create_recipe(cook("---\ntitle: After the outage\n---\n\nStep.\n")).await.unwrap().changed);
}

