//! Database access: every query the server runs is in this module, for PostgreSQL and for
//! a local SQLite file. [`connect`] picks the backend from the database URL
//! (`postgres://...` or `sqlite:<file>`).
//!
//! The rest of the crate calls the functions here and names no `sqlx` type: it uses [`Pool`],
//! [`Tx`], [`Conn`] and [`PoolConn`], [`connect_and_migrate`], [`begin`] / [`commit`] /
//! [`acquire`], and the error tests [`is_data_error`], [`is_search_doc_too_large`] and
//! [`is_unreachable`]. (`crate::error::AppError::Db` wraps `sqlx::Error`.)
//!
//! * this file: connecting and migrating, the index writer, recipe reads, tags, ingredients
//! * [`checks`] (re-exported here): reads for references, duplicates, label spellings, drafts
//! * [`operations`]: the operations cache
//! * [`epochs`]: session epochs
//! * [`accounts`]: the local accounts (the `user_state` schema)
//! * [`densities`]: the density cache of weight conversion (the `user_state` schema)
//! * [`known_logins`]: where each user name logged in from, for the login limit (the `user_state` schema)
//! * [`shopping`]: the shopping lists, their lines, staples, aisles and the record of their
//!   writes (the `user_state` schema)
//! * [`meal_plan`]: the meal plan's entries and its change counter (the `user_state` schema)
//! * [`shopping_export`]: the shopping tables read and written whole, for the user-state
//!   export and the backup archive
//! * `backend`: the two backends behind the types above; `sqlite`: what SQLite does
//!   differently (with the list of equivalents); `fts`: the search-box query, written for
//!   FTS5 and for `to_tsquery`; [`search_words`]: the vocabulary that completes a typed
//!   fragment to whole words;
//!   `sqlite_backup`: the copy of a SQLite file made before a migration changes it
//! * `testing`: what the tests need to run their own statements on either backend. Only
//!   with the Cargo feature `testing`, which the tests and examples switch on by themselves
//!   (Cargo.toml); a normal build does not have the module
//!
//! # How a function serves both backends
//!
//! A statement that reads the same on both is written once, inside `on_pool!` or `on_conn!`
//! (the body is compiled for each driver); where only the text differs, `pick` chooses it.
//! A function that needs a Postgres construct keeps its Postgres code here unchanged and
//! starts by handing the SQLite case to its counterpart in `sqlite`. Rows are read with
//! `RowX`, so each row is mapped to its struct once. A new query must be given both forms;
//! `DEV_BACKEND=sqlite dev/cargo.sh test` runs the suite on SQLite.
//!
//! # Postgres-specific constructs (each has its SQLite equivalent in `sqlite`)
//!
//! * Full-text search. Column `recipes.search_doc tsvector` with a GIN index; built with
//!   `setweight(to_tsvector('english', ..), 'A'|'B'|'C') || ..` in [`index_recipe`]; matched
//!   with `@@ to_tsquery('english', $1)` in [`list_recipes`] and [`facet_rows`], the query
//!   text written by `fts::tsquery_with` (whole words and word prefixes, `:*`, a fragment also
//!   completed to whole words from [`search_words`]); ranked with
//!   `ts_rank` and the same query in [`list_recipes`]. The 1 MB tsvector limit (SQLSTATE 54000,
//!   message contains "tsvector") is what [`is_search_doc_too_large`] detects and
//!   [`SEARCH_DOC_LIMIT_BYTES`] works around.
//! * `jsonb`. Columns `recipes.metadata`, `recipes.body`, `steps.segments`,
//!   bound and read as `serde_json::Value`
//!   ([`index_recipe`], [`get_detail`]). Functions and operators: `jsonb_each`,
//!   `jsonb_typeof`, `jsonb_array_elements`, `#>> '{}'` (`recipes.author`, written by
//!   [`index_recipe`] and migration 0012; [`duplicate_candidates`]);
//!   `json_build_object` (`image_info` of `SUMMARY_COLS`).
//! * Arrays. Column `identity_diagnostics.paths text[]` ([`insert_identity_diagnostic`],
//!   [`list_identity_diagnostics`]). Array parameters with `= ANY($n)`: [`picture_info`],
//!   [`refresh_label_names`], [`identity_of_paths`], [`set_id_states`], [`list_recipes`]
//!   (with `cardinality($3)`), [`project_definitions`], [`recipe_links`],
//!   [`duplicate_candidates`], [`label_spellings`], [`search_words::expansions`]; with `<> ALL($1)`:
//!   [`label_spellings`]. Array results: `array_agg(.. ORDER BY ..)` with `COALESCE(.., '{}')`
//!   (`SUMMARY_COLS`: `id_conflict_paths`, `tags`, `categories`; [`facet_rows`]) and
//!   `ARRAY(SELECT ..)` ([`duplicate_candidates`]). `UNNEST(..) WITH ORDINALITY` of several
//!   array parameters, one per column, to insert many rows in one statement: [`index_recipe`]
//!   (child rows; SQLite writes multi-row `VALUES` instead).
//! * Data-modifying `WITH` (several `DELETE`s or `INSERT`s in one statement): [`index_recipe`]
//!   (old child rows, new child rows and labels; SQLite runs one statement per table).
//! * `ILIKE` with backslash escapes from `like_pattern`: [`list_ingredients`].
//! * `DISTINCT ON` and `UPDATE .. FROM` over a CTE: [`refresh_label_names`].
//! * `COLLATE "C"` (code-point order): [`list_diagnostics`], [`refresh_label_names`],
//!   [`id_claims`], [`list_identity_diagnostics`], `SUMMARY_COLS`, [`resolve`],
//!   [`duplicate_candidates`], [`labels_by_use`].
//! * `ON CONFLICT`. `DO UPDATE` with `EXCLUDED`: [`set_state`], [`index_recipe`] (recipes),
//!   `upsert_diagnostic`, [`insert_identity_diagnostic`], [`project_definitions`],
//!   [`epochs::bump_user`], [`epochs::bump_global`]. On the expression index `(kind, lower(name))`:
//!   [`index_recipe`] (tags, `DO NOTHING`), [`project_definitions`]. `DO NOTHING`: [`index_recipe`]
//!   (recipe_tags, no target), [`epochs::create_global`], [`operations::insert`].
//! * `RETURNING`: [`index_recipe`] (ids of new labels, inside the `WITH`), [`epochs::bump_user`], [`epochs::bump_global`].
//! * The `user_state` schema (schema-qualified table, untouched by `DROP SCHEMA public`):
//!   everything in [`accounts`] and [`densities`].
//! * Advisory locks: `pg_advisory_xact_lock` in [`lock_index`] (key [`INDEX_LOCK_KEY`]);
//!   sqlx's own advisory lock around the migrations in [`migrate`].
//! * Catalog: `to_regclass('_sqlx_migrations')` and a read of `_sqlx_migrations` in
//!   `check_schema_not_newer`.
//! * Time. `timestamptz` columns read as `chrono::DateTime<Utc>` (`recipes.created_at` /
//!   `updated_at`, `index_diagnostics.recorded_at`, `operations.committed_at`). `now()` in
//!   [`set_state`], [`index_recipe`], `upsert_diagnostic`, [`epochs::bump_user`],
//!   [`epochs::bump_global`]; `now() - make_interval(days => $n)` in
//!   [`operations::is_recent`], [`operations::get`], [`operations::delete_older_than`].
//! * `uuid` columns (`recipes.id`, `identity_diagnostics.recipe_id`) and a `$2::uuid` cast
//!   ([`label_spellings`]). Ids are made in Rust (`crate::identity`), never in SQL.
//! * Random numbers: `(floor(random() * 9e15))::bigint + 1` in [`epochs::create_global`] and
//!   [`epochs::bump_global`].
//! * Savepoints (a nested sqlx transaction): [`index_recipe_in_savepoint`]. Needed because
//!   a failed statement aborts a Postgres transaction.
//! * SQLSTATE classes 22, 23 and 54 in [`is_data_error`]; text columns refuse a NUL byte
//!   (checked before the insert in [`index_recipe`]).
//! * Smaller things: `count(*) OVER()` ([`list_recipes`]); `IS DISTINCT FROM`
//!   ([`duplicate_candidates`]); `$n::text IS NULL` parameter casts ([`list_recipes`],
//!   [`facet_rows`], [`list_ingredients`]); `count(*)::bigint`
//!   ([`label_spellings`]); `unnest` of two array parameters with `CROSS JOIN LATERAL (..
//!   LIMIT ..)`, a range on a `COLLATE "C"` key ([`search_words::expansions`]; SQLite:
//!   `row_number() OVER (PARTITION BY ..)` over `json_each`); `string_agg`, `btrim(.., E'..')`, `translate`, `NULLIF`
//!   (`recipes.author` in [`index_recipe`]); boolean columns used as conditions (`WHERE stale`, `t.declared`,
//!   `t.is_thumb`) and ordering by a boolean expression ([`list_diagnostics`], [`resolve`]);
//!   `DELETE FROM tags t` / `UPDATE tags t` with a table alias ([`cleanup_orphan_tags`],
//!   [`refresh_label_names`]); `GROUP BY t.id` selecting other columns of `t`
//!   ([`list_tags`]); `ON UPDATE CASCADE` on `recipe_path` ([`move_row`] relies on it);
//!   `serial` / `bigserial` keys (`tags.id` is read as `i32`).

use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::cooklang::{Recipe, Section};
use crate::error::{AppError, AppResult};
use crate::models::*;

/// Version of the parser + index row format. Bump it whenever a change to `cooklang::parse`,
/// `Recipe::derive` or the rows written by [`index_recipe`] means existing rows must be
/// rebuilt even though no recipe blob changed. When the value stored in `repo_state`
/// (key `index_format_version`) differs, the next reindex is a full, forced one.
/// 9: picture files whose first bytes do not match their extension get no `image_files` row.
/// 10: `recipes.author`, `title_norm`, `title_norm_stripped` and `recipe_source_links` (migration 0012).
/// 11: `search_words`, the vocabulary that completes a typed fragment (migration 0013).
/// 12: `recipes.adapted_from`, the original a variation names (migration 0014; SQLite 0005).
pub const INDEX_FORMAT_VERSION: i32 = 12;

