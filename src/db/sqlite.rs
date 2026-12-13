//! What the SQLite backend does differently from Postgres: opening the file, its
//! migrations, and every statement that needs a Postgres construct in `mod.rs`.
//!
//! # Equivalents (the list in `mod.rs`, in the same order)
//!
//! * Full-text search: the FTS5 table `recipes_fts` (title / labels / body, weighted
//!   10 : 4 : 2 like the A / B / C weights), written by [`upsert_recipe`], emptied by a
//!   trigger when a recipe row goes; the query text comes from `fts::translate_with` (with the
//!   completions of `search_words`, read with `row_number() OVER (PARTITION BY ..)` where
//!   Postgres uses a `LATERAL .. LIMIT`), so no input
//!   is an FTS5 syntax error. There is no size limit like the tsvector's.
//! * `jsonb`: JSON text; `json_each`, `json_object`, `json_set`, `->>`, `json_group_array`.
//! * Arrays: a JSON array of strings, stored (`identity_diagnostics.paths`), returned
//!   (`json_group_array(.. ORDER BY ..)`) and bound: `x IN (SELECT value FROM json_each(?))`
//!   takes any number of values in one parameter ([`json_list`]).
//! * `ILIKE`: `LIKE .. ESCAPE '\'` on the `*_key` columns, which hold the lowercase text made
//!   by the server, with the pattern lowercased the same way. SQLite's own `LIKE` and
//!   `lower()` only fold ASCII letters; this way "CRÈME" finds "crème", as on Postgres.
//!   Labels are unique per `(kind, name_key)` for the same reason.
//! * `DISTINCT ON`: `row_number() OVER (PARTITION BY ..)`; `UPDATE .. FROM` exists.
//! * `COLLATE "C"`: nothing to write; text compares by code point (BINARY) already.
//! * `ON CONFLICT` and `RETURNING`: the same, on the `name_key` column where Postgres uses
//!   the expression `lower(name)`. `RETURNING (xmax = 0)`: a lookup before the upsert, inside
//!   the write transaction.
//! * The `user_state` schema: tables with the prefix `user_state_`.
//! * Advisory locks: a write transaction (`BEGIN IMMEDIATE`, see `super::begin`), also
//!   around the migrations.
//! * Catalog: `sqlite_master`.
//! * Time: text, UTC, fixed width (`backend::sqlite_ts`), written from the server's clock
//!   where Postgres uses `now()`; an interval is a cutoff computed here ([`days_ago`]).
//! * `uuid`: hyphenated text.
//! * Random numbers: `(random() & 9223372036854775807) % 9000000000000000 + 1`.
//! * Savepoints: the same statements. A failed statement does not end a SQLite transaction,
//!   but the savepoint still takes back the rows a file wrote before it failed.
//! * Error classes: the primary result code ([`is_data_code`], [`is_unreachable_code`]).
//! * Smaller things: `DELETE FROM t AS x`; `IS NOT` for `IS DISTINCT FROM`; `true` / `false`
//!   are 1 / 0; integer keys are `INTEGER PRIMARY KEY`.

use std::str::FromStr;
use std::time::Duration;

use chrono::Utc;
use serde_json::Value;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqliteConnection, SqlitePool};
use uuid::Uuid;

use super::backend::{sqlite_now, sqlite_ts, RowX};
use super::fts::{self, Expansions, FtsQuery};
use super::{summary_from_row, IdentityDiag};
use crate::error::{AppError, AppResult};
use crate::models::*;

/// How long a statement waits for another process's write transaction before it fails with
/// "database is locked".
pub(super) const BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// Open (and create, if needed) the SQLite file `url` names (`sqlite:<path>`,
/// `sqlite://<path>`; sqlx's query parameters such as `?mode=ro` are honoured).
///
/// * WAL journal: readers do not block the writer and the writer does not block readers.
/// * Foreign keys on (per connection, SQLite's default is off).
/// * A busy timeout ([`BUSY_TIMEOUT`]) for the write lock held by another process.
/// * `synchronous = NORMAL`, which is safe with WAL (a power cut can lose the last
///   transactions, never corrupt the file).
/// * Several connections: a read on the pool never waits for an open write transaction, so
///   a transaction cannot block itself by reading through the pool.
///
/// The directory of the file must exist: a mistyped path is reported instead of creating
/// directories. An in-memory database is refused: every pooled connection would have to
/// share it through SQLite's shared cache, which has neither WAL nor the busy timeout.
///
/// `tuning`: the page cache of each connection, the memory map and where temporary data goes
/// (`cache_size`, `mmap_size`, `temp_store`), set on every connection the pool opens.
pub(super) async fn connect(url: &str, tuning: &crate::config::SqliteTuning) -> AppResult<SqlitePool> {
    let url = url.trim();
    if url.contains(":memory:") || url.contains("mode=memory") {
        return Err(AppError::Internal("an in-memory SQLite database is not supported; name a file (sqlite:/path/to/simmer.db)".into()));
    }
    let opts = SqliteConnectOptions::from_str(url)?;
    let file = opts.get_filename().to_path_buf();
    if let Some(dir) = file.parent().filter(|d| !d.as_os_str().is_empty())
        && !dir.is_dir()
    {
        return Err(AppError::Internal(format!(
            "the directory {} of the SQLite database {} does not exist; create it first",
            dir.display(),
            file.display()
        )));
    }
    let opts = opts
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(BUSY_TIMEOUT)
        .synchronous(SqliteSynchronous::Normal)
        // a negative cache_size is in KiB
        .pragma("cache_size", format!("-{}", tuning.cache_bytes / 1024))
        .pragma("mmap_size", tuning.mmap_bytes.to_string())
        .pragma("temp_store", if tuning.temp_store_memory { "MEMORY" } else { "FILE" });
    Ok(SqlitePoolOptions::new().max_connections(super::SQLITE_MAX_CONNECTIONS).acquire_timeout(Duration::from_secs(10)).connect_with(opts).await?)
}

