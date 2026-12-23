//! Shopping lists, the foundation (docs/SHOPPING_LISTS.md, sections 4 and 5): the tables are
//! there on both backends and outside the index, they survive what `scripts/rebuild-index.sh`
//! does to a Postgres database, and the switch `[shopping] enabled` answers 403 `feature_off`
//! with `feature: "shopping"` while it is off.
//!
//! The table tests need TEST_DATABASE_URL (they skip without it) and run on both backends; the
//! rebuild test is for PostgreSQL only.

use serde_json::{json, Value};
use simmer::config::Config;
use simmer::db::testing::{self, TempDatabase};
use simmer::db::Pool;
use simmer::features::{ShoppingSettings, UnitHint};
use simmer::service::AppService;

/// Every table of the shopping lists, without its prefix.
const TABLES: &[&str] = &[
    "store",
    "aisle",
    "list",
    "list_recipe",
    "item",
    "item_source",
    "staple",
    "food_aisle",
    "food_conversion",
    "density_confirmed",
    "setting",
    "list_destination",
    "sync_link",
    "item_history",
    "list_write",
    "outbox",
    "outbox_cursor",
    // the entries a list declined (the meal plan, migration 0020)
    "list_plan_declined",
];

async fn db(tag: &str) -> Option<(TempDatabase, Pool)> {
    let Some(base) = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty()) else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return None;
    };
    let db = TempDatabase::create(&base, tag).await?;
    let pool = simmer::db::connect_and_migrate(&db.url).await.unwrap();
    Some((db, pool))
}

/// The name of a table on this backend: `user_state.shopping_x` or `user_state_shopping_x`.
fn table(pool: &Pool, name: &str) -> String {
    pool.pick(&format!("user_state.shopping_{name}"), &format!("user_state_shopping_{name}")).to_string()
}

/// The table names of the shopping lists that exist, without their prefix.
async fn tables(pool: &Pool) -> Vec<String> {
    let sql = pool.pick(
        "SELECT substr(table_name, 10) FROM information_schema.tables WHERE table_schema = 'user_state' AND table_name LIKE 'shopping\\_%' ORDER BY 1",
        "SELECT substr(name, 21) FROM sqlite_master WHERE type = 'table' AND name LIKE 'user\\_state\\_shopping\\_%' ESCAPE '\\' ORDER BY 1",
    );
    testing::strings(pool, sql, &[]).await
}

/// A store, a list on it, a recipe on the list, a line with a source, and a row in the other
/// tables that hold what a household learned: what a rebuild must not lose.
async fn fill(pool: &Pool) {
    let t = |n: &str| table(pool, n);
    let ids = ["11111111-1111-4111-8111-111111111111", "22222222-2222-4222-8222-222222222222", "33333333-3333-4333-8333-333333333333", "44444444-4444-4444-8444-444444444444", "55555555-5555-4555-8555-555555555555", "66666666-6666-4666-8666-666666666666"];
    let [store, aisle, list, lr, item, source] = ids;
    // the casts are for Postgres (the ids are uuid there); SQLite takes the text as it is
    let u = |n: usize| pool.pick(&format!("${n}::uuid"), &format!("${n}")).to_string();
    for (sql, binds) in [
        (format!("INSERT INTO {} (id, name, position) VALUES ({}, 'Corner shop', 0)", t("store"), u(1)), vec![store]),
        (format!("INSERT INTO {} (id, store_id, name, position) VALUES ({}, {}, 'Produce', 1)", t("aisle"), u(1), u(2)), vec![aisle, store]),
        (format!("INSERT INTO {} (id, name, is_default, store_id, created_by) VALUES ({}, 'Groceries', {}, {}, 'alice')", t("list"), u(1), pool.pick("true", "1"), u(2)), vec![list, store]),
        (
            format!("INSERT INTO {} (id, list_id, recipe_id, recipe_title, recipe_revision, servings, base_servings, scale_factor, added_by) VALUES ({}, {}, 'leek-soup', 'Leek soup', 'abc123', 4, 2, 2, 'alice')", t("list_recipe"), u(1), u(2)),
            vec![lr, list],
        ),
        (
            format!("INSERT INTO {} (id, list_id, food_key, name, display_text, aisle_id, total_min, total_max, total_unit, position, added_by) VALUES ({}, {}, 'leek', 'leeks', '6 leeks', {}, 6, 6, NULL, 1, 'alice')", t("item"), u(1), u(2), u(3)),
            vec![item, list, aisle],
        ),
        (format!("INSERT INTO {} (id, item_id, kind, list_recipe_id, base_min, base_max, name) VALUES ({}, {}, 'recipe', {}, 3, 3, 'leeks')", t("item_source"), u(1), u(2), u(3)), vec![source, item, lr]),
        (format!("INSERT INTO {} (food_key, name, synonyms) VALUES ('salt', 'salt', '[\"sea salt\"]')", t("staple")), vec![]),
        (format!("INSERT INTO {} (food_key, aisle_name, source) VALUES ('leek', 'Produce', 'user')", t("food_aisle")), vec![]),
        (format!("INSERT INTO {} (food_key, from_unit, to_unit, factor, source) VALUES ('garlic', 'head', 'clove', 10, 'user')", t("food_conversion")), vec![]),
        (format!("INSERT INTO {} (key, value) VALUES ('skip_staples', 'true')", t("setting")), vec![]),
        (format!("INSERT INTO {} (list_id, change) VALUES ({}, '{{}}')", t("outbox"), u(1)), vec![list]),
    ] {
        testing::execute(pool, &sql, &binds).await;
    }
}

