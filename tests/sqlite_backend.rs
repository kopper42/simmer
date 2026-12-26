//! The SQLite backend (`src/db/sqlite.rs`, `migrations-sqlite/`): what it does differently
//! from Postgres. Every test makes its own database file in a temporary directory, so these
//! run in every test run, with or without `TEST_DATABASE_URL`. The rest of the suite covers
//! SQLite when it is run with `DEV_BACKEND=sqlite dev/cargo.sh test`.

use std::time::Duration;

use chrono::Utc;
use serde_json::json;
use simmer::db::{self, testing, Pool};
use simmer::error::AppError;
use simmer::models::{IngredientListQuery, ListQuery};
use simmer::service::OpRecord;

const BIN: &str = env!("CARGO_BIN_EXE_simmer");

struct Db {
    dir: tempfile::TempDir,
    url: String,
    pool: Pool,
}

async fn fresh() -> Db {
    let dir = tempfile::tempdir().unwrap();
    let url = testing::sqlite_url_in(dir.path(), "simmer");
    let pool = db::connect_and_migrate(&url).await.expect("create and migrate a new file");
    Db { dir, url, pool }
}

/// Index `files` (path, source) in one transaction, as the indexer does.
async fn index(pool: &Pool, files: &[(&str, &str)]) {
    let mut tx = db::begin(pool).await.unwrap();
    db::lock_index(&mut tx).await.unwrap();
    for (path, source) in files {
        db::index_recipe_in_savepoint(&mut tx, path, source, &db::content_hash(source), Some("c0ffee"), false, None)
            .await
            .unwrap_or_else(|e| panic!("{path}: {e:?}"));
    }
    db::refresh_label_names(&mut tx, false, &[], &[]).await.unwrap();
    db::commit(tx).await.unwrap();
}