pub(super) fn migrator() -> sqlx::migrate::Migrator {
    sqlx::migrate!("./migrations-sqlite")
}

pub(super) fn latest_known_migration() -> i64 {
    migrator().iter().map(|m| m.version).max().unwrap_or(0)
}

/// Run the SQLite migrations, all inside one write transaction: a second process that starts
/// at the same time waits for it and then finds nothing left to do. (sqlx has no migration
/// lock for SQLite.) Refuses a file with migrations newer than this binary knows.
///
/// A database that is about to be changed is copied first (`sqlite_backup`); when the copy
/// cannot be made, the migration does not run.
pub(super) async fn migrate(pool: &SqlitePool) -> AppResult<()> {
    migrate_with(pool, &migrator()).await
}

/// [`migrate`] with the given migrations (the tests pass an older release's).
pub(super) async fn migrate_with(pool: &SqlitePool, migrator: &sqlx::migrate::Migrator) -> AppResult<()> {
    let known: std::collections::HashSet<i64> = migrator.iter().map(|m| m.version).collect();
    let latest = known.iter().copied().max().unwrap_or(0);
    let newer_than_known = |applied: Vec<i64>| -> AppResult<()> {
        let unknown: Vec<i64> = applied.into_iter().filter(|v| !known.contains(v) && *v > latest).collect();
        if unknown.is_empty() { Ok(()) } else { Err(super::schema_newer_error(&unknown, latest)) }
    };
    const HAS_TABLE: &str = "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations')";
    const APPLIED: &str = "SELECT version FROM _sqlx_migrations ORDER BY version";
    // Before the copy: a file from a newer release is refused untouched, with no copy made.
    if sqlx::query_scalar::<_, bool>(HAS_TABLE).fetch_one(pool).await? {
        newer_than_known(sqlx::query_scalar(APPLIED).fetch_all(pool).await?)?;
    }
    // VACUUM cannot run inside a transaction, so the copy comes before the write lock.
    super::sqlite_backup::before_migration(pool, &known).await?;
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    if sqlx::query_scalar::<_, bool>(HAS_TABLE).fetch_one(&mut *tx).await? {
        newer_than_known(sqlx::query_scalar(APPLIED).fetch_all(&mut *tx).await?)?;
    }
    migrator.run_direct(None, &mut *tx, false).await.map_err(|e| AppError::Internal(format!("migration failed: {e}")))?;
    tx.commit().await?;
    Ok(())
}

// ----- errors ----------------------------------------------------------------------

pub(super) const SQLITE_TOOBIG: i32 = 18;

/// The primary SQLite result code of a database error; `None` for a Postgres error.
pub(super) fn primary_code(e: &(dyn sqlx::error::DatabaseError + 'static)) -> Option<i32> {
    let e = e.try_downcast_ref::<sqlx::sqlite::SqliteError>()?;
    // sqlx reports the extended code; its low byte is the primary code
    let extended: i32 = sqlx::error::DatabaseError::code(e)?.parse().ok()?;
    Some(extended & 0xff)
}

/// Result codes caused by the data of the row being written: `SQLITE_TOOBIG` (18, a string
/// or row over the size limit), `SQLITE_CONSTRAINT` (19: CHECK, NOT NULL, UNIQUE, foreign
/// key), `SQLITE_MISMATCH` (20, wrong type for a rowid) and `SQLITE_RANGE` (25).
pub(super) fn is_data_code(code: i32) -> bool {
    matches!(code, 18 | 19 | 20 | 25)
}

/// Result codes that mean the file cannot be used at all: `SQLITE_IOERR` (10),
/// `SQLITE_CORRUPT` (11), `SQLITE_CANTOPEN` (14), `SQLITE_NOTADB` (26). Not `SQLITE_BUSY`
/// (5): a locked file is there, and trying again can work.
pub(super) fn is_unreachable_code(code: i32) -> bool {
    matches!(code, 10 | 11 | 14 | 26)
}

// ----- values ----------------------------------------------------------------------

/// A list of strings as one bound parameter: `x IN (SELECT value FROM json_each(?))`.
pub(super) fn json_list<S: AsRef<str>>(items: &[S]) -> String {
    Value::Array(items.iter().map(|s| Value::String(s.as_ref().to_string())).collect()).to_string()
}

/// A uuid as it is stored.
pub(super) fn id_text(id: &Uuid) -> String {
    id.hyphenated().to_string()
}

/// The stored form of the time `days` days ago (`now() - make_interval(days => ..)`).
pub(super) fn days_ago(days: i32) -> String {
    sqlite_ts(Utc::now() - chrono::Duration::days(days as i64))
}

// ----- index writer ------------------------------------------------------------------

pub(super) async fn set_state(conn: &mut SqliteConnection, key: &str, value: &str) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO repo_state (key, value, updated_at) VALUES ($1, $2, $3)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(value)
    .bind(sqlite_now())
    .execute(conn)
    .await?;
    Ok(())
}