// Diagnostic classes (`index_diagnostics.class`). Severity `error` unless noted.
/// The path is refused by `safe_rel_path` (dot/hidden components, backslash, NUL).
pub const DIAG_REJECTED_PATH: &str = "rejected_path";
/// A symbolic link, submodule or other non-regular entry named `*.cook`.
pub const DIAG_NOT_REGULAR: &str = "not_regular_file";
/// The blob is larger than `INDEX_MAX_FILE_BYTES` (never read).
pub const DIAG_TOO_LARGE: &str = "too_large";
pub const DIAG_INVALID_UTF8: &str = "invalid_utf8";
pub const DIAG_NUL_BYTE: &str = "nul_byte";
/// The parser refused the file.
pub const DIAG_PARSE: &str = "parse";
/// A database statement failed because of this file's data.
pub const DIAG_DATABASE: &str = "database";
/// Severity `warning`: indexed, but the search document was truncated to fit Postgres.
pub const DIAG_SEARCH_TRUNCATED: &str = "search_truncated";

/// Budget for the text fed to `to_tsvector` when the full text does not fit Postgres's
/// tsvector limit (1 MB). The retry truncates the search text to this many bytes in total.
pub const SEARCH_DOC_LIMIT_BYTES: usize = 256 * 1024;

/// Key of the Postgres advisory lock that serializes every writer of the index projection.
pub const INDEX_LOCK_KEY: i64 = 0x7265_6369_7065_0001;

pub use crate::identity::UUID_NAMESPACE;

/// The path-derived id of `path` (UUID v5 of the raw repo path in [`UUID_NAMESPACE`]): the
/// id of an un-normalised file. A file with a persistent `id` in its metadata is identified
/// by that instead; see [`crate::identity`].
pub fn recipe_id(path: &str) -> Uuid {
    crate::identity::path_id(path)
}

// Identity diagnostic classes (`identity_diagnostics.class`).
pub const IDDIAG_CONFLICT: &str = "id_conflict";
pub const IDDIAG_SHADOWED: &str = "id_shadowed";
pub const IDDIAG_INVALID: &str = "id_invalid";
pub const IDDIAG_MOVED_UNNORMALISED: &str = "moved_unnormalised";

pub fn content_hash(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Run `$body` with `$p` bound to the sqlx pool of either backend. The body is compiled once
/// per backend, so it may only use what both drivers offer: for statements whose text is the
/// same on both (or chosen with `pick`).
macro_rules! on_pool {
    ($pool:expr, |$p:ident| $body:expr) => {
        match $pool {
            $crate::db::Pool::Pg($p) => $body,
            $crate::db::Pool::Sqlite(db) => {
                let $p = &db.pool;
                $body
            }
        }
    };
}

/// As `on_pool!`, for a [`Conn`]: `$c` is the driver connection (`&mut`).
macro_rules! on_conn {
    ($conn:expr, |$c:ident| $body:expr) => {
        match $conn.kind() {
            $crate::db::backend::ConnRef::Pg($c) => $body,
            $crate::db::backend::ConnRef::Sqlite($c) => $body,
        }
    };
}

pub mod accounts;
pub mod densities;
pub mod epochs;
pub mod known_logins;
pub mod meal_plan;
pub mod meal_plan_export;
pub mod meal_plan_feed;
pub mod operations;
pub mod probe;
pub mod shopping;
pub mod shopping_export;
pub mod shopping_sync;

mod checks;
pub use checks::*;

mod backend;
mod fts;
#[cfg(feature = "testing")]
pub mod index_legacy;
mod index_write;
pub use index_write::{index_recipe, index_recipe_in_savepoint, index_recipe_in_savepoint_with, index_recipe_with, prior_rows, PriorRow};
pub mod search_words;
mod sqlite;
mod sqlite_backup;
#[cfg(feature = "testing")]
pub mod testing;

pub use backend::{Backend, Conn, Pool, PoolConn, SqliteDb, Tx};
use backend::{ConnInner, ConnRef, RowX};

/// Connect and run the migrations: what a process does at start-up.
pub async fn connect_and_migrate(url: &str) -> AppResult<Pool> {
    connect_and_migrate_with(url, &crate::config::SqliteTuning::default()).await
}

/// [`connect_and_migrate`] with the SQLite connection settings of the configuration
/// (`Config::sqlite`; ignored for PostgreSQL).
pub async fn connect_and_migrate_with(url: &str, sqlite: &crate::config::SqliteTuning) -> AppResult<Pool> {
    let pool = connect_with(url, sqlite).await?;
    migrate(&pool).await?;
    Ok(pool)
}

/// Start a transaction (the default isolation level).
///
/// On SQLite this is `BEGIN IMMEDIATE`: the transaction takes the write lock of the file at
/// once, so it can never fail half-way because another writer got in first, and
/// [`lock_index`] has nothing left to do. One transaction of this process writes at a time
/// (the others wait here, for as long as it takes, like the Postgres advisory lock); a
/// writer in another process is waited for up to the busy timeout. Statements run on the
/// pool while a transaction is open read the state before it, as on Postgres.
pub async fn begin(pool: &Pool) -> AppResult<Tx> {
    Ok(Tx(Conn(match pool {
        Pool::Pg(p) => ConnInner::PgTx(p.begin().await?),
        Pool::Sqlite(db) => {
            let guard = db.writer.clone().lock_owned().await;
            ConnInner::SqliteTx(db.pool.begin_with("BEGIN IMMEDIATE").await?, guard)
        }
    })))
}

pub async fn commit(tx: Tx) -> AppResult<()> {
    match tx.0.0 {
        ConnInner::PgTx(t) => t.commit().await?,
        ConnInner::SqliteTx(t, _guard) => t.commit().await?,
        ConnInner::PgPooled(_) | ConnInner::SqlitePooled(_) => {}
    }
    Ok(())
}

/// Take one connection out of the pool.
pub async fn acquire(pool: &Pool) -> AppResult<PoolConn> {
    Ok(PoolConn(Conn(match pool {
        Pool::Pg(p) => ConnInner::PgPooled(p.acquire().await?),
        Pool::Sqlite(db) => ConnInner::SqlitePooled(db.pool.acquire().await?),
    })))
}

/// Does the database answer?
pub async fn ping(pool: &Pool) -> AppResult<()> {
    on_pool!(pool, |p| sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(p).await)?;
    Ok(())
}

/// Is this a database error caused by the data of the row being written (a value the
/// database cannot store, a constraint, a size limit), as opposed to a connection, resource
/// or transaction-state error?
pub fn is_data_error(e: &AppError) -> bool {
    match e {
        AppError::Db(sqlx::Error::Database(d)) => match sqlite::primary_code(d.as_ref()) {
            Some(code) => sqlite::is_data_code(code),
            None => {
                let code = d.code().map(|c| c.to_string()).unwrap_or_default();
                // 22 data exception, 23 integrity constraint, 54 program limit exceeded
                code.starts_with("22") || code.starts_with("23") || code.starts_with("54")
            }
        },
        AppError::Db(sqlx::Error::Encode(_)) => true,
        _ => false,
    }
}

/// Did [`index_recipe`] fail because the search document is larger than the database
/// accepts? (Retry with a `search_limit`.)
///
/// Postgres: the tsvector limit. SQLite has no limit of its own for the search text; the
/// only size limit is the one for any string or row (`SQLITE_TOOBIG`, 1 GB by default),
/// which is answered the same way: a retry with the short search text either fits or fails
/// again and is then recorded as this file's error.
pub fn is_search_doc_too_large(e: &AppError) -> bool {
    match e {
        AppError::Db(sqlx::Error::Database(d)) => match sqlite::primary_code(d.as_ref()) {
            Some(code) => code == sqlite::SQLITE_TOOBIG,
            None => d.code().as_deref() == Some("54000") && d.message().contains("tsvector"),
        },
        _ => false,
    }
}

/// Is this a failure to reach the database at all (no connection to be had)? On SQLite
/// also: the file cannot be opened, or is not a database.
pub fn is_unreachable(e: &AppError) -> bool {
    match e {
        AppError::Db(sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed | sqlx::Error::Io(_) | sqlx::Error::Tls(_)) => true,
        AppError::Db(sqlx::Error::Database(d)) => sqlite::primary_code(d.as_ref()).is_some_and(sqlite::is_unreachable_code),
        _ => false,
    }
}

/// Open the database `url` names: `postgres://...`, or `sqlite:<file>` for a local SQLite
/// file (created when it does not exist; see [`sqlite::connect`]).
pub async fn connect(url: &str) -> AppResult<Pool> {
    connect_with(url, &crate::config::SqliteTuning::default()).await
}

/// Connections a SQLite pool opens at most (each with its own page cache, `SQLITE_CACHE_BYTES`).
pub const SQLITE_MAX_CONNECTIONS: u32 = 8;

/// [`connect`] with the given SQLite connection settings (ignored for PostgreSQL).
pub async fn connect_with(url: &str, sqlite: &crate::config::SqliteTuning) -> AppResult<Pool> {
    if Backend::of_url(url) == Backend::Sqlite {
        return Ok(Pool::Sqlite(SqliteDb::new(sqlite::connect(url, sqlite).await?)));
    }
    // JIT off for Simmer's own connections: its queries are short, and LLVM compilation of
    // the search and facet plans cost far more than it saved (hundreds of milliseconds right
    // after a reindex, for a query that runs in a few). Set in the startup packet, so every
    // pooled connection has it with no extra round trip.
    let opts = std::str::FromStr::from_str(url).map(|o: sqlx::postgres::PgConnectOptions| o.options([("jit", "off")]))?;
    Ok(Pool::Pg(
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .acquire_timeout(std::time::Duration::from_secs(10))
            .connect_with(opts)
            .await?,
    ))
}

/// Run the embedded migrations. sqlx serialises concurrent runs with a Postgres advisory
/// lock, so several processes (service, `mcp-stdio`, CLI) may start at once. Refuses with a
/// clear message, before touching anything, when the database has migrations applied that
/// are newer than this binary knows (e.g. after a rollback to an older release).
///
/// SQLite has its own migrations (`migrations-sqlite/`); there the whole run is one write
/// transaction, which serialises processes that start at once.
pub async fn migrate(pool: &Pool) -> AppResult<()> {
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::migrate(&db.pool).await,
    };
    let migrator = sqlx::migrate!("./migrations");
    check_schema_not_newer(pool, &migrator).await?;
    migrator.run(pool).await.map_err(|e| AppError::Internal(format!("migration failed: {e}")))
}

/// Latest migration version embedded in this binary (the Postgres migrations).
pub fn latest_known_migration() -> i64 {
    sqlx::migrate!("./migrations").iter().map(|m| m.version).max().unwrap_or(0)
}

/// Latest migration version this binary knows for the backend of `pool`.
pub fn latest_known_migration_of(pool: &Pool) -> i64 {
    match pool {
        Pool::Pg(_) => latest_known_migration(),
        Pool::Sqlite(_) => sqlite::latest_known_migration(),
    }
}