async fn search(pool: &Pool, q: &str) -> Vec<String> {
    let list = db::list_recipes(pool, &ListQuery { q: Some(q.into()), ..Default::default() }).await.unwrap_or_else(|e| panic!("search {q:?}: {e}"));
    assert_eq!(list.total as usize, list.recipes.len(), "total of {q:?}");
    list.recipes.into_iter().map(|r| r.path).collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

const RECIPES: &[(&str, &str)] = &[
    (
        "garlic-pasta.cook",
        "---\ntitle: Garlic Pasta\ntags: [quick]\n---\n\nBoil the @spaghetti{200%g}.\n\nFry @garlic{2%cloves} in @olive oil{1%tbsp}.\n",
    ),
    ("tomato-soup.cook", "---\ntitle: Tomato Soup\ntags: [quick, Épicé]\n---\n\nSimmer the @tomatoes{4} with @cream{100%ml}.\n"),
    (
        "creme.cook",
        "---\ntitle: Crème Brûlée\ndescription: A classic DESSERT\ntags: [gluten-free, épicé]\ncategory: Dessert\n---\n\nWhisk @cream{200%ml} and @sugar{50%g}.\n",
    ),
    ("walnut-cake.cook", "---\ntitle: Walnut Cake\n---\n\nFold @walnuts{100%g} into @flour{200%g}. Serve with a little garlic butter.\n"),
    ("rye.cook", "---\ntitle: 100% Rye\n---\n\nMix @rye flour{500%g} and @Crème fraîche{1%tbsp}.\n"),
];

#[tokio::test]
async fn a_new_file_is_created_migrated_and_opened_with_the_right_settings() {
    let db = fresh().await;
    let file = db.dir.path().join("simmer.db");
    assert!(file.is_file(), "the database file was created");
    let sqlite = db.pool.as_sqlite().expect("a sqlite: URL gives the SQLite backend");

    // every table of the starting schema, and the migration is recorded
    let tables = testing::strings(&db.pool, "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'recipes_fts_%' ORDER BY name", &[]).await;
    for t in [
        "identity_diagnostics", "image_files", "index_diagnostics", "ingredients", "operations", "recipe_tags",
        "recipe_source_links", "recipes", "recipes_fts", "repo_state", "search_words", "session_epochs", "tags", "user_state_accounts",
        "user_state_density_cache", "user_state_shopping_list", "user_state_shopping_item", "user_state_shopping_outbox",
        "user_state_meal_plan_entry", "user_state_meal_plan_state", "user_state_shopping_list_plan_declined",
        "user_state_login_known_address",
    ] {
        assert!(tables.iter().any(|x| x == t), "table {t} is missing: {tables:?}");
    }
    assert!(!tables.iter().any(|x| x == "user_state_user_preferences"), "the saved colour themes were dropped (migration 0006): {tables:?}");
    for t in ["cookware", "steps", "timers", "recipe_images"] {
        assert!(!tables.iter().any(|x| x == t), "the unread table {t} was dropped (migration 0010): {tables:?}");
    }
    assert_eq!(testing::int(&db.pool, "SELECT count(*) FROM _sqlx_migrations WHERE success", &[]).await, 13);
    assert_eq!(testing::int(&db.pool, "SELECT max(version) FROM _sqlx_migrations", &[]).await, db::latest_known_migration_of(&db.pool));
    assert_eq!(testing::int(&db.pool, "SELECT count(*) FROM session_epochs WHERE uid = '*' AND epoch > 0", &[]).await, 1, "the global epoch row");

    // WAL, foreign keys and a busy timeout on every connection of the pool
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode").fetch_one(sqlite).await.unwrap();
    assert_eq!(mode, "wal");
    let (mut a, mut b) = (sqlite.acquire().await.unwrap(), sqlite.acquire().await.unwrap());
    for conn in [&mut a, &mut b] {
        let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys").fetch_one(&mut **conn).await.unwrap();
        assert_eq!(fk, 1);
        let busy: i64 = sqlx::query_scalar("PRAGMA busy_timeout").fetch_one(&mut **conn).await.unwrap();
        assert!(busy >= 5_000, "busy timeout {busy} ms");
        // the memory settings (SqliteTuning), here their defaults
        let d = simmer::config::SqliteTuning::default();
        let cache: i64 = sqlx::query_scalar("PRAGMA cache_size").fetch_one(&mut **conn).await.unwrap();
        assert_eq!(cache, -((d.cache_bytes / 1024) as i64), "cache_size in KiB");
        let mmap: i64 = sqlx::query_scalar("PRAGMA mmap_size").fetch_one(&mut **conn).await.unwrap();
        assert_eq!(mmap, d.mmap_bytes as i64);
        let temp: i64 = sqlx::query_scalar("PRAGMA temp_store").fetch_one(&mut **conn).await.unwrap();
        assert_eq!(temp, if d.temp_store_memory { 2 } else { 1 }, "temp_store MEMORY (2) or FILE (1)");
        let wal_limit: i64 = sqlx::query_scalar("PRAGMA journal_size_limit").fetch_one(&mut **conn).await.unwrap();
        assert_eq!(wal_limit, 64 << 20, "the -wal file is cut back to 64 MiB");
    }
    drop((a, b));

    // other values reach every connection
    let tuned = simmer::config::SqliteTuning { cache_bytes: 3 << 20, mmap_bytes: 0, temp_store_memory: false };
    let p = db::connect_and_migrate_with(&testing::sqlite_url_in(db.dir.path(), "tuned"), &tuned).await.unwrap();
    let sq = p.as_sqlite().unwrap();
    let (mut a, mut b) = (sq.acquire().await.unwrap(), sq.acquire().await.unwrap());
    for conn in [&mut a, &mut b] {
        let got: (i64, i64, i64) = (
            sqlx::query_scalar("PRAGMA cache_size").fetch_one(&mut **conn).await.unwrap(),
            sqlx::query_scalar("PRAGMA mmap_size").fetch_one(&mut **conn).await.unwrap(),
            sqlx::query_scalar("PRAGMA temp_store").fetch_one(&mut **conn).await.unwrap(),
        );
        assert_eq!(got, (-3072, 0, 1));
    }
    drop((a, b));
    p.close().await;

    // a second start changes nothing; so do three at once on a brand-new file
    db::migrate(&db.pool).await.unwrap();
    assert_eq!(testing::int(&db.pool, "SELECT count(*) FROM _sqlx_migrations", &[]).await, 13);
    let url2 = testing::sqlite_url_in(db.dir.path(), "second");
    let (p1, p2, p3) = (db::connect(&url2).await.unwrap(), db::connect(&url2).await.unwrap(), db::connect(&url2).await.unwrap());
    let (r1, r2, r3) = tokio::join!(db::migrate(&p1), db::migrate(&p2), db::migrate(&p3));
    r1.unwrap();
    r2.unwrap();
    r3.unwrap();
    assert_eq!(testing::int(&p3, "SELECT count(*) FROM _sqlx_migrations", &[]).await, 13);

    // a file with a migration this binary does not know is refused, untouched
    testing::execute(&db.pool, "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) VALUES (99990001, 'from the future', true, x'00', 0)", &[])
        .await;
    let msg = db::migrate(&db.pool).await.unwrap_err().to_string();
    assert!(msg.contains("newer than this simmer binary"), "{msg}");
}

#[tokio::test]
async fn a_missing_directory_and_an_in_memory_database_are_refused_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite:{}/no/such/dir/simmer.db", dir.path().display());
    let msg = db::connect(&url).await.unwrap_err().to_string();
    assert!(msg.contains("does not exist") && msg.contains("no/such/dir"), "{msg}");
    assert!(!dir.path().join("no").exists(), "no directory is created for a mistyped path");
    for url in ["sqlite::memory:", "sqlite://:memory:", "sqlite:file:x?mode=memory"] {
        let msg = db::connect(url).await.unwrap_err().to_string();
        assert!(msg.contains("in-memory"), "{url}: {msg}");
    }
    // sqlite:// with an absolute path works as well as sqlite:
    let url = format!("sqlite://{}/abs.db", dir.path().display());
    db::connect_and_migrate(&url).await.unwrap();
    assert!(dir.path().join("abs.db").is_file());
}