/// Insert or replace the `recipes` row and its search document.
pub(super) async fn upsert_recipe(conn: &mut SqliteConnection, r: &super::index_write::RecipeRow<'_>) -> AppResult<()> {
    let d = r.derived;
    let seq: i64 = sqlx::query_scalar(
        "INSERT INTO recipes (id, path, slug, title, title_key, description, description_key, servings, servings_text, prep_minutes,
                              cook_minutes, total_minutes, source, metadata, body, source_text, content_hash, blob_sha, commit_sha,
                              id_source, id_error, image_path, image_generated, created_at, updated_at, author, title_norm, title_norm_stripped,
                              adapted_from)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24,$24,
                 -- recipes.author from the metadata ($14): index_write::PG_AUTHOR_OF_12 in SQLite
                 (SELECT CASE a.type
                           WHEN 'text' THEN NULLIF(trim(a.value, ' ' || char(9, 13, 10)), '')
                           WHEN 'integer' THEN CAST(a.value AS TEXT)
                           WHEN 'real' THEN CAST(a.value AS TEXT)
                           WHEN 'array' THEN (SELECT NULLIF(group_concat(e.value, ', '), '') FROM json_each(a.value) e WHERE e.type = 'text')
                         END
                    FROM json_each($14) a
                   WHERE replace(replace(replace(lower(trim(a.key, ' ' || char(9, 13, 10))), ' ', '_'), '-', '_'), '.', '_') = 'author'
                   ORDER BY a.key <> 'author', a.key LIMIT 1),
                 $25, $26, $27)
         ON CONFLICT (path) DO UPDATE SET
            id=excluded.id, id_source=excluded.id_source, id_error=excluded.id_error, slug=excluded.slug, title=excluded.title,
            title_key=excluded.title_key, description=excluded.description, description_key=excluded.description_key,
            servings=excluded.servings, servings_text=excluded.servings_text, prep_minutes=excluded.prep_minutes,
            cook_minutes=excluded.cook_minutes, total_minutes=excluded.total_minutes, source=excluded.source,
            metadata=excluded.metadata, body=excluded.body, source_text=excluded.source_text,
            content_hash=excluded.content_hash, blob_sha=excluded.blob_sha, commit_sha=excluded.commit_sha,
            image_path=excluded.image_path, image_generated=excluded.image_generated,
            author=excluded.author, title_norm=excluded.title_norm, title_norm_stripped=excluded.title_norm_stripped,
            adapted_from=excluded.adapted_from,
            stale=0, stale_blob_sha=NULL, updated_at=excluded.updated_at
         RETURNING seq",
    )
    .bind(id_text(&r.id))
    .bind(r.path)
    .bind(r.slug)
    .bind(r.title)
    .bind(r.title.to_lowercase())
    .bind(&d.description)
    .bind(d.description.as_deref().unwrap_or_default().to_lowercase())
    .bind(d.servings)
    .bind(&d.servings_text)
    .bind(d.prep_minutes)
    .bind(d.cook_minutes)
    .bind(d.total_minutes)
    .bind(&d.source)
    .bind(r.metadata.to_string())
    .bind(r.body.to_string())
    .bind(r.source)
    .bind(super::content_hash(r.source))
    .bind(r.blob_sha)
    .bind(r.commit_sha)
    .bind(r.id_source)
    .bind(r.id_error)
    .bind(r.image_path)
    .bind(r.image_generated)
    .bind(sqlite_now())
    .bind(r.title_norm)
    .bind(r.title_norm_stripped)
    .bind(r.adapted_from.as_ref().map(id_text))
    .fetch_one(&mut *conn)
    .await?;
    let [title, labels, body] = r.search.weighted();
    sqlx::query("DELETE FROM recipes_fts WHERE rowid = $1").bind(seq).execute(&mut *conn).await?;
    sqlx::query("INSERT INTO recipes_fts (rowid, title, labels, body) VALUES ($1, $2, $3, $4)")
        .bind(seq)
        .bind(title)
        .bind(labels)
        .bind(body)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// `super::update_image_files`: one `DELETE` for the files that are gone, multi-row upserts
/// for the new and changed ones.
pub(super) async fn update_image_files(conn: &mut SqliteConnection, gone: &[String], changed: &[&super::ImageFileRow]) -> AppResult<()> {
    if !gone.is_empty() {
        sqlx::query("DELETE FROM image_files WHERE path IN (SELECT value FROM json_each($1))").bind(json_list(gone)).execute(&mut *conn).await?;
    }
    insert_chunked(conn, "INSERT INTO image_files (path, hash, is_thumb, blob_sha, bytes, width, height) ", 7, changed, |b, r| {
        b.push_bind(r.path.clone()).push_bind(r.hash.clone()).push_bind(r.is_thumb).push_bind(r.blob_sha.clone()).push_bind(r.bytes).push_bind(r.width).push_bind(r.height);
    }, |qb| {
        qb.push(
            " ON CONFLICT (path) DO UPDATE SET hash = excluded.hash, is_thumb = excluded.is_thumb, blob_sha = excluded.blob_sha,
              bytes = excluded.bytes, width = excluded.width, height = excluded.height",
        );
    })
    .await
}