/// The error for a database whose applied migrations this binary does not know.
fn schema_newer_error(unknown: &[i64], latest: i64) -> AppError {
    AppError::Internal(format!(
        "the database schema is newer than this simmer binary understands: migration(s) {unknown:?} are applied, \
         but this binary knows migrations up to {latest}. Refusing to run against it; use the release that applied them \
         (or a newer one)."
    ))
}

async fn check_schema_not_newer(pool: &PgPool, migrator: &sqlx::migrate::Migrator) -> AppResult<()> {
    let known: std::collections::HashSet<i64> = migrator.iter().map(|m| m.version).collect();
    let latest = known.iter().copied().max().unwrap_or(0);
    let has_table: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL").fetch_one(pool).await?;
    if !has_table {
        return Ok(());
    }
    let applied: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version").fetch_all(pool).await?;
    let unknown: Vec<i64> = applied.into_iter().filter(|v| !known.contains(v) && *v > latest).collect();
    if !unknown.is_empty() {
        return Err(schema_newer_error(&unknown, latest));
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum IndexOutcome {
    Created,
    Updated,
    Unchanged,
}

pub async fn get_state(pool: &Pool, key: &str) -> AppResult<Option<String>> {
    Ok(on_pool!(pool, |p| sqlx::query_scalar("SELECT value FROM repo_state WHERE key = $1").bind(key).fetch_optional(p).await)?)
}

/// Several [`get_state`] keys in one statement (one snapshot): the value of each key that has
/// a row.
pub async fn get_states(pool: &Pool, keys: &[&str]) -> AppResult<std::collections::HashMap<String, String>> {
    let marks: Vec<String> = (1..=keys.len()).map(|i| format!("${i}")).collect();
    let sql = sqlx::AssertSqlSafe(format!("SELECT key, value FROM repo_state WHERE key IN ({})", marks.join(", ")));
    let rows: Vec<(String, String)> = on_pool!(pool, |p| {
        let mut q = sqlx::query_as(sql);
        for k in keys {
            q = q.bind(*k);
        }
        q.fetch_all(p).await
    })?;
    Ok(rows.into_iter().collect())
}

pub async fn get_state_conn(conn: &mut Conn, key: &str) -> AppResult<Option<String>> {
    Ok(on_conn!(conn, |c| sqlx::query_scalar("SELECT value FROM repo_state WHERE key = $1").bind(key).fetch_optional(&mut *c).await)?)
}

/// Take the transaction-scoped advisory lock that serializes index writers. On SQLite a
/// transaction from [`begin`] holds the write lock of the file already, so there is nothing
/// to take.
pub async fn lock_index(conn: &mut Conn) -> AppResult<()> {
    match conn.kind() {
        ConnRef::Pg(c) => {
            sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(INDEX_LOCK_KEY).execute(c).await?;
        }
        ConnRef::Sqlite(_) => {}
    }
    Ok(())
}

pub async fn set_state(conn: &mut Conn, key: &str, value: &str) -> AppResult<()> {
    let conn = match conn.kind() {
        ConnRef::Pg(c) => c,
        ConnRef::Sqlite(c) => return sqlite::set_state(c, key, value).await,
    };
    sqlx::query(
        "INSERT INTO repo_state (key, value) VALUES ($1, $2)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
    )
    .bind(key)
    .bind(value)
    .execute(conn)
    .await?;
    Ok(())
}

/// `repo_state` key of the index generation: a counter raised by one in every transaction that
/// writes the index (see [`bump_index_generation`]). With the other keys of
/// [`IndexValidatorState`] it is what the HTTP validators of the read-only index endpoints are
/// made of (src/routes/etag.rs).
pub const STATE_INDEX_GENERATION: &str = "index_generation";

/// Raise the index generation by one. Call it in the transaction that writes the index, after
/// [`lock_index`]: no other writer can read or write the key in between, on either backend.
/// A missing or unreadable value counts as 0.
pub async fn bump_index_generation(conn: &mut Conn) -> AppResult<i64> {
    let current = get_state_conn(conn, STATE_INDEX_GENERATION).await?.and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(0);
    let next = current.saturating_add(1);
    set_state(conn, STATE_INDEX_GENERATION, &next.to_string()).await?;
    Ok(next)
}

/// The index's own state, as the HTTP validators use it: the generation, the format version the
/// index was written with, the indexed commit and the time of the last index write. They are
/// written together in the index transaction and read here in one statement, so they come from
/// one snapshot. `last_indexed_at` separates two databases (or a restored backup) that happen
/// to have reached the same generation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexValidatorState {
    pub generation: Option<String>,
    pub format_version: Option<String>,
    pub indexed_head: Option<String>,
    pub last_indexed_at: Option<String>,
}

pub async fn index_validator_state(pool: &Pool) -> AppResult<IndexValidatorState> {
    let rows: Vec<(String, String)> = on_pool!(pool, |p| sqlx::query_as(
        "SELECT key, value FROM repo_state WHERE key IN ('index_generation', 'index_format_version', 'indexed_head', 'last_indexed_at')"
    )
    .fetch_all(p)
    .await)?;
    let mut st = IndexValidatorState::default();
    for (k, v) in rows {
        match k.as_str() {
            STATE_INDEX_GENERATION => st.generation = Some(v),
            "index_format_version" => st.format_version = Some(v),
            "indexed_head" => st.indexed_head = Some(v),
            "last_indexed_at" => st.last_indexed_at = Some(v),
            _ => {}
        }
    }
    Ok(st)
}

/// One picture file at the indexed commit (`image_files`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageFileRow {
    pub path: String,
    pub hash: String,
    pub is_thumb: bool,
    pub blob_sha: String,
    pub bytes: i64,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

/// Every row of `image_files`, by path.
pub async fn image_files(conn: &mut Conn) -> AppResult<std::collections::HashMap<String, ImageFileRow>> {
    let rows: Vec<ImageFileRow> = on_conn!(conn, |c| {
        sqlx::query("SELECT path, hash, is_thumb, blob_sha, bytes, width, height FROM image_files")
            .fetch_all(&mut *c)
            .await?
            .iter()
            .map(|r| ImageFileRow {
                path: r.get("path"),
                hash: r.get("hash"),
                is_thumb: r.get("is_thumb"),
                blob_sha: r.get("blob_sha"),
                bytes: r.get("bytes"),
                width: r.get("width"),
                height: r.get("height"),
            })
            .collect()
    });
    Ok(rows.into_iter().map(|f| (f.path.clone(), f)).collect())
}

/// Bring `image_files` from `known` (its rows, by path) to `files` (the picture files of the
/// indexed commit): delete the rows of files that are gone and write the new or changed ones,
/// each in one statement (SQLite: chunks). Nothing is written when nothing changed.
pub async fn update_image_files(conn: &mut Conn, known: &std::collections::HashMap<String, ImageFileRow>, files: &[ImageFileRow]) -> AppResult<()> {
    let wanted: std::collections::HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let mut gone: Vec<String> = known.keys().filter(|p| !wanted.contains(p.as_str())).cloned().collect();
    gone.sort();
    let changed: Vec<&ImageFileRow> = files.iter().filter(|f| known.get(&f.path) != Some(*f)).collect();
    let c = match conn.kind() {
        ConnRef::Pg(c) => c,
        ConnRef::Sqlite(c) => return sqlite::update_image_files(c, &gone, &changed).await,
    };
    if !gone.is_empty() {
        sqlx::query("DELETE FROM image_files WHERE path = ANY($1)").bind(&gone).execute(&mut *c).await?;
    }
    if !changed.is_empty() {
        fn col<T>(v: &[&ImageFileRow], f: impl Fn(&ImageFileRow) -> T) -> Vec<T> {
            v.iter().map(|r| f(r)).collect()
        }
        sqlx::query(
            "INSERT INTO image_files (path, hash, is_thumb, blob_sha, bytes, width, height)
             SELECT * FROM UNNEST($1::text[], $2::text[], $3::bool[], $4::text[], $5::int8[], $6::int4[], $7::int4[])
             ON CONFLICT (path) DO UPDATE SET hash = EXCLUDED.hash, is_thumb = EXCLUDED.is_thumb, blob_sha = EXCLUDED.blob_sha,
                bytes = EXCLUDED.bytes, width = EXCLUDED.width, height = EXCLUDED.height",
        )
        .bind(col(&changed, |r| r.path.clone()))
        .bind(col(&changed, |r| r.hash.clone()))
        .bind(col(&changed, |r| r.is_thumb))
        .bind(col(&changed, |r| r.blob_sha.clone()))
        .bind(col(&changed, |r| r.bytes))
        .bind(col(&changed, |r| r.width))
        .bind(col(&changed, |r| r.height))
        .execute(&mut *c)
        .await?;
    }
    Ok(())
}

/// What the index knows about picture files, for API references: full picture path ->
/// width, height, thumbnail path. Only the given paths.
pub async fn picture_info(pool: &Pool, paths: &[String]) -> AppResult<std::collections::HashMap<String, crate::images::PictureInfo>> {
    if paths.is_empty() {
        return Ok(Default::default());
    }
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::picture_info(&db.pool, paths).await,
    };
    let rows = sqlx::query(
        "SELECT f.path, f.width, f.height,
                (SELECT t.path FROM image_files t WHERE t.hash = f.hash AND t.is_thumb ORDER BY t.path LIMIT 1) AS thumb,
                (SELECT t.blob_sha FROM image_files t WHERE t.hash = f.hash AND t.is_thumb ORDER BY t.path LIMIT 1) AS thumb_sha
         FROM image_files f WHERE f.path = ANY($1) AND NOT f.is_thumb",
    )
    .bind(paths)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let info = crate::images::PictureInfo {
                width: r.get::<Option<i32>, _>("width").map(|v| v as u32),
                height: r.get::<Option<i32>, _>("height").map(|v| v as u32),
                thumb: r.get("thumb"),
                thumb_sha: r.get("thumb_sha"),
            };
            (r.get::<String, _>("path"), info)
        })
        .collect())
}

/// The indexed picture file at `path`: (blob sha, size).
pub async fn image_file(pool: &Pool, path: &str) -> AppResult<Option<(String, i64)>> {
    Ok(on_pool!(pool, |p| {
        let row = sqlx::query("SELECT blob_sha, bytes FROM image_files WHERE path = $1").bind(path).fetch_optional(p).await?;
        row.map(|r| (r.get("blob_sha"), r.get("bytes")))
    }))
}