#[tokio::test]
async fn the_search_box_syntax_is_understood() {
    let db = fresh().await;
    index(&db.pool, RECIPES).await;
    let p = &db.pool;

    // plain words: all must match; words are stemmed and case does not matter
    assert_eq!(search(p, "pasta").await, ["garlic-pasta.cook"]);
    assert_eq!(search(p, "PASTA").await, ["garlic-pasta.cook"]);
    assert_eq!(search(p, "boiling").await, ["garlic-pasta.cook"], "stemming: boiling finds Boil");
    assert_eq!(search(p, "tomato").await, ["tomato-soup.cook"], "stemming: tomato finds tomatoes");
    assert_eq!(search(p, "garlic soup").await, Vec::<String>::new());
    assert_eq!(search(p, "cream sugar").await, ["creme.cook"]);
    // stop words are dropped, as the `english` configuration of Postgres drops them
    assert_eq!(search(p, "the pasta with a").await, ["garlic-pasta.cook"]);
    assert_eq!(search(p, "the and of").await, Vec::<String>::new());

    // or
    assert_eq!(sorted(search(p, "pasta or soup").await), ["garlic-pasta.cook", "tomato-soup.cook"]);
    assert_eq!(sorted(search(p, "pasta OR walnut cake").await), ["garlic-pasta.cook", "walnut-cake.cook"]);
    // quoted phrases
    assert_eq!(search(p, "\"olive oil\"").await, ["garlic-pasta.cook"]);
    assert_eq!(search(p, "\"oil olive\"").await, Vec::<String>::new());
    assert_eq!(search(p, "\"olive oil").await, ["garlic-pasta.cook"], "a missing closing quote");
    // negation, also on its own
    assert_eq!(sorted(search(p, "cream").await), ["creme.cook", "tomato-soup.cook"]);
    assert_eq!(search(p, "cream -tomatoes").await, ["creme.cook"]);
    assert_eq!(sorted(search(p, "flour").await), ["rye.cook", "walnut-cake.cook"]);
    assert_eq!(search(p, "flour -\"rye flour\"").await, ["walnut-cake.cook"]);
    assert_eq!(search(p, "flour -walnuts -\"rye flour\"").await, Vec::<String>::new());
    assert_eq!(sorted(search(p, "-cream").await), ["garlic-pasta.cook", "rye.cook", "walnut-cake.cook"]);
    assert_eq!(sorted(search(p, "pasta or -cream").await), ["garlic-pasta.cook", "rye.cook", "walnut-cake.cook"]);
    // a word with punctuation inside is a phrase of its parts
    assert_eq!(search(p, "gluten-free").await, ["creme.cook"]);

    // rank: a match in the title comes before a match in the steps
    assert_eq!(search(p, "garlic").await, ["garlic-pasta.cook", "walnut-cake.cook"]);
    // without a search text the order is by title
    let all = db::list_recipes(p, &ListQuery::default()).await.unwrap();
    let titles: Vec<&str> = all.recipes.iter().map(|r| r.title.as_str()).collect();
    assert_eq!(titles, ["100% Rye", "Crème Brûlée", "Garlic Pasta", "Tomato Soup", "Walnut Cake"]);
    assert_eq!(all.total, 5);

    // paging keeps the total
    let page = db::list_recipes(p, &ListQuery { q: Some("cream".into()), limit: Some(1), offset: Some(1), ..Default::default() }).await.unwrap();
    assert_eq!((page.total, page.recipes.len()), (2, 1));
}

#[tokio::test]
async fn no_search_text_is_a_syntax_error() {
    let db = fresh().await;
    index(&db.pool, RECIPES).await;
    // everything FTS5 gives a meaning to, and a few things it rejects outright
    let nasty = [
        "\"", "\"\"", "\"\"\"", "'", "''", "(", ")", "()", "(pasta", "pasta)", "((", "*", "pasta*", "*pasta", "^pasta", "^", ":", "title:pasta",
        "nosuchcolumn:pasta", "{title labels}:pasta", "-", "--", "- -", "-\"", "-()", "+pasta", "pasta +", "AND", "OR", "NOT", "NEAR", "pasta AND",
        "AND pasta", "pasta NOT", "NOT pasta", "pasta OR", "or", "or or or", "NEAR(pasta soup, 2)", "NEAR(", "pasta NEAR", "a AND OR b", "\\", "\\\"",
        "%", "_", "100%", "pasta;", "pasta; DROP TABLE recipes", "pasta--", "\0", "pa\0sta", "\u{feff}", "🍝", "🍝 pasta", "ß", "İstanbul", "ǅ",
        "\u{301}", "e\u{301}", "    ", "\t\n", ",", ".", "...", "a.b.c", "x'00'", "?1", "$1", ":name", "@x", "#", "<>", "[]", "{}", "|", "&&", "!",
    ];
    for q in nasty {
        let list = db::list_recipes(&db.pool, &ListQuery { q: Some(q.into()), ..Default::default() }).await;
        assert!(list.is_ok(), "list {q:?}: {:?}", list.err());
        let facets = db::facet_rows(&db.pool, &ListQuery { q: Some(q.into()), ..Default::default() }).await;
        assert!(facets.is_ok(), "facets {q:?}: {:?}", facets.err());
        // the facet rows are the recipes the list finds
        assert_eq!(facets.unwrap().len() as i64, list.unwrap().total, "{q:?}");
        let ingredients = db::list_ingredients(&db.pool, &IngredientListQuery { q: Some(q.into()), limit: None, offset: None }).await;
        assert!(ingredients.is_ok(), "ingredients {q:?}: {:?}", ingredients.err());
    }
    // the longest search text allowed is answered; a longer one is refused, not a syntax error
    let long = "pasta ".repeat(42);
    assert_eq!(search(&db.pool, &long).await, ["garlic-pasta.cook"]);
    let too_long = db::list_recipes(&db.pool, &ListQuery { q: Some("pasta ".repeat(20_000)), ..Default::default() }).await;
    assert!(matches!(too_long, Err(simmer::error::AppError::BadRequest(_))), "{:?}", too_long.err());
    // (SQLite limits the length of a LIKE pattern)
    assert!(db::list_ingredients(&db.pool, &IngredientListQuery { q: Some("x".repeat(60_000)), limit: None, offset: None }).await.unwrap().is_empty());
    // the table is still there
    assert_eq!(db::count_recipes(&db.pool).await.unwrap(), 5);
}