/// `index_write::clear_old_rows`: one `DELETE` per child table (only when the file had a row)
/// and the diagnostic (only when there is one).
pub(super) async fn clear_old_rows(conn: &mut SqliteConnection, path: &str, existed: bool, diagnostic: bool) -> AppResult<()> {
    if existed {
        for table in super::index_write::CHILD_TABLES {
            let sql = match table {
                "ingredients" => "DELETE FROM ingredients WHERE recipe_path = $1",
                "cookware" => "DELETE FROM cookware WHERE recipe_path = $1",
                "steps" => "DELETE FROM steps WHERE recipe_path = $1",
                "timers" => "DELETE FROM timers WHERE recipe_path = $1",
                "recipe_images" => "DELETE FROM recipe_images WHERE recipe_path = $1",
                "recipe_tags" => "DELETE FROM recipe_tags WHERE recipe_path = $1",
                "recipe_source_links" => "DELETE FROM recipe_source_links WHERE recipe_path = $1",
                other => return Err(crate::error::AppError::Internal(format!("no DELETE for child table {other}"))),
            };
            sqlx::query(sql).bind(path).execute(&mut *conn).await?;
        }
    }
    if existed || diagnostic {
        sqlx::query("DELETE FROM index_diagnostics WHERE path = $1").bind(path).execute(&mut *conn).await?;
    }
    Ok(())
}

/// Run `<head> VALUES (..), (..) <tail>` for `items`, as many rows per statement as fit in
/// [`super::index_write::SQLITE_MAX_BINDS`] (`columns` binds per row, one more kept for
/// `tail`), in order.
async fn insert_chunked<T>(
    conn: &mut SqliteConnection,
    head: &str,
    columns: usize,
    items: &[T],
    mut push: impl FnMut(&mut sqlx::query_builder::Separated<'_, sqlx::Sqlite, &'static str>, &T),
    tail: impl Fn(&mut sqlx::QueryBuilder<sqlx::Sqlite>),
) -> AppResult<()> {
    let per = ((super::index_write::SQLITE_MAX_BINDS - 1) / columns).max(1);
    for chunk in items.chunks(per) {
        let mut qb = sqlx::QueryBuilder::<sqlx::Sqlite>::new(head);
        qb.push_values(chunk, |mut b, item| push(&mut b, item));
        tail(&mut qb);
        qb.build().execute(&mut *conn).await?;
    }
    Ok(())
}

/// `index_write::insert_child_rows`: one multi-row `INSERT` per table (more when a table has
/// more rows than fit in one statement), rows in order. Labels: new ones with this recipe's
/// spelling, then the links, joined to `tags` by `(kind, name_key)`.
pub(super) async fn insert_child_rows(conn: &mut SqliteConnection, path: &str, rows: &super::index_write::ChildRows) -> AppResult<()> {
    let p = path.to_string();
    insert_chunked(
        conn,
        "INSERT INTO ingredients (recipe_path, position, step_position, quantity, quantity_value, unit, name, name_key, note, modifiers) ",
        10,
        &rows.ingredients,
        |b, r| {
            b.push_bind(p.clone())
                .push_bind(r.position)
                .push_bind(r.step_position)
                .push_bind(r.quantity.clone())
                .push_bind(r.quantity_value)
                .push_bind(r.unit.clone())
                .push_bind(r.name.clone())
                .push_bind(r.name_key.clone())
                .push_bind(r.note.clone())
                .push_bind(r.modifiers.clone());
        },
        |_| {},
    )
    .await?;
    insert_chunked(conn, "INSERT INTO cookware (recipe_path, position, step_position, name, quantity) ", 5, &rows.cookware, |b, r| {
        b.push_bind(p.clone()).push_bind(r.position).push_bind(r.step_position).push_bind(r.name.clone()).push_bind(r.quantity.clone());
    }, |_| {})
    .await?;
    insert_chunked(conn, "INSERT INTO steps (recipe_path, position, section_name, text, segments, timer_seconds) ", 6, &rows.steps, |b, r| {
        b.push_bind(p.clone())
            .push_bind(r.position)
            .push_bind(r.section_name.clone())
            .push_bind(r.text.clone())
            .push_bind(r.segments.to_string())
            .push_bind(r.timer_seconds);
    }, |_| {})
    .await?;
    insert_chunked(conn, "INSERT INTO timers (recipe_path, position, step_position, name, quantity, unit, seconds) ", 7, &rows.timers, |b, r| {
        b.push_bind(p.clone())
            .push_bind(r.position)
            .push_bind(r.step_position)
            .push_bind(r.name.clone())
            .push_bind(r.quantity.clone())
            .push_bind(r.unit.clone())
            .push_bind(r.seconds);
    }, |_| {})
    .await?;
    insert_chunked(conn, "INSERT INTO recipe_images (recipe_path, role, position, step_position, image_path, hash) ", 6, &rows.images, |b, r| {
        b.push_bind(p.clone()).push_bind(r.role).push_bind(r.position).push_bind(r.step_position).push_bind(r.image_path.clone()).push_bind(r.hash.clone());
    }, |_| {})
    .await?;
    insert_chunked(conn, "INSERT INTO tags (name, name_key, kind) ", 3, &rows.labels, |b, r| {
        b.push_bind(r.name.clone()).push_bind(r.name.to_lowercase()).push_bind(r.kind);
    }, |qb| {
        qb.push(" ON CONFLICT (kind, name_key) DO NOTHING");
    })
    .await?;
    let numbered: Vec<(i64, &super::index_write::LabelRow)> = rows.labels.iter().enumerate().map(|(i, l)| (i as i64, l)).collect();
    insert_chunked(conn, "WITH v(ord, kind, name_key, name) AS (", 4, &numbered, |b, (i, r)| {
        b.push_bind(*i).push_bind(r.kind).push_bind(r.name.to_lowercase()).push_bind(r.name.clone());
    }, |qb| {
        // "WHERE true": an upsert after INSERT .. SELECT needs it (SQLite's parsing ambiguity)
        qb.push(") INSERT INTO recipe_tags (recipe_path, tag_id, name) SELECT ")
            .push_bind(p.clone())
            .push(", t.id, v.name FROM v JOIN tags t ON t.kind = v.kind AND t.name_key = v.name_key WHERE true ORDER BY v.ord ON CONFLICT DO NOTHING");
    })
    .await?;
    insert_chunked(conn, "INSERT INTO recipe_source_links (url_norm, recipe_path) ", 2, &rows.source_links, |b, url| {
        b.push_bind(url.clone()).push_bind(p.clone());
    }, |_| {})
    .await?;
    Ok(())
}