/// The longest prefix of `s` of at most `max` bytes that ends on a character boundary.
fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Remove the row and any diagnostic for a file that no longer exists.
pub async fn delete_by_path(conn: &mut Conn, path: &str) -> AppResult<bool> {
    on_conn!(conn, |c| sqlx::query("DELETE FROM index_diagnostics WHERE path = $1").bind(path).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    let n = on_conn!(conn, |c| sqlx::query("DELETE FROM recipes WHERE path = $1").bind(path).execute(&mut *c).await?.rows_affected());
    Ok(n > 0)
}

/// One file that could not be indexed.
pub struct Failure<'a> {
    pub path: &'a str,
    pub blob_sha: &'a str,
    /// One of the `DIAG_*` classes.
    pub class: &'a str,
    pub message: &'a str,
    /// Current raw text (lossy UTF-8, NUL replaced) to serve for a stale row, or `None` when
    /// the content was not read (symlink, oversized, rejected path).
    pub raw_source: Option<&'a str>,
}

/// Record that the blob `blob_sha` of `path` could not be indexed. A previously indexed
/// row is kept as last-known-good and marked stale. `recorded_at` is kept when the same
/// blob fails again (e.g. on a full reindex). `commit_sha` is the commit being indexed,
/// `file_commit` the commit that last changed the file. Returns true when a stale row exists.
pub async fn record_failure(conn: &mut Conn, f: &Failure<'_>, commit_sha: Option<&str>, file_commit: Option<&str>) -> AppResult<bool> {
    upsert_diagnostic(conn, f.path, f.blob_sha, commit_sha, file_commit, f.class, "error", f.message, f.raw_source.unwrap_or("")).await?;
    let n = on_conn!(conn, |c| {
        sqlx::query("UPDATE recipes SET stale = true, stale_blob_sha = $2 WHERE path = $1")
            .bind(f.path)
            .bind(f.blob_sha)
            .execute(&mut *c)
            .await?
            .rows_affected()
    });
    Ok(n > 0)
}

/// Record a warning for a file that WAS indexed (its row is current and not stale).
pub async fn record_warning(
    conn: &mut Conn,
    path: &str,
    blob_sha: &str,
    commit_sha: Option<&str>,
    file_commit: Option<&str>,
    class: &str,
    message: &str,
) -> AppResult<()> {
    upsert_diagnostic(conn, path, blob_sha, commit_sha, file_commit, class, "warning", message, "").await
}