#[tokio::test]
async fn matching_ignores_case_for_letters_outside_ascii_too() {
    let db = fresh().await;
    index(&db.pool, RECIPES).await;
    let p = &db.pool;

    // whole words and word prefixes (the full-text index), in any case
    for q in ["crème", "CRÈME", "Crème", "brûl", "BRÛL", "crè BRÛ"] {
        assert!(search(p, q).await.contains(&"creme.cook".to_string()), "{q:?}");
    }
    // the middle of a word is not a match (docs/MCP.md, "Search")
    for q in ["rème Br", "RÈME BR", "rûlée"] {
        assert_eq!(search(p, q).await, Vec::<String>::new(), "{q:?}");
    }
    // accents are letters of their own, as on Postgres
    assert_eq!(search(p, "creme").await, Vec::<String>::new());
    // the description and the ingredient names are searched the same way
    assert_eq!(search(p, "dessert").await, ["creme.cook"]);
    assert_eq!(search(p, "CLASSIC DESS").await, ["creme.cook"]);
    assert_eq!(search(p, "FRAÎCHE").await, ["rye.cook"]);
    assert_eq!(search(p, "fraî").await, ["rye.cook"]);
    assert_eq!(search(p, "raîch").await, Vec::<String>::new());
    // % and _ in the search text are punctuation: they split words and match nothing alone
    assert!(search(p, "100%").await.contains(&"rye.cook".to_string()));
    assert_eq!(search(p, "0% R").await, Vec::<String>::new());
    assert_eq!(search(p, "%").await, Vec::<String>::new());

    // one label for "Épicé" and "épicé"; the tag filter and the category filter fold case
    let tags = db::list_tags(p, "tag").await.unwrap();
    let spicy: Vec<_> = tags.iter().filter(|t| t.name.to_lowercase() == "épicé").collect();
    assert_eq!(spicy.len(), 1, "{tags:?}");
    assert_eq!(spicy[0].recipes, 2);
    for tag in ["épicé", "Épicé", "ÉPICÉ"] {
        let list = db::list_recipes(p, &ListQuery { tag: Some(tag.into()), ..Default::default() }).await.unwrap();
        assert_eq!(sorted(list.recipes.into_iter().map(|r| r.path).collect()), ["creme.cook", "tomato-soup.cook"], "{tag}");
    }
    let both = db::list_recipes(p, &ListQuery { tags: Some("QUICK, épicé".into()), ..Default::default() }).await.unwrap();
    assert_eq!(both.recipes.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["tomato-soup.cook"]);
    let dessert = db::list_recipes(p, &ListQuery { category: Some("DESSERT".into()), ..Default::default() }).await.unwrap();
    assert_eq!(dessert.recipes.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["creme.cook"]);
    assert_eq!(dessert.recipes[0].categories, ["Dessert"]);
    assert_eq!(dessert.recipes[0].tags.len(), 2);

    // ingredients: filter by name without regard to case, and the substring list
    let by = db::list_recipes(p, &ListQuery { ingredient: Some(" CRÈME FRAÎCHE ".into()), ..Default::default() }).await.unwrap();
    assert_eq!(by.recipes.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(), ["rye.cook"]);
    let found = db::list_ingredients(p, &IngredientListQuery { q: Some("RÈME".into()), limit: None, offset: None }).await.unwrap();
    assert_eq!(found.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["Crème fraîche"]);
    let cream = db::list_ingredients(p, &IngredientListQuery { q: Some("cream".into()), limit: None, offset: None }).await.unwrap();
    assert_eq!((cream[0].name.as_str(), cream[0].uses, cream[0].recipes), ("cream", 2, 2));
}