/// What [`fill`] wrote, read back in one line per table.
async fn read_back(pool: &Pool) -> Vec<String> {
    let t = |n: &str| table(pool, n);
    let mut out = vec![];
    for sql in [
        format!("SELECT name FROM {}", t("store")),
        format!("SELECT name FROM {}", t("aisle")),
        format!("SELECT name || ' ' || revision FROM {}", t("list")),
        format!("SELECT recipe_title || ' x' || scale_factor FROM {}", t("list_recipe")),
        format!("SELECT display_text FROM {}", t("item")),
        format!("SELECT kind || ' ' || name FROM {}", t("item_source")),
        format!("SELECT synonyms FROM {}", t("staple")),
        format!("SELECT aisle_name FROM {}", t("food_aisle")),
        format!("SELECT from_unit || '>' || to_unit FROM {}", t("food_conversion")),
        format!("SELECT value FROM {}", t("setting")),
        format!("SELECT change FROM {}", t("outbox")),
    ] {
        out.extend(testing::strings(pool, &sql, &[]).await);
    }
    out
}

#[tokio::test]
async fn the_tables_are_there_on_both_backends_and_outside_the_index() {
    let Some((db, pool)) = db("shop_tables").await else { return };
    let mut want: Vec<String> = TABLES.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(tables(&pool).await, want);
    // nothing is seeded: the service makes the first store, its aisles and the default list
    for n in TABLES {
        assert_eq!(testing::int(&pool, &format!("SELECT count(*) FROM {}", table(&pool, n)), &[]).await, 0, "{n}");
    }
    fill(&pool).await;
    assert_eq!(read_back(&pool).await.len(), 11);
    // a revision starts at 1, a list is not archived, a line not ticked
    assert_eq!(testing::int(&pool, &format!("SELECT revision FROM {}", table(&pool, "item")), &[]).await, 1);
    assert_eq!(testing::int(&pool, &format!("SELECT count(*) FROM {} WHERE archived_at IS NULL", table(&pool, "list")), &[]).await, 1);
    // one default list at most
    let second = format!("INSERT INTO {} (id, name, is_default, created_by) VALUES ('77777777-7777-4777-8777-777777777777', 'Second', {}, 'bob')", table(&pool, "list"), pool.pick("true", "1"));
    assert!(testing::try_execute(&pool, &second, &[]).await.is_err(), "a second default list is refused");
    // the outbox counts up
    let list = "33333333-3333-4333-8333-333333333333";
    let again = format!("INSERT INTO {} (list_id, change) VALUES ({}, '{{}}')", table(&pool, "outbox"), pool.pick("$1::uuid", "$1"));
    testing::execute(&pool, &again, &[list]).await;
    assert_eq!(testing::ints(&pool, &format!("SELECT id FROM {} ORDER BY id", table(&pool, "outbox")), &[]).await, vec![1, 2]);
    // a list takes its recipes, lines and their sources with it; the outbox keeps its rows
    testing::execute(&pool, &format!("DELETE FROM {}", table(&pool, "list")), &[]).await;
    for n in ["list_recipe", "item", "item_source"] {
        assert_eq!(testing::int(&pool, &format!("SELECT count(*) FROM {}", table(&pool, n)), &[]).await, 0, "{n}");
    }
    assert_eq!(testing::int(&pool, &format!("SELECT count(*) FROM {}", table(&pool, "outbox")), &[]).await, 2);
    // a kind, a source or a state it does not know is refused
    let bad = format!("INSERT INTO {} (food_key, aisle_name, source) VALUES ('x', 'Y', 'guess')", table(&pool, "food_aisle"));
    assert!(testing::try_execute(&pool, &bad, &[]).await.is_err());
    pool.close().await;
    db.remove().await;
}

/// `scripts/rebuild-index.sh` drops schema public and migrates again; the shopping lists are in
/// schema user_state and must come through with every row.
#[tokio::test]
async fn the_lists_survive_dropping_and_rebuilding_public() {
    if std::env::var("TEST_DATABASE_URL").is_err() {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    }
    if testing::skip_on_sqlite("DROP SCHEMA public (how a Postgres index is rebuilt); a SQLite file has no schemas, and nothing drops its tables") {
        return;
    }
    let Some((db, pool)) = db("shop_rebuild").await else { return };
    fill(&pool).await;
    let before = read_back(&pool).await;
    assert_eq!(before.len(), 11);

    testing::execute(&pool, "DROP SCHEMA public CASCADE", &[]).await;
    testing::execute(&pool, "CREATE SCHEMA public", &[]).await;
    simmer::db::migrate(&pool).await.expect("the shopping migration reruns against the tables that are still there");
    assert_eq!(read_back(&pool).await, before, "every row is still there");
    // the outbox goes on counting where it was
    testing::execute(&pool, "INSERT INTO user_state.shopping_outbox (list_id, change) VALUES ('33333333-3333-4333-8333-333333333333', '{}')", &[]).await;
    assert_eq!(testing::ints(&pool, "SELECT id FROM user_state.shopping_outbox ORDER BY id", &[]).await, vec![1, 2]);
    // and again: the migration is safe to run any number of times
    simmer::db::migrate(&pool).await.unwrap();
    assert_eq!(tables(&pool).await.len(), TABLES.len());
    pool.close().await;
    db.remove().await;
}