pub(super) async fn picture_info(pool: &SqlitePool, paths: &[String]) -> AppResult<std::collections::HashMap<String, crate::images::PictureInfo>> {
    let rows = sqlx::query(
        "SELECT f.path, f.width, f.height,
                (SELECT t.path FROM image_files t WHERE t.hash = f.hash AND t.is_thumb ORDER BY t.path LIMIT 1) AS thumb
         FROM image_files f WHERE f.path IN (SELECT value FROM json_each($1)) AND NOT f.is_thumb",
    )
    .bind(json_list(paths))
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let info = crate::images::PictureInfo {
                width: r.get::<Option<i32>, _>("width").map(|v| v as u32),
                height: r.get::<Option<i32>, _>("height").map(|v| v as u32),
                thumb: r.get("thumb"),
            };
            (r.get::<String, _>("path"), info)
        })
        .collect())
}

/// `fields`: path, blob sha, class, severity, message, raw source.
pub(super) async fn upsert_diagnostic(conn: &mut SqliteConnection, fields: [&str; 6], commit_sha: Option<&str>, file_commit: Option<&str>) -> AppResult<()> {
    let [path, blob_sha, class, severity, message, raw_source] = fields;
    sqlx::query(
        "INSERT INTO index_diagnostics (path, blob_sha, commit_sha, file_commit, class, severity, message, source_text, recorded_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (path) DO UPDATE SET
            recorded_at = CASE WHEN index_diagnostics.blob_sha = excluded.blob_sha
                               THEN index_diagnostics.recorded_at ELSE excluded.recorded_at END,
            blob_sha = excluded.blob_sha, commit_sha = excluded.commit_sha, file_commit = excluded.file_commit,
            class = excluded.class, severity = excluded.severity,
            message = excluded.message, source_text = excluded.source_text",
    )
    .bind(path)
    .bind(blob_sha)
    .bind(commit_sha)
    .bind(file_commit)
    .bind(class)
    .bind(severity)
    .bind(message)
    .bind(raw_source)
    .bind(sqlite_now())
    .execute(conn)
    .await?;
    Ok(())
}