#[tokio::test]
async fn a_file_the_database_rejects_fails_alone_and_leaves_nothing_behind() {
    let db = fresh().await;
    index(&db.pool, &RECIPES[..1]).await;
    // a rule the test adds: an ingredient called "poison" is refused, after the recipe row
    // and the search row of its file were written
    testing::execute(&db.pool, "CREATE TRIGGER no_poison BEFORE INSERT ON ingredients WHEN NEW.name = 'poison' BEGIN SELECT RAISE(ABORT, 'poison refused'); END", &[]).await;

    let mut tx = db::begin(&db.pool).await.unwrap();
    let bad = "---\ntitle: Bad Stew\ntags: [deadly]\n---\n\nAdd @water{1%l} and @poison{1%drop}.\n";
    let err = match db::index_recipe_in_savepoint(&mut tx, "bad.cook", bad, "b1", None, false, None).await {
        Err(Ok(e)) => e,
        other => panic!("expected this file's error, got {other:?}"),
    };
    assert!(db::is_data_error(&err), "a constraint error is the file's fault: {err}");
    assert!(!db::is_unreachable(&err) && !db::is_search_doc_too_large(&err));
    // the transaction goes on: the next file is indexed and the run commits
    let ok = db::index_recipe_in_savepoint(&mut tx, "soup.cook", RECIPES[1].1, "b2", None, false, None).await;
    assert!(matches!(ok, Ok(db::IndexOutcome::Created)), "{ok:?}");
    db::commit(tx).await.unwrap();

    assert_eq!(testing::strings(&db.pool, "SELECT path FROM recipes ORDER BY path", &[]).await, ["garlic-pasta.cook", "soup.cook"]);
    for (what, sql) in [
        ("ingredients", "SELECT count(*) FROM ingredients WHERE recipe_path = 'bad.cook'"),
        ("labels", "SELECT count(*) FROM tags WHERE name = 'deadly'"),
        ("search rows", "SELECT count(*) FROM recipes_fts WHERE rowid NOT IN (SELECT seq FROM recipes)"),
        ("search hits", "SELECT count(*) FROM recipes_fts WHERE recipes_fts MATCH 'stew'"),
    ] {
        assert_eq!(testing::int(&db.pool, sql, &[]).await, 0, "{what} of the rejected file");
    }

    // other classes: a statement that is wrong is not the data's fault; a file that cannot be
    // opened is unreachable
    let wrong = AppError::from(testing::try_execute(&db.pool, "SELECT * FROM no_such_table", &[]).await.unwrap_err());
    assert!(!db::is_data_error(&wrong) && !db::is_unreachable(&wrong), "{wrong}");
    let unique = AppError::from(testing::try_execute(&db.pool, "INSERT INTO repo_state (key, value) VALUES ('k', 'v'), ('k', 'w')", &[]).await.unwrap_err());
    assert!(db::is_data_error(&unique), "{unique}");
    let foreign = AppError::from(testing::try_execute(&db.pool, "INSERT INTO ingredients (recipe_path, position, name, name_key) VALUES ('none.cook', 0, 'x', 'x')", &[]).await.unwrap_err());
    assert!(db::is_data_error(&foreign), "foreign keys are enforced: {foreign}");
    let dead = testing::dead_pool(&db.pool, Duration::from_millis(300));
    let down = db::ping(&dead).await.unwrap_err();
    assert!(db::is_unreachable(&down) && !db::is_data_error(&down), "{down}");
}

#[tokio::test]
async fn deleting_and_moving_a_recipe_keeps_search_and_child_rows_right() {
    let db = fresh().await;
    index(&db.pool, RECIPES).await;
    let mut tx = db::begin(&db.pool).await.unwrap();
    assert!(db::delete_by_path(&mut tx, "tomato-soup.cook").await.unwrap());
    assert!(db::move_row(&mut tx, "garlic-pasta.cook", "mains/garlic-pasta.cook").await.unwrap());
    db::cleanup_orphan_tags(&mut tx).await.unwrap();
    db::commit(tx).await.unwrap();

    assert_eq!(search(&db.pool, "soup").await, Vec::<String>::new(), "the deleted recipe is not found");
    assert_eq!(search(&db.pool, "spaghetti").await, ["mains/garlic-pasta.cook"], "the moved recipe is found at its new path");
    assert_eq!(testing::int(&db.pool, "SELECT count(*) FROM ingredients WHERE recipe_path = 'mains/garlic-pasta.cook'", &[]).await, 3);
    assert_eq!(testing::int(&db.pool, "SELECT count(*) FROM ingredients WHERE recipe_path IN ('garlic-pasta.cook', 'tomato-soup.cook')", &[]).await, 0);
    assert_eq!(testing::int(&db.pool, "SELECT count(*) FROM recipes_fts", &[]).await, 4);
    // "quick" is still used by the pasta, "Épicé" by the crème; labels are ordered without regard to case
    let tags: Vec<String> = db::list_tags(&db.pool, "tag").await.unwrap().into_iter().map(|t| format!("{}:{}", t.name, t.recipes)).collect();
    assert_eq!(tags, ["gluten-free:1", "quick:1", "Épicé:1"]);

    // the same blob again changes nothing; a new blob replaces the search text
    let mut tx = db::begin(&db.pool).await.unwrap();
    let same = db::index_recipe(&mut tx, "creme.cook", RECIPES[2].1, &db::content_hash(RECIPES[2].1), None, false, None).await.unwrap();
    assert_eq!(same, db::IndexOutcome::Unchanged);
    let new = "---\ntitle: Vanilla Custard\n---\n\nWhisk @milk{200%ml}.\n";
    assert_eq!(db::index_recipe(&mut tx, "creme.cook", new, "new-blob", None, false, None).await.unwrap(), db::IndexOutcome::Updated);
    db::commit(tx).await.unwrap();
    assert_eq!(search(&db.pool, "brûlée").await, Vec::<String>::new());
    assert_eq!(search(&db.pool, "custard").await, ["creme.cook"]);
    assert_eq!(testing::int(&db.pool, "SELECT count(*) FROM recipes_fts", &[]).await, 4);
    let detail = db::get_detail(&db.pool, "creme.cook").await.unwrap();
    assert_eq!(detail.summary.title, "Vanilla Custard");
    assert_eq!(detail.cook_source, new);
    assert!(detail.created_at <= detail.summary.updated_at);
}