#[allow(clippy::too_many_arguments)]
async fn upsert_diagnostic(
    conn: &mut Conn,
    path: &str,
    blob_sha: &str,
    commit_sha: Option<&str>,
    file_commit: Option<&str>,
    class: &str,
    severity: &str,
    message: &str,
    raw_source: &str,
) -> AppResult<()> {
    let conn = match conn.kind() {
        ConnRef::Pg(c) => c,
        ConnRef::Sqlite(c) => return sqlite::upsert_diagnostic(c, [path, blob_sha, class, severity, message, raw_source], commit_sha, file_commit).await,
    };
    sqlx::query(
        "INSERT INTO index_diagnostics (path, blob_sha, commit_sha, file_commit, class, severity, message, source_text)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (path) DO UPDATE SET
            recorded_at = CASE WHEN index_diagnostics.blob_sha = EXCLUDED.blob_sha
                               THEN index_diagnostics.recorded_at ELSE now() END,
            blob_sha = EXCLUDED.blob_sha, commit_sha = EXCLUDED.commit_sha, file_commit = EXCLUDED.file_commit,
            class = EXCLUDED.class, severity = EXCLUDED.severity,
            message = EXCLUDED.message, source_text = EXCLUDED.source_text",
    )
    .bind(path)
    .bind(blob_sha)
    .bind(commit_sha)
    .bind(file_commit)
    .bind(class)
    .bind(severity)
    .bind(message)
    .bind(raw_source)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn diagnostic_paths(conn: &mut Conn) -> AppResult<Vec<String>> {
    Ok(on_conn!(conn, |c| sqlx::query_scalar("SELECT path FROM index_diagnostics").fetch_all(&mut *c).await)?)
}

pub async fn delete_diagnostic(conn: &mut Conn, path: &str) -> AppResult<()> {
    on_conn!(conn, |c| sqlx::query("DELETE FROM index_diagnostics WHERE path = $1").bind(path).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    Ok(())
}

/// Every recorded diagnostic, errors first, then by path. Each carries what is needed to
/// find and fix the file: path, blob sha (`git cat-file -p <sha>`), the commit that last
/// changed the file, the commit being indexed, the class and the message.
pub async fn list_diagnostics(pool: &Pool) -> AppResult<Vec<IndexDiagnostic>> {
    let sql = pool.pick(
        "SELECT d.path, d.blob_sha, d.commit_sha, d.file_commit, d.class, d.severity, d.message, d.recorded_at,
                EXISTS (SELECT 1 FROM recipes r WHERE r.path = d.path AND r.stale) AS has_stale_row
         FROM index_diagnostics d ORDER BY (d.severity = 'warning'), d.path COLLATE \"C\"",
        "SELECT d.path, d.blob_sha, d.commit_sha, d.file_commit, d.class, d.severity, d.message, d.recorded_at,
                EXISTS (SELECT 1 FROM recipes r WHERE r.path = d.path AND r.stale) AS has_stale_row
         FROM index_diagnostics d ORDER BY (d.severity = 'warning'), d.path",
    );
    Ok(on_pool!(pool, |p| {
        sqlx::query(sql)
            .fetch_all(p)
            .await?
            .iter()
            .map(|r| IndexDiagnostic {
                path: r.str("path"),
                blob_sha: r.str("blob_sha"),
                commit_sha: r.opt_str("commit_sha"),
                file_commit: r.opt_str("file_commit"),
                class: r.str("class"),
                severity: r.str("severity"),
                message: r.str("message"),
                recorded_at: r.time("recorded_at"),
                has_stale_row: r.bool("has_stale_row"),
            })
            .collect()
    }))
}

pub async fn count_stale(pool: &Pool) -> AppResult<i64> {
    Ok(on_pool!(pool, |p| sqlx::query_scalar("SELECT count(*) FROM recipes WHERE stale").fetch_one(p).await)?)
}

pub async fn all_paths(conn: &mut Conn) -> AppResult<Vec<String>> {
    Ok(on_conn!(conn, |c| sqlx::query_scalar("SELECT path FROM recipes").fetch_all(&mut *c).await)?)
}

/// Remove tag/category rows that no recipe uses and that are not declared. `declared` is a
/// projection of the definitions file (see [`crate::taxonomy::index_definitions`]), so a
/// definition removed from the file stops protecting its row and an ad-hoc label disappears
/// with its last use.
pub async fn cleanup_orphan_tags(conn: &mut Conn) -> AppResult<()> {
    let sql = conn.pick(
        "DELETE FROM tags t WHERE NOT t.declared AND NOT EXISTS (SELECT 1 FROM recipe_tags rt WHERE rt.tag_id = t.id)",
        "DELETE FROM tags AS t WHERE NOT t.declared AND NOT EXISTS (SELECT 1 FROM recipe_tags rt WHERE rt.tag_id = t.id)",
    );
    on_conn!(conn, |c| sqlx::query(sql).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    Ok(())
}

/// Choose the display name (`tags.name`) of every label from the spellings recipes use
/// (`recipe_tags.name`), so a name follows the recipes without a rename (docs/TAXONOMY.md,
/// "Display names"):
///
/// * a label defined in the definitions file keeps the file's spelling, which
///   [`project_definitions`] writes. Such rows are protected here: with `file_mode` (the
///   `declared` flags are a pure projection of the file) every declared row, and in legacy
///   mode the rows whose lowercase name is in `defined_tags` / `defined_categories` (the
///   names of a valid file, if any);
/// * any other label shows the spelling used by the most indexed recipes; a tie goes to the
///   spelling that sorts first by code point (`COLLATE "C"`), so capitals win over lowercase
///   ("Main Course" before "main course") and the choice never depends on indexing order.
///
/// One statement over the links; rows whose name is already right are not written.
pub async fn refresh_label_names(conn: &mut Conn, file_mode: bool, defined_tags: &[String], defined_categories: &[String]) -> AppResult<()> {
    let lower = |v: &[String]| v.iter().map(|n| n.to_lowercase()).collect::<Vec<String>>();
    let conn = match conn.kind() {
        ConnRef::Pg(c) => c,
        ConnRef::Sqlite(c) => return sqlite::refresh_label_names(c, file_mode, &lower(defined_tags), &lower(defined_categories)).await,
    };
    sqlx::query(
        r#"WITH counts AS (
               SELECT tag_id, name, count(*) AS n FROM recipe_tags GROUP BY tag_id, name
           ), best AS (
               SELECT DISTINCT ON (tag_id) tag_id, name FROM counts ORDER BY tag_id, n DESC, name COLLATE "C"
           )
           UPDATE tags t SET name = best.name FROM best
           WHERE t.id = best.tag_id
             AND t.name COLLATE "C" <> best.name COLLATE "C"
             AND lower(best.name) = lower(t.name)
             AND NOT (t.declared AND $1)
             AND NOT (t.kind = 'tag' AND lower(t.name) = ANY($2))
             AND NOT (t.kind = 'category' AND lower(t.name) = ANY($3))"#,
    )
    .bind(file_mode)
    .bind(lower(defined_tags))
    .bind(lower(defined_categories))
    .execute(conn)
    .await?;
    Ok(())
}

// ----- identity ------------------------------------------------------------------

/// Move an indexed recipe to a new path (same row, same id; child rows follow through
/// `ON UPDATE CASCADE`). The caller makes sure nothing is indexed at `to`.
pub async fn move_row(conn: &mut Conn, from: &str, to: &str) -> AppResult<bool> {
    // the moved file is re-indexed at `to` right after, which records any diagnostic afresh
    on_conn!(conn, |c| sqlx::query("DELETE FROM index_diagnostics WHERE path = $1 OR path = $2").bind(from).bind(to).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    let n = on_conn!(conn, |c| sqlx::query("UPDATE recipes SET path = $2 WHERE path = $1").bind(from).bind(to).execute(&mut *c).await?.rows_affected());
    Ok(n > 0)
}

/// (path, persistent id or None, blob sha) of the indexed rows among `paths`.
pub async fn identity_of_paths(conn: &mut Conn, paths: &[String]) -> AppResult<Vec<(String, Option<Uuid>, String)>> {
    fn map<R: RowX>(r: &R) -> (String, Option<Uuid>, String) {
        let persistent = r.str("id_source") == "persistent";
        (r.str("path"), persistent.then(|| r.uuid("id")), r.str("blob_sha"))
    }
    Ok(match conn.kind() {
        ConnRef::Pg(c) => sqlx::query("SELECT path, id, id_source, blob_sha FROM recipes WHERE path = ANY($1)").bind(paths).fetch_all(c).await?.iter().map(map).collect(),
        ConnRef::Sqlite(c) => sqlx::query("SELECT path, id, id_source, blob_sha FROM recipes WHERE path IN (SELECT value FROM json_each($1))")
            .bind(sqlite::json_list(paths))
            .fetch_all(c)
            .await?
            .iter()
            .map(map)
            .collect(),
    })
}

/// Is the file indexed at `path` without a persistent id?
pub async fn is_unnormalised(conn: &mut Conn, path: &str) -> AppResult<bool> {
    Ok(on_conn!(conn, |c| sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM recipes WHERE path = $1 AND id_source = 'path')").bind(path).fetch_one(&mut *c).await)?)
}

/// (path, blob sha, id) of every indexed file without a persistent id whose row is not
/// stale, by path.
pub async fn unnormalised_rows(conn: &mut Conn) -> AppResult<Vec<(String, String, Uuid)>> {
    Ok(on_conn!(conn, |c| {
        sqlx::query("SELECT path, blob_sha, id FROM recipes WHERE id_source = 'path' AND NOT stale ORDER BY path")
            .fetch_all(&mut *c)
            .await?
            .iter()
            .map(|r| (r.str("path"), r.str("blob_sha"), r.uuid("id")))
            .collect()
    }))
}

/// Does any indexed file have a persistent id?
pub async fn any_persistent_id(conn: &mut Conn) -> AppResult<bool> {
    Ok(on_conn!(conn, |c| sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM recipes WHERE id_source = 'persistent')").fetch_one(&mut *c).await)?)
}

/// Every indexed file's id claim.
pub async fn id_claims(conn: &mut Conn) -> AppResult<Vec<crate::identity::IdClaim>> {
    Ok(id_claims_and_states(conn).await?.0)
}

/// [`id_claims`], with every file's stored `id_state` (path -> state), from the same read.
pub async fn id_claims_and_states(conn: &mut Conn) -> AppResult<(Vec<crate::identity::IdClaim>, std::collections::HashMap<String, String>)> {
    let sql = conn.pick(
        "SELECT path, id, id_source, blob_sha, id_state FROM recipes ORDER BY path COLLATE \"C\"",
        "SELECT path, id, id_source, blob_sha, id_state FROM recipes ORDER BY path",
    );
    Ok(on_conn!(conn, |c| {
        let rows = sqlx::query(sql).fetch_all(&mut *c).await?;
        let states: std::collections::HashMap<String, String> = rows.iter().map(|r| (r.str("path"), r.str("id_state"))).collect();
        let claims: Vec<crate::identity::IdClaim> = rows
            .iter()
            .map(|r| crate::identity::IdClaim {
                path: r.str("path"),
                id: r.uuid("id"),
                source: if r.str("id_source") == "persistent" { crate::identity::IdSource::Persistent } else { crate::identity::IdSource::Path },
                blob_sha: r.str("blob_sha"),
            })
            .collect();
        (claims, states)
    }))
}

/// The labels of the indexed recipes at `paths`, as sorted (path, tag id, spelling) rows: two
/// reads compare equal exactly when no label use among those paths changed.
pub async fn labels_of_paths(conn: &mut Conn, paths: &[String]) -> AppResult<Vec<(String, String, String)>> {
    if paths.is_empty() {
        return Ok(vec![]);
    }
    let mut rows: Vec<(String, String, String)> = match conn.kind() {
        ConnRef::Pg(c) => sqlx::query_as("SELECT recipe_path, CAST(tag_id AS TEXT), name FROM recipe_tags WHERE recipe_path = ANY($1)").bind(paths).fetch_all(c).await?,
        ConnRef::Sqlite(c) => sqlx::query_as("SELECT recipe_path, CAST(tag_id AS TEXT), name FROM recipe_tags WHERE recipe_path IN (SELECT value FROM json_each($1))")
            .bind(sqlite::json_list(paths))
            .fetch_all(c)
            .await?,
    };
    rows.sort();
    Ok(rows)
}

/// Write the computed id states (only rows whose state differs are touched).
pub async fn set_id_states(conn: &mut Conn, states: &std::collections::HashMap<String, crate::identity::IdState>) -> AppResult<()> {
    let mut by_state: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
    for (p, s) in states {
        by_state.entry(s.as_str()).or_default().push(p.clone());
    }
    for (state, paths) in by_state {
        match conn.kind() {
            ConnRef::Pg(c) => {
                sqlx::query("UPDATE recipes SET id_state = $1 WHERE path = ANY($2) AND id_state <> $1").bind(state).bind(&paths).execute(c).await?;
            }
            ConnRef::Sqlite(c) => {
                sqlx::query("UPDATE recipes SET id_state = $1 WHERE path IN (SELECT value FROM json_each($2)) AND id_state <> $1")
                    .bind(state)
                    .bind(sqlite::json_list(&paths))
                    .execute(c)
                    .await?;
            }
        }
    }
    Ok(())
}

/// Paths with an invalid `id` key and the reason.
pub async fn id_errors(conn: &mut Conn) -> AppResult<Vec<(String, String)>> {
    Ok(on_conn!(conn, |c| {
        let rows = sqlx::query("SELECT path, id_error FROM recipes WHERE id_error IS NOT NULL").fetch_all(&mut *c).await?;
        rows.iter().map(|r| (r.get("path"), r.get("id_error"))).collect()
    }))
}

/// One identity diagnostic to store.
pub struct IdentityDiag {
    pub path: String,
    pub class: &'static str,
    pub severity: &'static str,
    pub recipe_id: Option<Uuid>,
    pub paths: Vec<String>,
    pub winner: Option<String>,
    pub message: String,
}

/// Replace every recomputed identity diagnostic (all classes except
/// [`IDDIAG_MOVED_UNNORMALISED`], which records an event and is kept until the file at the
/// new path is normalised, moved or deleted).
pub async fn replace_identity_diagnostics(conn: &mut Conn, diags: &[IdentityDiag], commit_sha: &str) -> AppResult<()> {
    on_conn!(conn, |c| sqlx::query("DELETE FROM identity_diagnostics WHERE class <> $1").bind(IDDIAG_MOVED_UNNORMALISED).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    let sql = conn.pick(
        "DELETE FROM identity_diagnostics d WHERE d.class = $1
           AND NOT EXISTS (SELECT 1 FROM recipes r WHERE r.path = d.path AND r.id_source = 'path')",
        "DELETE FROM identity_diagnostics AS d WHERE d.class = $1
           AND NOT EXISTS (SELECT 1 FROM recipes r WHERE r.path = d.path AND r.id_source = 'path')",
    );
    on_conn!(conn, |c| sqlx::query(sql).bind(IDDIAG_MOVED_UNNORMALISED).execute(&mut *c).await.map(|r| r.rows_affected()))?;
    for d in diags {
        insert_identity_diagnostic(conn, d, commit_sha).await?;
    }
    Ok(())
}

pub async fn insert_identity_diagnostic(conn: &mut Conn, d: &IdentityDiag, commit_sha: &str) -> AppResult<()> {
    let conn = match conn.kind() {
        ConnRef::Pg(c) => c,
        ConnRef::Sqlite(c) => return sqlite::insert_identity_diagnostic(c, d, commit_sha).await,
    };
    sqlx::query(
        "INSERT INTO identity_diagnostics (path, class, severity, recipe_id, paths, winner, message, commit_sha)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (path, class) DO UPDATE SET severity = EXCLUDED.severity, recipe_id = EXCLUDED.recipe_id,
            paths = EXCLUDED.paths, winner = EXCLUDED.winner, message = EXCLUDED.message, commit_sha = EXCLUDED.commit_sha",
    )
    .bind(&d.path)
    .bind(d.class)
    .bind(d.severity)
    .bind(d.recipe_id)
    .bind(&d.paths)
    .bind(&d.winner)
    .bind(&d.message)
    .bind(commit_sha)
    .execute(conn)
    .await?;
    Ok(())
}

/// Every identity diagnostic, errors first, then by path and class.
pub async fn list_identity_diagnostics(pool: &Pool) -> AppResult<Vec<IdentityDiagnostic>> {
    let sql = pool.pick(
        "SELECT path, class, severity, recipe_id, paths, winner, message, commit_sha FROM identity_diagnostics
         ORDER BY CASE severity WHEN 'error' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END, path COLLATE \"C\", class",
        "SELECT path, class, severity, recipe_id, paths, winner, message, commit_sha FROM identity_diagnostics
         ORDER BY CASE severity WHEN 'error' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END, path, class",
    );
    Ok(on_pool!(pool, |p| {
        sqlx::query(sql)
            .fetch_all(p)
            .await?
            .iter()
            .map(|r| IdentityDiagnostic {
                path: r.str("path"),
                class: r.str("class"),
                severity: r.str("severity"),
                recipe_id: r.opt_uuid("recipe_id"),
                paths: r.strings("paths"),
                winner: r.opt_str("winner"),
                message: r.str("message"),
                commit_sha: r.opt_str("commit_sha"),
            })
            .collect()
    }))
}

// ----- queries ---------------------------------------------------------------

/// Summary columns. Every query using them must `LEFT JOIN index_diagnostics d ON d.path = r.path`.
///
/// `id_conflict_paths` skips its lookup for a `unique` row: such a row never shares its
/// persistent id with another persistent row, because `id_state` is resolved from every
/// row's claim in the same transaction that writes the rows (`identity::resolve_states`).
const SUMMARY_COLS: &str = "r.id, r.id_source, r.id_state,
    CASE WHEN r.id_state = 'unique' THEN '{}'::text[]
         ELSE COALESCE((SELECT array_agg(o.path ORDER BY o.path COLLATE \"C\") FROM recipes o
              WHERE o.id = r.id AND o.path <> r.path AND o.id_source = 'persistent' AND r.id_source = 'persistent'), '{}') END AS id_conflict_paths,
    r.path, r.slug, r.title, r.description, r.servings, r.prep_minutes, r.cook_minutes,
    r.total_minutes, r.source,
    r.author, r.adapted_from,
    r.blob_sha, r.commit_sha, r.updated_at, r.stale,
    d.blob_sha AS diag_blob_sha, d.commit_sha AS diag_commit_sha, d.message AS diag_message, d.recorded_at AS diag_recorded_at,
    d.file_commit AS diag_file_commit, d.class AS diag_class, d.severity AS diag_severity,
    COALESCE((SELECT array_agg(t.name ORDER BY lower(t.name)) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
              WHERE rt.recipe_path = r.path AND t.kind = 'tag'), '{}') AS tags,
    COALESCE((SELECT array_agg(t.name ORDER BY lower(t.name)) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
              WHERE rt.recipe_path = r.path AND t.kind = 'category'), '{}') AS categories,
    COALESCE((SELECT array_agg(x.name ORDER BY x.pos) FROM
                (SELECT min(i.name) AS name, min(i.position) AS pos FROM ingredients i
                  WHERE i.recipe_path = r.path GROUP BY i.name_key ORDER BY pos LIMIT 6) x), '{}') AS ingredient_names,
    r.image_path, r.image_generated,
    (SELECT json_build_object('width', f.width, 'height', f.height,
                              'thumb', (SELECT t.path FROM image_files t WHERE t.hash = f.hash AND t.is_thumb ORDER BY t.path LIMIT 1),
                              'thumb_sha', (SELECT t.blob_sha FROM image_files t WHERE t.hash = f.hash AND t.is_thumb ORDER BY t.path LIMIT 1))
       FROM image_files f WHERE f.path = r.image_path) AS image_info";

pub(crate) fn summary_from_row<R: RowX>(row: &R) -> RecipeSummary {
    RecipeSummary {
        id: row.uuid("id"),
        id_source: row.str("id_source"),
        id_status: row.str("id_state"),
        id_conflict_paths: row.strings("id_conflict_paths"),
        path: row.str("path"),
        slug: row.str("slug"),
        title: row.str("title"),
        description: row.opt_str("description"),
        servings: row.opt_i32("servings"),
        prep_minutes: row.opt_i32("prep_minutes"),
        cook_minutes: row.opt_i32("cook_minutes"),
        total_minutes: row.opt_i32("total_minutes"),
        source: row.opt_str("source"),
        author: row.opt_str("author"),
        tags: row.strings("tags"),
        categories: row.strings("categories"),
        ingredient_names: row.strings("ingredient_names"),
        blob_sha: row.str("blob_sha"),
        commit_sha: row.opt_str("commit_sha"),
        updated_at: row.time("updated_at"),
        stale: row.bool("stale"),
        diagnostic: row.opt_str("diag_blob_sha").map(|blob_sha| IndexDiagnostic {
            path: row.str("path"),
            blob_sha,
            commit_sha: row.opt_str("diag_commit_sha"),
            file_commit: row.opt_str("diag_file_commit"),
            class: row.str("diag_class"),
            severity: row.str("diag_severity"),
            message: row.str("diag_message"),
            recorded_at: row.time("diag_recorded_at"),
            has_stale_row: row.bool("stale"),
        }),
        image: row.opt_str("image_path").map(|p| {
            let mut r = crate::images::ImageRef::bare(&p);
            r.generated = row.bool("image_generated");
            if let Some(info) = row.opt_json("image_info") {
                let num = |k: &str| info.get(k).and_then(|v| v.as_u64()).map(|v| v as u32);
                let text = |k: &str| info.get(k).and_then(|v| v.as_str()).map(str::to_string);
                crate::images::PictureInfo { width: num("width"), height: num("height"), thumb: text("thumb"), thumb_sha: text("thumb_sha") }.apply(&mut r);
            }
            r
        }),
        variation: row.opt_uuid("adapted_from").is_some(),
        adapted_from_id: row.opt_uuid("adapted_from"),
    }
}

pub(crate) fn like_pattern(q: &str) -> String {
    let mut s = String::from("%");
    for c in q.trim().chars() {
        if matches!(c, '%' | '_' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('%');
    s
}

/// The search text of a list or facet query, for Postgres.
enum SearchText {
    /// No search text: every recipe.
    None,
    /// `to_tsquery('english', ..)` text (whole words and word prefixes, see `fts`).
    Query(String),
    /// A search text with no term (stop words or punctuation only): no recipe.
    NoTerm,
}

/// The search text of `q`, read once and checked against the limits, its fragments completed
/// through the vocabulary (one statement when it has a fragment, see
/// [`search_words::prepare`]).
async fn search_text(pool: &Pool, q: &ListQuery) -> AppResult<SearchText> {
    Ok(match search_words::prepare(pool, q).await? {
        None => SearchText::None,
        Some(p) => fts::tsquery_with(&p.parsed, &p.ex).map_or(SearchText::NoTerm, SearchText::Query),
    })
}

/// An empty page of the recipe list for `q` (a filter that matches nothing).
pub fn empty_list(q: &ListQuery) -> RecipeList {
    RecipeList { total: 0, limit: q.limit.unwrap_or(50).clamp(1, 200), offset: q.offset.unwrap_or(0).max(0), recipes: vec![] }
}

/// The variation filters of `q` as conditions on `recipes r` (`recipes.adapted_from`), the
/// same on both backends: `variation` (true: the column is set; false: it is not) and
/// `adapted_from` (an id; the service resolves a path or slug to it first). `bind(text)`
/// binds the id as text and returns its placeholder; `uuid` wraps a placeholder so it
/// compares with the column (a cast on Postgres, nothing on SQLite, which stores the
/// hyphenated text). `None`: `adapted_from` is not an id, so nothing matches.
pub(crate) fn variation_conds(q: &ListQuery, mut bind: impl FnMut(String) -> String, uuid: impl Fn(&str) -> String) -> Option<Vec<String>> {
    let mut conds = vec![];
    match q.variation {
        Some(true) => conds.push("r.adapted_from IS NOT NULL".to_string()),
        Some(false) => conds.push("r.adapted_from IS NULL".to_string()),
        None => {}
    }
    if let Some(a) = q.adapted_from.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let id = Uuid::parse_str(a).ok()?;
        let p = bind(id.hyphenated().to_string());
        conds.push(format!("r.adapted_from = {}", uuid(&p)));
    }
    Some(conds)
}

/// One bound value of a statement built at run time ([`list_recipes`]).
enum Bind {
    Text(String),
    Texts(Vec<String>),
    Int(i64),
}

/// The recipe list: one page of matches in order, and how many there are in all.
///
/// The statement is built for the filters in use: a filter that is not set adds nothing (a
/// condition like `$4 IS NULL OR ..` still costs a subplan per recipe on Postgres), and the
/// rank is sorted on only when there is a search text. The page is cut on the bare `recipes`
/// rows first (`page`); the summary columns, with their subqueries, are computed for the rows
/// of that page only, and the outer query sorts again on the keys the page carries out (a
/// join does not keep the order of a CTE). With no filter at all the page comes from the
/// sort index and the total from `count(*)`, in the same statement (one snapshot); like the
/// window count it replaces, it is read from the page's rows, so a page past the end says 0. `tests/search_parity.rs` holds this to the
/// statement it replaced (`testing::reference`).
pub async fn list_recipes(pool: &Pool, q: &ListQuery) -> AppResult<RecipeList> {
    let whole = pool;
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::list_recipes(&db.pool, q, search_words::prepare(whole, q).await?.as_ref()).await,
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let offset = q.offset.unwrap_or(0).max(0);
    let mut binds: Vec<Bind> = vec![];
    let mut param = |b: Bind| {
        binds.push(b);
        format!("${}", binds.len())
    };
    let mut conds: Vec<String> = vec![];
    let mut rank = None;
    match search_text(whole, q).await? {
        SearchText::None => {}
        SearchText::Query(t) => {
            let p = param(Bind::Text(t));
            conds.push(format!("r.search_doc @@ to_tsquery('english', {p})"));
            rank = Some(format!("ts_rank(r.search_doc, to_tsquery('english', {p}))"));
        }
        SearchText::NoTerm => return Ok(RecipeList { total: 0, limit, offset, recipes: vec![] }),
    }
    let tags = q.tag_filters();
    if !tags.is_empty() {
        // tags are unique per (kind, lower(name)): a recipe with every one has that many rows
        let n = tags.len() as i64;
        let p = param(Bind::Texts(tags));
        let k = param(Bind::Int(n));
        conds.push(format!(
            "r.path IN (SELECT rt.recipe_path FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                         WHERE t.kind = 'tag' AND lower(t.name) = ANY({p}) GROUP BY rt.recipe_path HAVING count(*) = {k})"
        ));
    }
    if let Some(c) = q.category.as_deref().filter(|s| !s.trim().is_empty()) {
        let p = param(Bind::Text(c.to_string()));
        conds.push(format!(
            "EXISTS (SELECT 1 FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                      WHERE rt.recipe_path = r.path AND t.kind = 'category' AND lower(t.name) = lower({p}))"
        ));
    }
    if let Some(i) = q.ingredient.as_deref().filter(|s| !s.trim().is_empty()) {
        let p = param(Bind::Text(i.to_string()));
        conds.push(format!("EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name_key = lower(trim({p})))"));
    }
    match variation_conds(q, |id| param(Bind::Text(id)), |p| format!("{p}::uuid")) {
        Some(c) => conds.extend(c),
        None => return Ok(RecipeList { total: 0, limit, offset, recipes: vec![] }),
    }
    let lim = param(Bind::Int(limit));
    let off = param(Bind::Int(offset));
    let filter = if conds.is_empty() { String::new() } else { format!("WHERE {}", conds.join("\n AND ")) };
    let (rank_col, inner_order, outer_order) = match &rank {
        Some(r) => (format!("{r} AS rnk, "), "rnk DESC, lower(r.title), r.path", "page.rnk DESC, page.title_key, page.path"),
        None => (String::new(), "lower(r.title), r.path", "page.title_key, page.path"),
    };
    // with no filter the page is read in index order (recipes_title_path_idx) and the total
    // is a plain count, so the page needs no visit of every row
    let (window, count, total, cross) = if conds.is_empty() {
        ("", ", n AS (SELECT count(*) AS total FROM recipes)", "n.total", " CROSS JOIN n")
    } else {
        (", count(*) OVER() AS total", "", "page.total", "")
    };
    let sql = format!(
        "WITH page AS (
             SELECT r.path, {rank_col}lower(r.title) AS title_key{window}
             FROM recipes r
             {filter}
             ORDER BY {inner_order}
             LIMIT {lim} OFFSET {off}){count}
         SELECT {SUMMARY_COLS}, {total} AS total
         FROM page JOIN recipes r ON r.path = page.path{cross} LEFT JOIN index_diagnostics d ON d.path = r.path
         ORDER BY {outer_order}"
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for b in binds {
        query = match b {
            Bind::Text(v) => query.bind(v),
            Bind::Texts(v) => query.bind(v),
            Bind::Int(v) => query.bind(v),
        };
    }
    let rows = query.fetch_all(pool).await?;
    let total = rows.first().map(|r| r.get::<i64, _>("total")).unwrap_or(0);
    Ok(RecipeList { total, limit, offset, recipes: rows.iter().map(summary_from_row).collect() })
}

/// The lowercase tag and category names of every recipe matching the text search,
/// ingredient and variation filters of `q` (its tag and category filters are NOT applied: the facet counts
/// apply them per menu, see [`crate::service::AppService::facets`]). One row per recipe,
/// also for a recipe with no label (it counts in `total`): the labels are joined with
/// `LEFT JOIN` and grouped per recipe, not looked up per recipe.
pub async fn facet_rows(pool: &Pool, q: &ListQuery) -> AppResult<Vec<(Vec<String>, Vec<String>)>> {
    let whole = pool;
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::facet_rows(&db.pool, q, search_words::prepare(whole, q).await?.as_ref()).await,
    };
    let text = match search_text(whole, q).await? {
        SearchText::None => None,
        SearchText::Query(t) => Some(t),
        SearchText::NoTerm => return Ok(vec![]),
    };
    let ingredient = q.ingredient.as_deref().filter(|s| !s.trim().is_empty()).map(str::to_string);
    // the same text and ingredient conditions as `list_recipes`, written only when set
    let mut binds: Vec<String> = vec![];
    let mut conds: Vec<String> = vec![];
    if let Some(t) = text {
        binds.push(t);
        conds.push(format!("r.search_doc @@ to_tsquery('english', ${})", binds.len()));
    }
    if let Some(i) = ingredient {
        binds.push(i);
        conds.push(format!("EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name_key = lower(trim(${})))", binds.len()));
    }
    let variation = variation_conds(
        q,
        |id| {
            binds.push(id);
            format!("${}", binds.len())
        },
        |p| format!("{p}::uuid"),
    );
    match variation {
        Some(c) => conds.extend(c),
        None => return Ok(vec![]),
    }
    let filter = if conds.is_empty() { String::new() } else { format!("WHERE {}", conds.join(" AND ")) };
    let sql = format!(
        "SELECT COALESCE(array_agg(lower(t.name)) FILTER (WHERE t.kind = 'tag'), '{{}}') AS tags,
                COALESCE(array_agg(lower(t.name)) FILTER (WHERE t.kind = 'category'), '{{}}') AS categories
         FROM recipes r LEFT JOIN recipe_tags rt ON rt.recipe_path = r.path LEFT JOIN tags t ON t.id = rt.tag_id
         {filter}
         GROUP BY r.path"
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for b in binds {
        query = query.bind(b);
    }
    let rows = query.fetch_all(pool).await?;
    Ok(rows.iter().map(|r| (r.get("tags"), r.get("categories"))).collect())
}

/// How many recipes carry each label, as (kind, lowercase name, recipes): the facet counts
/// when no filter is set, without a row per recipe ([`crate::service::AppService::facets`]).
/// The name is lowercased by the database, as in [`facet_rows`].
pub async fn label_counts(pool: &Pool) -> AppResult<Vec<(String, String, i64)>> {
    let sql = pool.pick(
        "SELECT t.kind, lower(t.name) AS name_key, count(*) AS n FROM tags t JOIN recipe_tags rt ON rt.tag_id = t.id GROUP BY t.id",
        "SELECT t.kind, t.name_key, count(*) AS n FROM tags t JOIN recipe_tags rt ON rt.tag_id = t.id GROUP BY t.id",
    );
    Ok(on_pool!(pool, |p| {
        let rows = sqlx::query(sql).fetch_all(p).await?;
        rows.iter().map(|r| (r.get("kind"), r.get("name_key"), r.get("n"))).collect()
    }))
}

/// Resolve a uuid, slug or repo path to the path of an indexed recipe (for reads).
///
/// * A UUID is a recipe id, persistent or path-derived: it resolves to the file whose
///   `id_state` lets it keep the id (`unique`, or the history `winner` of a conflict). An id
///   that only conflicting files without a winner claim is a 409 listing their paths. A
///   shadowed path-derived id never resolves (the persistent holder of the id does).
/// * Otherwise an exact repo path, then a slug (file name without `.cook`).
pub async fn resolve(pool: &Pool, reference: &str) -> AppResult<String> {
    let r = reference.trim();
    if let Ok(id) = Uuid::parse_str(r) {
        // (path, id_state)
        let rows: Vec<(String, String)> = match pool {
            Pool::Pg(p) => sqlx::query_as("SELECT path, id_state FROM recipes WHERE id = $1 ORDER BY path COLLATE \"C\"").bind(id).fetch_all(p).await?,
            Pool::Sqlite(db) => {
                sqlx::query_as("SELECT path, id_state FROM recipes WHERE id = $1 ORDER BY path").bind(sqlite::id_text(&id)).fetch_all(&db.pool).await?
            }
        };
        if let Some((path, _)) = rows.iter().find(|(_, state)| matches!(state.as_str(), "unique" | "winner")) {
            return Ok(path.clone());
        }
        let ambiguous: Vec<String> = rows.iter().filter(|(_, state)| matches!(state.as_str(), "ambiguous" | "loser")).map(|(path, _)| path.clone()).collect();
        if !ambiguous.is_empty() {
            return Err(id_conflict_error(&id, ambiguous, None));
        }
        return Err(AppError::NotFound(format!("recipe {r} not found")));
    }
    // a path wins; a slug must name exactly one file (reads used
    // to pick the first of several files silently, while writes refused)
    let r = r.trim_start_matches('/');
    let sql = pool.pick(
        "SELECT path FROM recipes WHERE path = $1 OR slug = $1 ORDER BY (path = $1) DESC, path COLLATE \"C\" LIMIT 21",
        "SELECT path FROM recipes WHERE path = $1 OR slug = $1 ORDER BY (path = $1) DESC, path LIMIT 21",
    );
    let found: Vec<String> = on_pool!(pool, |p| sqlx::query_scalar(sql).bind(r).fetch_all(p).await)?;
    match found.as_slice() {
        [] => Err(AppError::NotFound(format!("recipe {r} not found"))),
        [first, ..] if first == r => Ok(first.clone()),
        [only] => Ok(only.clone()),
        many => Err(ambiguous_slug_error(r, many.to_vec())),
    }
}

/// The 409 for a read or write addressed by a slug that several files share.
pub fn ambiguous_slug_error(slug: &str, paths: Vec<String>) -> AppError {
    AppError::stale(
        format!("{slug:?} matches more than one recipe ({}); address the recipe by its path or id", paths.join(", ")),
        crate::error::ConflictDetails { reason: "ambiguous_slug".into(), paths, ..Default::default() },
    )
}

/// The 409 for a request addressed by an id that several files carry.
pub fn id_conflict_error(id: &Uuid, paths: Vec<String>, operation_id: Option<String>) -> AppError {
    AppError::stale(
        format!(
            "recipe id {id} is carried by more than one file ({}); address the recipe by its path, or give one of the files a new id \
             with the repair operation (POST /api/recipes/{{path}}/new-id)",
            paths.join(", ")
        ),
        crate::error::ConflictDetails { reason: "id_conflict".into(), paths, operation_id, ..Default::default() },
    )
}

pub async fn get_detail(pool: &Pool, path: &str) -> AppResult<RecipeDetail> {
    // a stale row keeps its last-known-good parsed data, but `cook_source` is the current text
    let cols = pool.pick(SUMMARY_COLS, sqlite::SUMMARY_COLS);
    let sql = format!(
        "SELECT {cols}, r.servings_text, r.created_at, r.metadata, r.body,
                CASE WHEN r.stale AND d.source_text IS NOT NULL THEN d.source_text ELSE r.source_text END AS source_text
         FROM recipes r LEFT JOIN index_diagnostics d ON d.path = r.path WHERE r.path = $1"
    );
    /// The `body` column decoded straight into its sections, without a `serde_json::Value` in
    /// between: `jsonb` on Postgres, JSON text on SQLite.
    trait BodyRow {
        fn sections(&self, col: &str) -> Result<Vec<Section>, String>;
    }
    impl BodyRow for sqlx::postgres::PgRow {
        fn sections(&self, col: &str) -> Result<Vec<Section>, String> {
            sqlx::Row::try_get::<sqlx::types::Json<Vec<Section>>, _>(self, col).map(|j| j.0).map_err(|e| e.to_string())
        }
    }
    impl BodyRow for sqlx::sqlite::SqliteRow {
        fn sections(&self, col: &str) -> Result<Vec<Section>, String> {
            let text: String = sqlx::Row::try_get(self, col).map_err(|e| e.to_string())?;
            serde_json::from_str(&text).map_err(|e| e.to_string())
        }
    }
    /// What `get_detail` reads from its row.
    struct Parts {
        summary: RecipeSummary,
        body: Result<Vec<Section>, String>,
        metadata: serde_json::Value,
        servings_text: Option<String>,
        created_at: chrono::DateTime<chrono::Utc>,
        source_text: String,
    }
    fn parts<R: RowX + BodyRow>(row: &R) -> Parts {
        Parts {
            summary: summary_from_row(row),
            body: row.sections("body"),
            metadata: row.json("metadata"),
            servings_text: row.opt_str("servings_text"),
            created_at: row.time("created_at"),
            source_text: row.str("source_text"),
        }
    }
    let row: Option<Parts> = on_pool!(pool, |p| sqlx::query(sqlx::AssertSqlSafe(sql)).bind(path).fetch_optional(p).await?.as_ref().map(parts));
    let Parts { summary, body, metadata, servings_text, created_at, source_text } =
        row.ok_or_else(|| AppError::NotFound(format!("recipe {path} not found")))?;
    let sections = body.map_err(|e| AppError::Internal(format!("corrupt body: {e}")))?;
    let metadata = match metadata {
        serde_json::Value::Object(m) => m,
        _ => Default::default(),
    };
    let recipe = Recipe { metadata, sections };
    let pics = crate::images::pictures_of(&recipe);
    let info = picture_info(pool, &pics.all()).await?;
    let mut steps = recipe.steps_with_pictures(&pics);
    crate::images::resolve_steps(&mut steps, &info);
    let mut ingredients: Vec<crate::models::IngredientView> = recipe.ingredients().into_iter().map(Into::into).collect();
    // a failed lookup leaves the references unresolved (null); the detail itself still answers
    if let Err(e) = crate::service::ref_check::link_references(pool, path, &mut ingredients).await {
        tracing::warn!(path, error = %e, "recipe references could not be resolved");
    }
    let adapted_from_id = summary.adapted_from_id;
    let (weighable, weighable_small) = crate::density::weighable_both(ingredients.iter().map(|i| &i.ingredient));
    let cookware = recipe.cookware();
    let timers = recipe.timers();
    let Recipe { metadata, sections } = recipe;
    Ok(RecipeDetail {
        images: crate::images::resolve_list(&pics.gallery, &info),
        source_images: crate::images::resolve_list(&pics.sources, &info),
        external_images: pics.external,
        summary,
        servings_text,
        created_at,
        metadata,
        sections,
        steps,
        ingredients,
        cookware,
        timers,
        cook_source: source_text,
        // resolved by the service (`AppService::get_recipe`), which knows the other recipes
        adapted_from: None,
        adapted_from_id,
        weighable,
        weighable_small,
    })
}

/// The current source of a recipe. For a stale row (the latest blob failed to index)
/// `source_text` and `blob_sha` describe the current file in Git, not the last-known-good
/// parsed data, so nothing edits or exports the outdated text by accident.
pub struct StoredRecipe {
    pub id: Uuid,
    pub path: String,
    pub title: String,
    pub source_text: String,
    pub blob_sha: String,
    pub stale: bool,
}

const STORED_SQL: &str = "SELECT r.id, r.path, r.title, r.stale,
        CASE WHEN r.stale AND d.source_text IS NOT NULL THEN d.source_text ELSE r.source_text END AS source_text,
        CASE WHEN r.stale AND r.stale_blob_sha IS NOT NULL THEN r.stale_blob_sha ELSE r.blob_sha END AS blob_sha
    FROM recipes r LEFT JOIN index_diagnostics d ON d.path = r.path";

fn stored_from_row<R: RowX>(row: &R) -> StoredRecipe {
    StoredRecipe {
        id: row.uuid("id"),
        path: row.str("path"),
        title: row.str("title"),
        source_text: row.str("source_text"),
        blob_sha: row.str("blob_sha"),
        stale: row.bool("stale"),
    }
}

pub async fn get_stored(pool: &Pool, path: &str) -> AppResult<StoredRecipe> {
    let sql = format!("{STORED_SQL} WHERE r.path = $1");
    let row = on_pool!(pool, |p| sqlx::query(sqlx::AssertSqlSafe(sql)).bind(path).fetch_optional(p).await?.as_ref().map(stored_from_row));
    row.ok_or_else(|| AppError::NotFound(format!("recipe {path} not found")))
}

pub async fn all_stored(pool: &Pool) -> AppResult<Vec<StoredRecipe>> {
    let sql = format!("{STORED_SQL} ORDER BY r.path");
    Ok(on_pool!(pool, |p| sqlx::query(sqlx::AssertSqlSafe(sql)).fetch_all(p).await?.iter().map(stored_from_row).collect()))
}

/// A single ordered query keeps the export consistent without collecting every recipe.
/// Stop reading as soon as the writer closes its bounded channel.
pub async fn stream_stored(pool: &Pool, tx: tokio::sync::mpsc::Sender<StoredRecipe>) -> AppResult<()> {
    use futures_util::TryStreamExt;
    let sql = format!("{STORED_SQL} ORDER BY r.path");
    on_pool!(pool, |p| {
        let mut rows = sqlx::query(sqlx::AssertSqlSafe(sql)).fetch(p);
        while let Some(row) = rows.try_next().await? {
            if tx.send(stored_from_row(&row)).await.is_err() {
                break;
            }
        }
    });
    Ok(())
}

/// [`all_stored`] for the indexed recipes at `paths` only (unknown paths are left out), in
/// the same order.
pub async fn stored_by_paths(pool: &Pool, paths: &[String]) -> AppResult<Vec<StoredRecipe>> {
    if paths.is_empty() {
        return Ok(vec![]);
    }
    Ok(match pool {
        Pool::Pg(p) => {
            let sql = format!("{STORED_SQL} WHERE r.path = ANY($1) ORDER BY r.path");
            sqlx::query(sqlx::AssertSqlSafe(sql)).bind(paths).fetch_all(p).await?.iter().map(stored_from_row).collect()
        }
        Pool::Sqlite(db) => {
            let sql = format!("{STORED_SQL} WHERE r.path IN (SELECT value FROM json_each($1)) ORDER BY r.path");
            sqlx::query(sqlx::AssertSqlSafe(sql)).bind(sqlite::json_list(paths)).fetch_all(&db.pool).await?.iter().map(stored_from_row).collect()
        }
    })
}

/// Rows written by a reindex above which [`analyze`] runs after it (besides every full run).
pub const ANALYZE_AFTER_ROWS: usize = 50;

/// Refresh the planner statistics of the tables search, facets and listing read. Run after a
/// full or large reindex: until autovacuum (Postgres) gets to it, the planner sees the old
/// row counts and value lists. SQLite never collects statistics by itself, and
/// `PRAGMA optimize` does not always run an `ANALYZE`, so it gets an explicit one too.
pub async fn analyze(pool: &Pool) -> AppResult<()> {
    let sql = pool.pick("ANALYZE recipes, ingredients, recipe_tags, tags, image_files", "ANALYZE");
    on_pool!(pool, |p| sqlx::query(sql).execute(p).await.map(|_| ()))?;
    Ok(())
}

pub async fn count_recipes(pool: &Pool) -> AppResult<i64> {
    Ok(on_pool!(pool, |p| sqlx::query_scalar("SELECT count(*) FROM recipes").fetch_one(p).await)?)
}

/// [`count_recipes`] and [`count_stale`] in one statement (one snapshot): (recipes, stale).
pub async fn count_recipes_and_stale(pool: &Pool) -> AppResult<(i64, i64)> {
    let sql = "SELECT count(*), COALESCE(sum(CASE WHEN stale THEN 1 ELSE 0 END), 0) FROM recipes";
    Ok(on_pool!(pool, |p| sqlx::query_as(sql).fetch_one(p).await)?)
}

// ----- tags / categories -------------------------------------------------------

/// The names of every label of `kind`, without counting recipes ([`list_tags`] order).
pub async fn list_tag_names(pool: &Pool, kind: &str) -> AppResult<Vec<String>> {
    let sql = pool.pick("SELECT name FROM tags WHERE kind = $1 ORDER BY lower(name)", "SELECT name FROM tags WHERE kind = $1 ORDER BY name_key");
    Ok(on_pool!(pool, |p| sqlx::query_scalar(sql).bind(kind).fetch_all(p).await)?)
}

pub async fn list_tags(pool: &Pool, kind: &str) -> AppResult<Vec<TagInfo>> {
    let sql = pool.pick(
        "SELECT t.name, t.kind, t.declared, count(rt.recipe_path) AS n FROM tags t
         LEFT JOIN recipe_tags rt ON rt.tag_id = t.id WHERE t.kind = $1 GROUP BY t.id ORDER BY lower(t.name)",
        "SELECT t.name, t.kind, t.declared, count(rt.recipe_path) AS n FROM tags t
         LEFT JOIN recipe_tags rt ON rt.tag_id = t.id WHERE t.kind = $1 GROUP BY t.id ORDER BY t.name_key",
    );
    Ok(on_pool!(pool, |p| {
        let rows = sqlx::query(sql).bind(kind).fetch_all(p).await?;
        rows.iter().map(|r| TagInfo { name: r.get("name"), kind: r.get("kind"), recipes: r.get("n"), defined: r.get("declared"), group: None }).collect()
    }))
}

/// Every declared row as (kind, name), ordered by kind and name. Before the definitions file
/// is projected (`repo_state.taxonomy_source` is not `file`) these are the legacy
/// database-only definitions that `export-taxonomy` moves into the file.
pub async fn declared_tags(pool: &Pool) -> AppResult<Vec<(String, String)>> {
    let sql = pool.pick("SELECT kind, name FROM tags WHERE declared ORDER BY kind, lower(name)", "SELECT kind, name FROM tags WHERE declared ORDER BY kind, name_key");
    Ok(on_pool!(pool, |p| sqlx::query(sql).fetch_all(p).await?.iter().map(|r| (r.get("kind"), r.get("name"))).collect()))
}

/// Declared rows (kind, name) that `defs` does not define (case-insensitive).
pub async fn declared_not_in(conn: &mut Conn, defs: &crate::taxonomy::Definitions) -> AppResult<Vec<(String, String)>> {
    let sql = conn.pick("SELECT kind, name FROM tags WHERE declared ORDER BY kind, lower(name)", "SELECT kind, name FROM tags WHERE declared ORDER BY kind, name_key");
    let rows: Vec<(String, String)> = on_conn!(conn, |c| sqlx::query_as(sql).fetch_all(&mut *c).await)?;
    Ok(rows.into_iter().filter(|(k, n)| !defs.contains(k, n)).collect())
}

/// Make the `declared` flags follow `defs`: every definition gets a declared row (created if
/// no recipe uses it; the definition's spelling wins). With `exclusive`, every other row is
/// marked not declared, so `declared` is exactly the file (rows that are then unused are
/// removed by [`cleanup_orphan_tags`]); without it other declared rows are left alone (legacy
/// rows not migrated yet).
pub async fn project_definitions(conn: &mut Conn, defs: &crate::taxonomy::Definitions, exclusive: bool) -> AppResult<()> {
    let conn = match conn.kind() {
        ConnRef::Pg(c) => c,
        ConnRef::Sqlite(c) => return sqlite::project_definitions(c, defs, exclusive).await,
    };
    for kind in ["tag", "category"] {
        let names = defs.list(kind);
        if exclusive {
            let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
            sqlx::query("UPDATE tags SET declared = false WHERE kind = $1 AND declared AND NOT (lower(name) = ANY($2))")
                .bind(kind)
                .bind(&lower)
                .execute(&mut *conn)
                .await?;
        }
        for n in names {
            sqlx::query(
                "INSERT INTO tags (name, kind, declared) VALUES ($1, $2, true)
                 ON CONFLICT (kind, lower(name)) DO UPDATE SET declared = true, name = EXCLUDED.name",
            )
            .bind(n)
            .bind(kind)
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

/// Record (or replace) the diagnostic for the definitions file.
pub async fn record_taxonomy_diagnostic(conn: &mut Conn, blob_sha: &str, commit: &str, severity: &str, message: &str) -> AppResult<()> {
    upsert_diagnostic(conn, crate::taxonomy::DEFINITIONS_PATH, blob_sha, Some(commit), None, crate::taxonomy::DIAG_TAXONOMY, severity, message, "").await
}

// ----- ingredients -----------------------------------------------------------------

pub async fn list_ingredients(pool: &Pool, q: &IngredientListQuery) -> AppResult<Vec<IngredientInfo>> {
    let limit = q.limit.unwrap_or(100).clamp(1, 1000);
    let offset = q.offset.unwrap_or(0).max(0);
    let pattern = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(like_pattern);
    let pool = match pool {
        Pool::Pg(p) => p,
        Pool::Sqlite(db) => return sqlite::list_ingredients(&db.pool, pattern, limit, offset).await,
    };
    let rows = sqlx::query(
        "SELECT min(name) AS name, count(*) AS uses, count(DISTINCT recipe_path) AS recipes FROM ingredients
         WHERE ($1::text IS NULL OR name ILIKE $1) GROUP BY name_key
         ORDER BY recipes DESC, name_key LIMIT $2 OFFSET $3",
    )
    .bind(&pattern)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(|r| IngredientInfo { name: r.get("name"), uses: r.get("uses"), recipes: r.get("recipes") }).collect())
}