/// See [`super::refresh_label_names`]; the lists hold lowercase names. The Postgres
/// statement also asks that the new name equals the old one without regard to case; here
/// that holds by construction (a link is only made to the row with its `name_key`).
pub(super) async fn refresh_label_names(conn: &mut SqliteConnection, file_mode: bool, defined_tags: &[String], defined_categories: &[String]) -> AppResult<()> {
    sqlx::query(
        "WITH counts AS (
             SELECT tag_id, name, count(*) AS n FROM recipe_tags GROUP BY tag_id, name
         ), best AS (
             SELECT tag_id, name FROM (
                 SELECT tag_id, name, row_number() OVER (PARTITION BY tag_id ORDER BY n DESC, name) AS k FROM counts
             ) WHERE k = 1
         )
         UPDATE tags SET name = best.name FROM best
         WHERE tags.id = best.tag_id
           AND tags.name <> best.name
           AND NOT (tags.declared AND $1)
           AND NOT (tags.kind = 'tag' AND tags.name_key IN (SELECT value FROM json_each($2)))
           AND NOT (tags.kind = 'category' AND tags.name_key IN (SELECT value FROM json_each($3)))",
    )
    .bind(file_mode)
    .bind(json_list(defined_tags))
    .bind(json_list(defined_categories))
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) async fn insert_identity_diagnostic(conn: &mut SqliteConnection, d: &IdentityDiag, commit_sha: &str) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO identity_diagnostics (path, class, severity, recipe_id, paths, winner, message, commit_sha)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (path, class) DO UPDATE SET severity = excluded.severity, recipe_id = excluded.recipe_id,
            paths = excluded.paths, winner = excluded.winner, message = excluded.message, commit_sha = excluded.commit_sha",
    )
    .bind(&d.path)
    .bind(d.class)
    .bind(d.severity)
    .bind(d.recipe_id.as_ref().map(id_text))
    .bind(json_list(&d.paths))
    .bind(&d.winner)
    .bind(&d.message)
    .bind(commit_sha)
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) async fn project_definitions(conn: &mut SqliteConnection, defs: &crate::taxonomy::Definitions, exclusive: bool) -> AppResult<()> {
    for kind in ["tag", "category"] {
        let names = defs.list(kind);
        if exclusive {
            let lower: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
            sqlx::query("UPDATE tags SET declared = false WHERE kind = $1 AND declared AND name_key NOT IN (SELECT value FROM json_each($2))")
                .bind(kind)
                .bind(json_list(&lower))
                .execute(&mut *conn)
                .await?;
        }
        for n in names {
            let key = n.to_lowercase();
            sqlx::query(
                "INSERT INTO tags (name, name_key, kind, declared) VALUES ($1, $2, $3, true)
                 ON CONFLICT (kind, name_key) DO UPDATE SET declared = true, name = excluded.name",
            )
            .bind(n)
            .bind(key)
            .bind(kind)
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

// ----- queries -----------------------------------------------------------------------

/// The SQLite form of `super::SUMMARY_COLS` (same column names; arrays and `image_info` are
/// JSON text).
pub(super) const SUMMARY_COLS: &str = "r.id, r.id_source, r.id_state,
    CASE WHEN r.id_state = 'unique' THEN '[]'
         ELSE (SELECT json_group_array(o.path ORDER BY o.path) FROM recipes o
      WHERE o.id = r.id AND o.path <> r.path AND o.id_source = 'persistent' AND r.id_source = 'persistent') END AS id_conflict_paths,
    r.path, r.slug, r.title, r.description, r.servings, r.prep_minutes, r.cook_minutes,
    r.total_minutes, r.source,
    r.author, r.adapted_from,
    r.blob_sha, r.commit_sha, r.updated_at, r.stale,
    d.blob_sha AS diag_blob_sha, d.commit_sha AS diag_commit_sha, d.message AS diag_message, d.recorded_at AS diag_recorded_at,
    d.file_commit AS diag_file_commit, d.class AS diag_class, d.severity AS diag_severity,
    (SELECT json_group_array(t.name ORDER BY t.name_key) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
      WHERE rt.recipe_path = r.path AND t.kind = 'tag') AS tags,
    (SELECT json_group_array(t.name ORDER BY t.name_key) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
      WHERE rt.recipe_path = r.path AND t.kind = 'category') AS categories,
    (SELECT json_group_array(x.name ORDER BY x.pos) FROM
        (SELECT min(i.name) AS name, min(i.position) AS pos FROM ingredients i
          WHERE i.recipe_path = r.path GROUP BY i.name_key ORDER BY pos LIMIT 6) x) AS ingredient_names,
    r.image_path, r.image_generated,
    (SELECT json_object('width', f.width, 'height', f.height,
                        'thumb', (SELECT t.path FROM image_files t WHERE t.hash = f.hash AND t.is_thumb ORDER BY t.path LIMIT 1))
       FROM image_files f WHERE f.path = r.image_path) AS image_info";

/// SQLite refuses a LIKE pattern longer than this many bytes (SQLITE_MAX_LIKE_PATTERN_LENGTH).
const MAX_LIKE_PATTERN: usize = 50_000;

/// The rank when nothing ranks. Not a bare `0`: an integer in ORDER BY is a column number.
const NO_RANK: &str = "(0 + 0)";

/// The text search of [`list_recipes`] and [`facet_rows`] as SQL: what Postgres writes as
/// `search_doc @@ to_tsquery('english', ..)` (whole words and word prefixes, see `fts`).
pub(super) struct Search {
    /// `WITH ..` clause (or empty) that gives the full-text matches and their rank.
    pub with: String,
    /// `LEFT JOIN ..` on that clause (or empty).
    pub join: &'static str,
    /// The condition on `r`; true for every recipe when there is no search text, false when
    /// the text has no term (stop words or punctuation only).
    pub condition: String,
    /// The rank expression, larger is better.
    pub rank: &'static str,
    /// The bound values, in order: they are the parameters `$first ..`.
    pub binds: Vec<String>,
}

/// `text`: the trimmed search text, if any. `first`: the number of the first parameter this
/// search may use. `ex`: the completions of its fragments (`search_words::expansions`).
pub(super) fn search(text: Option<&str>, first: usize, ex: &Expansions) -> Search {
    let Some(text) = text else {
        return Search { with: String::new(), join: "", condition: "1".into(), rank: NO_RANK, binds: vec![] };
    };
    let mut binds = vec![];
    let mut next = first;
    let fts: FtsQuery = fts::translate_with(text, ex);
    let mut alternatives: Vec<String> = vec![];
    let (mut with, mut join, mut rank) = (String::new(), "", NO_RANK);
    if let Some(positive) = fts.positive {
        with = format!("WITH f AS MATERIALIZED (SELECT rowid AS seq, rank AS score FROM recipes_fts WHERE recipes_fts MATCH ${next}) ");
        join = " LEFT JOIN f ON f.seq = r.seq";
        // FTS5's rank is smaller (more negative) for a better match
        rank = "COALESCE(-f.score, 0.0)";
        alternatives.push("f.seq IS NOT NULL".into());
        binds.push(positive);
        next += 1;
    }
    for negative in fts.negative_only {
        alternatives.push(format!("r.seq NOT IN (SELECT rowid FROM recipes_fts WHERE recipes_fts MATCH ${next})"));
        binds.push(negative);
        next += 1;
    }
    if alternatives.is_empty() {
        alternatives.push("0".into());
    }
    Search { with, join, condition: alternatives.join(" OR "), rank, binds }
}

/// One bound value of [`list_recipes`].
enum Bind {
    Text(String),
    Int(i64),
}

/// See [`super::list_recipes`]: the same shape (filters written only when set, the page cut
/// before the summary columns are computed). The full-text clause comes from [`search`].
pub(super) async fn list_recipes(pool: &SqlitePool, q: &ListQuery, ex: &Expansions) -> AppResult<RecipeList> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let offset = q.offset.unwrap_or(0).max(0);
    let text = q.q.as_ref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let tags = q.tag_filters();
    let category = q.category.as_deref().filter(|s| !s.trim().is_empty()).map(str::to_lowercase);
    let ingredient = q.ingredient.as_deref().filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_lowercase());
    // parameters are numbered as they are used: the search's first, then the filters that
    // are set (SQLite counts parameters up to the highest number used)
    let s = search(text.as_deref(), 1, ex);
    let mut binds: Vec<Bind> = s.binds.iter().cloned().map(Bind::Text).collect();
    let mut param = |v: Bind| {
        binds.push(v);
        format!("${}", binds.len())
    };
    let mut conds: Vec<String> = vec![];
    if text.is_some() {
        conds.push(format!("({})", s.condition));
    }
    if !tags.is_empty() {
        // tags are unique per (kind, name_key): a recipe with every one has that many rows
        let p = param(Bind::Text(json_list(&tags)));
        let k = param(Bind::Int(tags.len() as i64));
        conds.push(format!(
            "r.path IN (SELECT rt.recipe_path FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                         WHERE t.kind = 'tag' AND t.name_key IN (SELECT value FROM json_each({p})) GROUP BY rt.recipe_path HAVING count(*) = {k})"
        ));
    }
    if let Some(c) = category {
        let p = param(Bind::Text(c));
        conds.push(format!(
            "EXISTS (SELECT 1 FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
                      WHERE rt.recipe_path = r.path AND t.kind = 'category' AND t.name_key = {p})"
        ));
    }
    if let Some(i) = ingredient {
        let p = param(Bind::Text(i));
        conds.push(format!("EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name_key = {p})"));
    }
    match super::variation_conds(q, |id| param(Bind::Text(id)), |p| p.to_string()) {
        Some(c) => conds.extend(c),
        None => return Ok(RecipeList { total: 0, limit, offset, recipes: vec![] }),
    }
    let lim = param(Bind::Int(limit));
    let off = param(Bind::Int(offset));
    let filter = if conds.is_empty() { String::new() } else { format!("WHERE {}", conds.join("\n AND ")) };
    let (rank_col, inner_order, outer_order) = if s.rank == NO_RANK {
        (String::new(), "r.title_key, r.path", "page.title_key, page.path")
    } else {
        (format!("{} AS rnk, ", s.rank), "rnk DESC, r.title_key, r.path", "page.rnk DESC, page.title_key, page.path")
    };
    let with = if s.with.is_empty() { "WITH ".to_string() } else { format!("{}, ", s.with.trim_end()) };
    // with no filter the page is read in index order (recipes_title_key_path_idx) and the
    // total is a plain count, so the page needs no visit of every row
    let (window, count, total, cross) = if conds.is_empty() {
        ("", ", n AS (SELECT count(*) AS total FROM recipes)", "n.total", " CROSS JOIN n")
    } else {
        (", count(*) OVER() AS total", "", "page.total", "")
    };
    let sql = format!(
        "{with}page AS (
             SELECT r.path, {rank_col}r.title_key{window}
             FROM recipes r{join}
             {filter}
             ORDER BY {inner_order}
             LIMIT {lim} OFFSET {off}){count}
         SELECT {SUMMARY_COLS}, {total} AS total
         FROM page JOIN recipes r ON r.path = page.path{cross} LEFT JOIN index_diagnostics d ON d.path = r.path
         ORDER BY {outer_order}",
        join = s.join,
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for b in binds {
        query = match b {
            Bind::Text(v) => query.bind(v),
            Bind::Int(v) => query.bind(v),
        };
    }
    let rows = query.fetch_all(pool).await?;
    let total = rows.first().map(|r| r.i64("total")).unwrap_or(0);
    Ok(RecipeList { total, limit, offset, recipes: rows.iter().map(summary_from_row).collect() })
}