#[tokio::test]
async fn two_pools_on_one_file_read_while_one_writes_and_take_turns_writing() {
    let db = fresh().await;
    // a second pool on the same file: what a second process (the CLI, `mcp-stdio`) is
    let other = db::connect_and_migrate(&db.url).await.unwrap();
    index(&db.pool, &RECIPES[..1]).await;
    assert_eq!(db::count_recipes(&other).await.unwrap(), 1);

    // while one pool holds a write transaction, both pools read the state before it ...
    let mut tx = db::begin(&db.pool).await.unwrap();
    db::lock_index(&mut tx).await.unwrap();
    db::index_recipe(&mut tx, RECIPES[1].0, RECIPES[1].1, "b", None, false, None).await.unwrap();
    db::set_state(&mut tx, "indexed_head", "abc").await.unwrap();
    assert_eq!(db::count_recipes(&other).await.unwrap(), 1, "the other pool does not see uncommitted rows");
    assert_eq!(db::count_recipes(&db.pool).await.unwrap(), 1, "nor does the writer's own pool, and it does not wait for itself");
    assert_eq!(db::get_state(&db.pool, "indexed_head").await.unwrap(), None);
    assert_eq!(search(&other, "soup").await, Vec::<String>::new());

    // ... and a write from the other pool waits for the commit instead of failing
    let waiting = {
        let other = other.clone();
        tokio::spawn(async move { db::epochs::bump_user(&other, "alice").await.unwrap() })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!waiting.is_finished(), "the second writer waits for the write lock");
    db::commit(tx).await.unwrap();
    assert_eq!(waiting.await.unwrap(), 1);
    assert_eq!(db::count_recipes(&other).await.unwrap(), 2);
    assert_eq!(search(&other, "soup").await, ["tomato-soup.cook"]);

    // transactions from both pools, and several from one pool, take turns: none fails
    let mut tasks = vec![];
    for i in 0..12 {
        let pool = if i % 2 == 0 { db.pool.clone() } else { other.clone() };
        tasks.push(tokio::spawn(async move {
            let mut tx = db::begin(&pool).await?;
            db::lock_index(&mut tx).await?;
            let n: i64 = db::get_state_conn(&mut tx, "counter").await?.and_then(|v| v.parse().ok()).unwrap_or(0);
            tokio::time::sleep(Duration::from_millis(20)).await;
            db::set_state(&mut tx, "counter", &(n + 1).to_string()).await?;
            db::commit(tx).await
        }));
    }
    for t in tasks {
        t.await.unwrap().expect("a writer that had to wait");
    }
    assert_eq!(db::get_state(&db.pool, "counter").await.unwrap().as_deref(), Some("12"), "no update was lost");

    // a transaction that is dropped is rolled back and frees the write lock
    let mut tx = db::begin(&db.pool).await.unwrap();
    db::set_state(&mut tx, "counter", "999").await.unwrap();
    drop(tx);
    let mut tx = db::begin(&other).await.unwrap();
    assert_eq!(db::get_state_conn(&mut tx, "counter").await.unwrap().as_deref(), Some("12"));
    db::commit(tx).await.unwrap();
}