// ----- the switch ------------------------------------------------------------------------------

fn service(tweak: impl FnOnce(&mut Config)) -> AppService {
    const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";
    let mut cfg = Config::for_tests(DEAD_DB);
    tweak(&mut cfg);
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy(DEAD_DB).unwrap().into();
    AppService::from_parts(pool, cfg)
}

#[tokio::test]
async fn off_by_default_and_off_answers_feature_off_for_shopping() {
    let svc = service(|_| {});
    assert!(!svc.shopping_enabled());
    let e = svc.require_shopping().unwrap_err();
    assert_eq!((e.status().as_u16(), e.code()), (403, "feature_off"));
    let body: Value = e.to_json();
    assert_eq!(body["error"]["feature"], "shopping", "{body}");
    assert!(body["error"]["message"].as_str().unwrap().contains("shopping.enabled"), "{body}");
    assert_eq!(svc.shopping_features(), json!({"enabled": false, "unit_hint": "off", "offline": false}));
    assert!(!svc.shopping_offline());

    let svc = service(|c| c.shopping = ShoppingSettings { enabled: true, unit_hint: UnitHint::Us, offline: false });
    assert!(svc.shopping_enabled());
    svc.require_shopping().unwrap();
    assert_eq!(svc.shopping_features(), json!({"enabled": true, "unit_hint": "us", "offline": false}));
    // the lists without a connection: a switch of its own, and only with the lists on
    let svc = service(|c| c.shopping = ShoppingSettings { enabled: true, unit_hint: UnitHint::Off, offline: true });
    assert!(svc.shopping_offline());
    assert_eq!(svc.shopping_features()["offline"], true);
    let svc = service(|c| c.shopping = ShoppingSettings { enabled: false, unit_hint: UnitHint::Off, offline: true });
    assert!(!svc.shopping_offline(), "nothing is kept for lists that are off");
    assert_eq!(svc.shopping_features()["offline"], false);
}

#[test]
fn the_switch_and_the_unit_hint_are_settings() {
    let dir = tempfile::tempdir().unwrap();
    let load = |config: Option<&str>, pairs: &[(&str, &str)]| {
        let path = dir.path().join("config.toml");
        match config {
            Some(text) => std::fs::write(&path, text).unwrap(),
            None => {
                let _ = std::fs::remove_file(&path);
            }
        }
        let mut env: std::collections::HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        env.insert("DATABASE_URL".into(), "postgres://x".into());
        simmer::config::load_from(&simmer::config::load::Options { data_dir: Some(dir.path().to_path_buf()), config: None }, &env).map(|l| l.config)
    };
    // nothing set: off, as an upgrade leaves it
    let c = load(None, &[]).unwrap();
    assert_eq!(c.shopping, ShoppingSettings::default());
    assert!(!c.shopping.enabled);
    assert!(c.ai.shopping, "the AI suggestions follow the other AI switches: on unless set");
    // the file, and a variable over it
    let c = load(Some("version = 1\n[shopping]\nenabled = true\nunit_hint = \"metric\"\n[ai.features]\nshopping = false\n"), &[]).unwrap();
    assert_eq!(c.shopping, ShoppingSettings { enabled: true, unit_hint: UnitHint::Metric, offline: false });
    assert!(!c.ai.shopping);
    let c = load(Some("version = 1\n[shopping]\nenabled = true\n"), &[("SIMMER_SHOPPING_ENABLED", "off"), ("SIMMER_SHOPPING_UNIT_HINT", "us")]).unwrap();
    assert_eq!(c.shopping, ShoppingSettings { enabled: false, unit_hint: UnitHint::Us, offline: false });
    // refused
    let e = load(Some("version = 1\n[shopping]\nunit_hint = \"imperial\"\n"), &[]).unwrap_err().to_string();
    assert!(e.contains("off, metric, us"), "{e}");
    assert!(load(None, &[("SIMMER_SHOPPING_ENABLED", "maybe")]).is_err());
    // check-config says whether they are on
    let summary = |c: &Config| c.feature_summary().into_iter().find(|(what, ..)| *what == "shopping lists").map(|(_, on, _)| on);
    assert_eq!(summary(&load(None, &[]).unwrap()), Some(false));
    assert_eq!(summary(&load(None, &[("SIMMER_SHOPPING_ENABLED", "true")]).unwrap()), Some(true));
}