/// See [`super::facet_rows`]: one row per matching recipe, the labels joined and grouped.
pub(super) async fn facet_rows(pool: &SqlitePool, q: &ListQuery, ex: &Expansions) -> AppResult<Vec<(Vec<String>, Vec<String>)>> {
    let text = q.q.as_ref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let ingredient = q.ingredient.as_deref().filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_lowercase());
    // the same text, ingredient and variation conditions as `list_recipes`
    let s = search(text.as_deref(), 2, ex);
    let mut extra: Vec<String> = vec![];
    let Some(variation) = super::variation_conds(
        q,
        |id| {
            extra.push(id);
            format!("${}", 1 + s.binds.len() + extra.len())
        },
        |p| p.to_string(),
    ) else {
        return Ok(vec![]);
    };
    let variation: String = variation.iter().map(|c| format!("\n           AND {c}")).collect();
    let sql = format!(
        "{with}SELECT json_group_array(t.name_key) FILTER (WHERE t.kind = 'tag') AS tags,
                       json_group_array(t.name_key) FILTER (WHERE t.kind = 'category') AS categories
         FROM recipes r{join} LEFT JOIN recipe_tags rt ON rt.recipe_path = r.path LEFT JOIN tags t ON t.id = rt.tag_id
         WHERE ({condition})
           AND ($1 IS NULL OR EXISTS (SELECT 1 FROM ingredients i WHERE i.recipe_path = r.path AND i.name_key = $1)){variation}
         GROUP BY r.path",
        with = s.with,
        join = s.join,
        condition = s.condition,
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(&ingredient);
    for b in s.binds.iter().chain(&extra) {
        query = query.bind(b);
    }
    let rows = query.fetch_all(pool).await?;
    Ok(rows.iter().map(|r| (r.strings("tags"), r.strings("categories"))).collect())
}