/// Run the real binary on the database file `url`.
fn cli(url: &str, home: &std::path::Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(BIN)
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("DATABASE_URL", url)
        .env("REPO_DIR", home.join("no-clone"))
        .env("RUST_LOG", "warn")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

#[tokio::test]
async fn a_second_process_works_on_the_same_file() {
    use simmer::accounts;
    let dir = tempfile::tempdir().unwrap();
    let url = testing::sqlite_url_in(dir.path(), "shared");

    // the binary creates and migrates a file that does not exist yet
    let out = cli(&url, dir.path(), &["export-user-state"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let empty: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(empty["accounts"], json!([]));
    assert!(empty.get("user_preferences").is_none(), "{empty}");
    assert!(dir.path().join("shared.db").is_file());

    // this process writes with the file open in WAL mode; the other process sees it
    let pool = db::connect_and_migrate(&url).await.unwrap();
    accounts::create(&pool, "bob", "password-bob", "user").await.unwrap();
    accounts::create(&pool, "alice", "password-alice", "admin").await.unwrap();
    let out = cli(&url, dir.path(), &["export-user-state"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let rows = doc["accounts"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| (r["name"].as_str().unwrap(), r["role"].as_str().unwrap())).collect::<Vec<_>>(), [("alice", "admin"), ("bob", "user")]);
    for r in rows {
        let at = r["updated_at"].as_str().unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(at).is_ok() && at.ends_with("+00:00"), "{at}");
    }

    // the other process writes while this one holds a write transaction: it waits its turn
    let file = dir.path().join("state.json");
    let mut edited = doc.clone();
    edited["accounts"][1]["role"] = json!("admin");
    let mut carol = doc["accounts"][1].clone();
    carol["name"] = json!("carol");
    edited["accounts"].as_array_mut().unwrap().push(carol);
    // the saved colour themes of an older export are ignored
    edited["user_preferences"] = json!([{ "uid": "bob", "prefs": { "palette": "plum" }, "updated_at": null }]);
    std::fs::write(&file, edited.to_string()).unwrap();
    let mut tx = db::begin(&pool).await.unwrap();
    db::set_state(&mut tx, "held", "1").await.unwrap();
    let import = {
        let (url, home, file) = (url.clone(), dir.path().to_path_buf(), file.clone());
        tokio::task::spawn_blocking(move || cli(&url, &home, &["import-user-state", file.to_str().unwrap()]))
    };
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!import.is_finished(), "the import waits for the write lock of this process");
    db::commit(tx).await.unwrap();
    let out = import.await.unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let mut report = serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap();
    // the export has the (empty) shopping lists too since user-state version 4
    assert!(report.as_object_mut().unwrap().remove("shopping").is_some_and(|s| s["skipped"] == 0), "{report}");
    assert_eq!(report, json!({ "accounts": 3, "accounts_inserted": 1, "accounts_updated": 2, "preferences_ignored": 1 }));

    // and this process sees what the other one wrote, timestamps of the file kept
    let again = simmer::user_state::export(&pool).await.unwrap();
    assert_eq!(again["accounts"][0], doc["accounts"][0], "alice came back exactly, timestamps included");
    assert_eq!((&again["accounts"][1]["role"], &again["accounts"][1]["updated_at"]), (&json!("admin"), &doc["accounts"][1]["updated_at"]));
    assert_eq!(again["accounts"][2]["name"], "carol");
}

#[tokio::test]
async fn epochs_and_the_operations_cache_keep_time_and_counters() {
    use simmer::db::{epochs, operations};
    let db = fresh().await;
    let p = &db.pool;

    // session epochs: a user starts at 1; the global one starts at a random value
    assert_eq!(epochs::bump_user(p, "alice").await.unwrap(), 1);
    assert_eq!(epochs::bump_user(p, "alice").await.unwrap(), 2);
    let before: std::collections::HashMap<String, i64> = epochs::read(p, "alice", "*").await.unwrap().into_iter().collect();
    assert_eq!(before["alice"], 2);
    assert!(before["*"] >= 1 && before["*"] <= 9_000_000_000_000_000, "{before:?}");
    assert_eq!(epochs::bump_global(p, "*").await.unwrap(), before["*"] + 1);
    epochs::create_global(p, "*").await.unwrap();
    assert_eq!(epochs::read(p, "nobody", "*").await.unwrap(), [("*".to_string(), before["*"] + 1)], "create leaves an existing row alone");
    testing::execute(p, "DELETE FROM session_epochs WHERE uid = '*'", &[]).await;
    let fresh_global = epochs::bump_global(p, "*").await.unwrap();
    assert!((1..=9_000_000_000_000_000).contains(&fresh_global));

    // the operations cache: found within the window, by commit time
    let rec = |id: &str, days_ago: i64| OpRecord {
        op_id: id.into(),
        caller: "bearer".into(),
        op_type: "create".into(),
        request_hash: "h".into(),
        commit: "c".into(),
        committed_at: Utc::now() - chrono::Duration::days(days_ago),
        path: Some("a.cook".into()),
        revision: None,
    };
    let new = rec("new", 0);
    operations::insert(p, &new).await.unwrap();
    operations::insert(p, &rec("old", 40)).await.unwrap();
    operations::insert(p, &rec("new", 40)).await.unwrap();
    assert!(operations::is_recent(p, "new", 30).await.unwrap(), "the first record of an id is kept");
    assert!(!operations::is_recent(p, "old", 30).await.unwrap());
    assert!(operations::is_recent(p, "old", 60).await.unwrap());
    assert!(operations::get(p, "old", 30).await.unwrap().is_none());
    let got = operations::get(p, "new", 30).await.unwrap().expect("cached");
    assert_eq!((got.caller.as_str(), got.path.as_deref(), got.revision.as_deref()), ("bearer", Some("a.cook"), None));
    assert_eq!(got.committed_at.timestamp_micros(), new.committed_at.timestamp_micros(), "the commit time comes back to the microsecond");
    operations::delete_older_than(p, 30).await.unwrap();
    assert_eq!(testing::strings(p, "SELECT op_id FROM operations", &[]).await, ["new"]);
    operations::delete(p, "new").await.unwrap();
    assert_eq!(testing::int(p, "SELECT count(*) FROM operations", &[]).await, 0);
}

#[tokio::test]
async fn label_names_definitions_and_identity_rows_are_written_as_on_postgres() {
    let db = fresh().await;
    let files: Vec<(String, String)> = [("a", "Main Course"), ("b", "main course"), ("c", "main course"), ("d", "MAIN COURSE"), ("e", "Main Course")]
        .iter()
        .map(|(n, c)| (format!("{n}.cook"), format!("---\ntitle: {n}\ncategory: {c}\ntags: [Vegan]\n---\n\nStir.\n")))
        .collect();
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
    index(&db.pool, &refs).await;
    // the most used spelling names the label; a tie goes to the one that sorts first by code point
    let cats = db::list_tags(&db.pool, "category").await.unwrap();
    assert_eq!(cats.iter().map(|t| (t.name.as_str(), t.recipes)).collect::<Vec<_>>(), [("Main Course", 5)]);

    // a name that is defined in the definitions file is left alone, whatever the recipes say
    testing::execute(&db.pool, "UPDATE tags SET name = 'main course' WHERE kind = 'category'", &[]).await;
    let mut tx = db::begin(&db.pool).await.unwrap();
    db::refresh_label_names(&mut tx, false, &[], &["Main Course".to_string()]).await.unwrap();
    identity_rows(&mut tx).await;
    db::commit(tx).await.unwrap();
    assert_eq!(db::list_tags(&db.pool, "category").await.unwrap()[0].name, "main course", "a defined label keeps its name");
    let mut tx = db::begin(&db.pool).await.unwrap();
    db::refresh_label_names(&mut tx, false, &[], &[]).await.unwrap();
    db::commit(tx).await.unwrap();
    assert_eq!(db::list_tags(&db.pool, "category").await.unwrap()[0].name, "Main Course");
    let diags = db::list_identity_diagnostics(&db.pool).await.unwrap();
    assert_eq!(diags.len(), 1);
    assert_eq!((diags[0].path.as_str(), diags[0].recipe_id, diags[0].paths.clone()), ("a.cook", Some(db::recipe_id("a.cook")), vec!["a.cook".to_string(), "b.cook".to_string()]));

    let spellings = db::label_spellings(&db.pool, &["a.cook"], None, &|_, _| true).await.unwrap();
    let mut got: Vec<(String, String, i64, bool)> = spellings.into_iter().map(|s| (s.kind, s.spelling, s.n, s.defined)).collect();
    got.sort();
    assert_eq!(
        got,
        [
            ("category".to_string(), "MAIN COURSE".to_string(), 1, false),
            ("category".to_string(), "Main Course".to_string(), 1, false),
            ("category".to_string(), "main course".to_string(), 2, false),
            ("tag".to_string(), "Vegan".to_string(), 4, false),
        ]
    );
    let by_use = db::labels_by_use(&db.pool).await.unwrap();
    assert_eq!(by_use, [("category".to_string(), "Main Course".to_string(), false), ("tag".to_string(), "Vegan".to_string(), false)]);

    // reads that take lists of paths, and the duplicate check's view of the metadata
    let links = db::recipe_links(&db.pool, &["a.cook".to_string(), "zzz.cook".to_string(), "c.cook".to_string()]).await.unwrap();
    let mut found: Vec<&str> = links.keys().map(String::as_str).collect();
    found.sort();
    assert_eq!(found, ["a.cook", "c.cook"]);
    assert_eq!(links["a.cook"].id, db::recipe_id("a.cook"));
    index(&db.pool, &[("src.cook", "---\ntitle: Sourced\nSource URL: https://example.org/x\nauthor: [Ann, Bob]\n---\n\nStir.\n")]).await;
    let dups = db::duplicate_candidates(&db.pool, Some("a.cook"), "sourced", None, &["example.org/x".to_string()]).await.unwrap();
    assert_eq!(dups.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(), ["src.cook"], "only the recipes that can match");
    let src = dups.iter().find(|d| d.path == "src.cook").unwrap();
    assert_eq!(src.links, [Some("https://example.org/x".to_string())]);
    let detail = db::get_detail(&db.pool, "src.cook").await.unwrap();
    assert_eq!(detail.summary.author.as_deref(), Some("Ann, Bob"), "the author column: the items of a list");
    assert_eq!(db::resolve(&db.pool, &db::recipe_id("src.cook").to_string()).await.unwrap(), "src.cook");
    assert_eq!(db::resolve(&db.pool, "src").await.unwrap(), "src.cook");
}

/// The identity statements that take lists: states by path, a diagnostic with its paths, ids by path.
async fn identity_rows(tx: &mut db::Tx) {
    let mut ids = std::collections::HashMap::new();
    ids.insert("a.cook".to_string(), simmer::identity::IdState::Unique);
    db::set_id_states(tx, &ids).await.unwrap();
    let d = db::IdentityDiag {
        path: "a.cook".into(),
        class: db::IDDIAG_CONFLICT,
        severity: "error",
        recipe_id: Some(db::recipe_id("a.cook")),
        paths: vec!["a.cook".into(), "b.cook".into()],
        winner: None,
        message: "two files".into(),
    };
    db::replace_identity_diagnostics(tx, &[d], "c0ffee").await.unwrap();
    let rows = db::identity_of_paths(tx, &["a.cook".to_string(), "nope.cook".to_string()]).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].0.as_str(), rows[0].1), ("a.cook", None), "a path-derived id is not a persistent one");
}