/// `pattern`: a `like_pattern` (not yet lowercased).
pub(super) async fn list_ingredients(pool: &SqlitePool, pattern: Option<String>, limit: i64, offset: i64) -> AppResult<Vec<IngredientInfo>> {
    let no_match = pattern.as_ref().is_some_and(|p| p.len() > MAX_LIKE_PATTERN);
    if no_match {
        return Ok(vec![]);
    }
    let rows = sqlx::query(
        "SELECT min(name) AS name, count(*) AS uses, count(DISTINCT recipe_path) AS recipes FROM ingredients
         WHERE ($1 IS NULL OR name_key LIKE $1 ESCAPE '\\') GROUP BY name_key
         ORDER BY recipes DESC, name_key LIMIT $2 OFFSET $3",
    )
    .bind(pattern.map(|p| p.to_lowercase()))
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(|r| IngredientInfo { name: r.get("name"), uses: r.get("uses"), recipes: r.get("recipes") }).collect())
}

// ----- checks ------------------------------------------------------------------------

/// The `links` column of [`super::checks::duplicate_candidates`].
pub(crate) const DUPLICATE_LINKS: &str = "(SELECT json_group_array(e.value) FROM json_each(r.metadata) e
              WHERE e.type = 'text'
                AND replace(replace(replace(lower(trim(e.key)), ' ', '_'), '-', '_'), '.', '_') IN ('source', 'source_url', 'url')) AS links";

pub(super) async fn label_spellings(pool: &SqlitePool, own_paths: &[&str], own_id: Option<Uuid>, ids: &[i32]) -> AppResult<Vec<super::LabelSpelling>> {
    let ids = Value::Array(ids.iter().map(|&i| Value::from(i)).collect()).to_string();
    let rows = sqlx::query(
        "SELECT t.kind, rt.name AS spelling, count(*) AS n, 0 AS defined
           FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id
          WHERE rt.tag_id IN (SELECT value FROM json_each($3))
            AND rt.recipe_path NOT IN (SELECT value FROM json_each($1))
            AND ($2 IS NULL OR rt.recipe_path NOT IN (SELECT path FROM recipes WHERE id = $2))
          GROUP BY t.kind, rt.name
         UNION ALL
         SELECT t.kind, t.name, 0, 1 FROM tags t
          WHERE t.declared AND t.id IN (SELECT value FROM json_each($3))
            AND (coalesce((SELECT value FROM repo_state WHERE key = 'taxonomy_source'), '') = 'file'
                 OR NOT EXISTS (SELECT 1 FROM recipe_tags rt WHERE rt.tag_id = t.id))",
    )
    .bind(json_list(own_paths))
    .bind(own_id.as_ref().map(id_text))
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(|r| super::LabelSpelling { kind: r.get("kind"), spelling: r.get("spelling"), n: r.get("n"), defined: r.get("defined") }).collect())
}

// ----- session epochs ------------------------------------------------------------------

const RANDOM_EPOCH: &str = "(random() & 9223372036854775807) % 9000000000000000 + 1";

pub(super) async fn epochs_create_global(pool: &SqlitePool, global_key: &str) -> AppResult<()> {
    let sql = format!("INSERT INTO session_epochs (uid, epoch) VALUES ($1, {RANDOM_EPOCH}) ON CONFLICT (uid) DO NOTHING");
    sqlx::query(sqlx::AssertSqlSafe(sql)).bind(global_key).execute(pool).await?;
    Ok(())
}

/// Add one to the epoch of `uid`; a new row starts at 1, or at a random value (`random`).
pub(super) async fn epochs_bump(pool: &SqlitePool, uid: &str, random: bool) -> AppResult<i64> {
    let first = if random { RANDOM_EPOCH } else { "1" };
    let sql = format!(
        "INSERT INTO session_epochs (uid, epoch, updated_at) VALUES ($1, {first}, $2) \
         ON CONFLICT (uid) DO UPDATE SET epoch = session_epochs.epoch + 1, updated_at = excluded.updated_at RETURNING epoch"
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql)).bind(uid).bind(sqlite_now()).fetch_one(pool).await?)
}

// ----- operations cache ------------------------------------------------------------------

pub(super) async fn op_is_recent(pool: &SqlitePool, op_id: &str, days: i32) -> AppResult<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM operations WHERE op_id = $1 AND committed_at > $2)")
        .bind(op_id)
        .bind(days_ago(days))
        .fetch_one(pool)
        .await?)
}

pub(super) async fn op_insert(pool: &SqlitePool, rec: &crate::service::OpRecord) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO operations (op_id, caller, op_type, request_hash, commit_sha, committed_at, path, revision)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (op_id) DO NOTHING",
    )
    .bind(&rec.op_id)
    .bind(&rec.caller)
    .bind(&rec.op_type)
    .bind(&rec.request_hash)
    .bind(&rec.commit)
    .bind(sqlite_ts(rec.committed_at))
    .bind(&rec.path)
    .bind(&rec.revision)
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn op_delete_older_than(pool: &SqlitePool, days: i32) -> AppResult<()> {
    sqlx::query("DELETE FROM operations WHERE committed_at < $1").bind(days_ago(days)).execute(pool).await?;
    Ok(())
}
