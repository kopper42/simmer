//! The copy of a SQLite database made before a migration changes it.
//!
//! When the file has migrations applied and this binary brings newer ones, the whole
//! database is first copied into `backups/` beside the file (for the default database that is
//! `<data directory>/backups/`), as
//! `<file stem>-<UTC time, YYYYMMDDTHHMMSSZ>-schema-<last applied migration>.db`, for example
//! `simmer-20270131T184502Z-schema-2.db`. Going back a version is then: stop the server, put
//! that copy in the place of the database file and start the older release
//! (docs/INSTALL.md, "Going back a version").
//!
//! * The copy is made with `VACUUM INTO`, which reads the database in one read transaction:
//!   it holds everything committed up to that moment, including what is still in the
//!   write-ahead log, and is one complete file without a `-wal` beside it. A plain file copy
//!   of a database in WAL mode can miss the newest transactions or be torn.
//! * No copy is made for a new file, or when there is nothing to migrate.
//! * The newest [`KEEP`] copies of a database are kept; older ones are removed.
//! * If the copy cannot be made, the migration does not run and the error says why.
//!
//! Postgres is not copied by the server: take a dump first (docs/INSTALL.md).

use std::collections::HashSet;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{ConnectOptions, SqlitePool};

use crate::error::{AppError, AppResult};

/// How many copies of one database are kept in `backups/`.
pub const KEEP: usize = 5;

/// Name of the directory, beside the database file, that holds the copies.
pub const DIR_NAME: &str = "backups";

/// The last applied migration, when the file has migrations applied and `known` has at
/// least one that is not. `None`: a new file, or nothing to migrate.
async fn migrating_from(pool: &SqlitePool, known: &HashSet<i64>) -> AppResult<Option<i64>> {
    let has_table: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '_sqlx_migrations')").fetch_one(pool).await?;
    if !has_table {
        return Ok(None);
    }
    let applied: Vec<i64> = sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version").fetch_all(pool).await?;
    let Some(last) = applied.last().copied() else { return Ok(None) };
    let pending = known.iter().any(|v| !applied.contains(v));
    Ok(pending.then_some(last))
}

/// `<stem>-<time>-schema-<version>.db`
fn copy_name(stem: &str, at: DateTime<Utc>, version: i64) -> String {
    format!("{stem}-{}-schema-{version}.db", at.format("%Y%m%dT%H%M%SZ"))
}

/// The time part of a copy of the database `stem` (it sorts as text), or `None` for any
/// other file.
fn copy_time<'a>(stem: &str, file_name: &'a str) -> Option<&'a str> {
    let rest = file_name.strip_prefix(stem)?.strip_prefix('-')?.strip_suffix(".db")?;
    let (time, version) = rest.split_once("-schema-")?;
    let b = time.as_bytes();
    let time_ok = b.len() == 16 && b[8] == b'T' && b[15] == b'Z' && b.iter().enumerate().all(|(i, c)| i == 8 || i == 15 || c.is_ascii_digit());
    (time_ok && !version.is_empty() && version.bytes().all(|c| c.is_ascii_digit())).then_some(time)
}

/// Remove all but the newest [`KEEP`] copies of the database `stem` in `dir`. Other files
/// are never touched. A copy that cannot be removed is logged and left.
fn prune(dir: &Path, stem: &str) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut copies: Vec<(String, PathBuf)> = rd
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            copy_time(stem, &name).map(|t| (format!("{t} {name}"), e.path()))
        })
        .collect();
    copies.sort();
    let extra = copies.len().saturating_sub(KEEP);
    for (_, path) in copies.into_iter().take(extra) {
        match std::fs::remove_file(&path) {
            Ok(()) => tracing::info!(file = %path.display(), "removed an old copy of the database (the newest {KEEP} are kept)"),
            Err(e) => tracing::warn!(file = %path.display(), error = %e, "could not remove an old copy of the database"),
        }
    }
}

/// What the copy at `path` holds: the result of SQLite's own check, and its last applied
/// migration. Opened read-only and immutable, so nothing is written beside it.
async fn inspect(path: &Path) -> Result<(String, Option<i64>), sqlx::Error> {
    let mut conn = SqliteConnectOptions::new().filename(path).read_only(true).immutable(true).connect().await?;
    let check: String = sqlx::query_scalar("PRAGMA quick_check").fetch_one(&mut conn).await?;
    let last: Option<i64> = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations").fetch_one(&mut conn).await?;
    use sqlx::Connection;
    conn.close().await?;
    Ok((check, last))
}

fn failed(dir: &Path, why: impl std::fmt::Display) -> AppError {
    AppError::Internal(format!(
        "the database was not migrated: the copy that is made before a migration could not be written to {}: {why}. \
         Nothing was changed. Make that directory writable and leave room for one more copy of the database, then start again.",
        dir.display()
    ))
}

/// Copy the database of `pool` into `backups/` beside its file when the migrations in
/// `known` are about to change it. Returns the path of the copy, or `None` when none was
/// needed. Must be called outside a transaction, before the migration.
///
/// Two processes that start at once may both make a copy (the same content; with the same
/// second in the name, one file). A process that finds, after copying, that the other has
/// migrated in the meantime throws its copy away: it would not be a copy of the old schema.
pub(super) async fn before_migration(pool: &SqlitePool, known: &HashSet<i64>) -> AppResult<Option<PathBuf>> {
    let Some(from) = migrating_from(pool, known).await? else { return Ok(None) };
    let file = pool.connect_options().get_filename().to_path_buf();
    let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| "database".into());
    let dir = file.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new(".")).join(DIR_NAME);

    // the copies hold everything the database holds (password hashes among it): private
    if !dir.is_dir() {
        std::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| failed(&dir, e))?;
    }
    let name = copy_name(&stem, Utc::now(), from);
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let made = async {
        sqlx::query("VACUUM INTO $1").bind(tmp.to_string_lossy().into_owned()).execute(pool).await.map_err(|e| e.to_string())?;
        let (check, last) = inspect(&tmp).await.map_err(|e| format!("the copy cannot be read back: {e}"))?;
        if check != "ok" {
            return Err(format!("the copy fails SQLite's check: {check}"));
        }
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())?;
        std::fs::File::open(&tmp).and_then(|f| f.sync_all()).map_err(|e| e.to_string())?;
        Ok(last)
    }
    .await;
    let last = match made {
        Ok(last) => last,
        Err(why) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(failed(&dir, why));
        }
    };
    if last != Some(from) {
        // another process migrated between the look and the copy: nothing left to protect
        let _ = std::fs::remove_file(&tmp);
        return Ok(None);
    }
    let path = dir.join(&name);
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(failed(&dir, e));
    }
    tracing::info!(copy = %path.display(), schema = from, "copied the database before migrating it");
    prune(&dir, &stem);
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::super::sqlite;
    use super::*;

    /// The migrations of this binary cut down to the first `n`: an older release.
    fn first(n: usize) -> sqlx::migrate::Migrator {
        let mut m = sqlite::migrator();
        m.migrations = Cow::Owned(m.migrations.iter().take(n).cloned().collect());
        m
    }

    fn url(dir: &Path) -> String {
        format!("sqlite:{}", dir.join("simmer.db").display())
    }

    fn copies(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = match std::fs::read_dir(dir.join(DIR_NAME)) {
            Ok(rd) => rd.filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
            Err(_) => vec![],
        };
        names.sort();
        names
    }

    async fn has_table(pool: &SqlitePool, name: &str) -> bool {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = $1)").bind(name).fetch_one(pool).await.unwrap()
    }

    /// A database as the release with only the first migration left it, holding one row.
    async fn old_database(dir: &Path) -> SqlitePool {
        let pool = sqlite::connect(&url(dir), &Default::default()).await.unwrap();
        sqlite::migrate_with(&pool, &first(1)).await.unwrap();
        let mut conn = pool.acquire().await.unwrap();
        sqlite::set_state(&mut conn, "kept", "before the migration").await.unwrap();
        pool
    }

    #[test]
    fn names() {
        let at = DateTime::parse_from_rfc3339("2027-01-31T18:45:02Z").unwrap().with_timezone(&Utc);
        let name = copy_name("simmer", at, 2);
        assert_eq!(name, "simmer-20270131T184502Z-schema-2.db");
        assert_eq!(copy_time("simmer", &name), Some("20270131T184502Z"));
        for other in ["simmer.db", "simmer-20270131T184502Z-schema-2.db.tmp", "other-20270131T184502Z-schema-2.db", "simmer-2027-schema-2.db", "simmer-20270131T184502Z-schema-.db", "simmer-notes.db"] {
            assert_eq!(copy_time("simmer", other), None, "{other}");
        }
    }

    #[tokio::test]
    async fn a_new_file_and_an_up_to_date_one_are_not_copied() {
        let dir = tempfile::tempdir().unwrap();
        let pool = sqlite::connect(&url(dir.path()), &Default::default()).await.unwrap();
        sqlite::migrate(&pool).await.unwrap();
        assert!(!dir.path().join(DIR_NAME).exists(), "a new file: nothing to copy");
        // the next start of the same release: nothing to migrate
        pool.close().await;
        let pool = sqlite::connect(&url(dir.path()), &Default::default()).await.unwrap();
        sqlite::migrate(&pool).await.unwrap();
        sqlite::migrate(&pool).await.unwrap();
        assert!(!dir.path().join(DIR_NAME).exists(), "nothing to migrate: nothing to copy");
    }

    #[tokio::test]
    async fn a_migration_is_preceded_by_a_complete_copy_of_the_old_database() {
        let dir = tempfile::tempdir().unwrap();
        let pool = old_database(dir.path()).await;
        assert!(copies(dir.path()).is_empty());
        // the row above is still in the write-ahead log: a plain copy of simmer.db would miss it
        assert!(std::fs::metadata(dir.path().join("simmer.db-wal")).unwrap().len() > 0);

        sqlite::migrate(&pool).await.unwrap();
        assert!(has_table(&pool, "user_state_accounts").await, "migrated");

        let names = copies(dir.path());
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(names[0].starts_with("simmer-") && names[0].ends_with("-schema-1.db"), "{names:?}");
        assert!(copy_time("simmer", &names[0]).is_some());
        let path = dir.path().join(DIR_NAME).join(&names[0]);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(dir.path().join(DIR_NAME)).unwrap().permissions().mode() & 0o777, 0o700);

        // The copy is the database of the older release: put in the place of the file (as
        // the docs describe going back), the older release opens it and finds its data.
        let back = tempfile::tempdir().unwrap();
        std::fs::copy(&path, back.path().join("simmer.db")).unwrap();
        let old = sqlite::connect(&url(back.path()), &Default::default()).await.unwrap();
        sqlite::migrate_with(&old, &first(1)).await.unwrap();
        assert_eq!(sqlx::query_scalar::<_, String>("PRAGMA integrity_check").fetch_one(&old).await.unwrap(), "ok");
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT max(version) FROM _sqlx_migrations").fetch_one(&old).await.unwrap(), 1);
        assert_eq!(sqlx::query_scalar::<_, String>("SELECT value FROM repo_state WHERE key = 'kept'").fetch_one(&old).await.unwrap(), "before the migration");
        assert!(!has_table(&old, "user_state_accounts").await);
        assert!(copies(back.path()).is_empty(), "the older release has nothing to migrate");

        // a second start of the new release copies nothing more
        sqlite::migrate(&pool).await.unwrap();
        assert_eq!(copies(dir.path()), names);
    }

    #[tokio::test]
    async fn only_the_newest_copies_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let pool = old_database(dir.path()).await;
        let backups = dir.path().join(DIR_NAME);
        std::fs::create_dir(&backups).unwrap();
        // seven earlier copies, and files that are not copies of this database
        let earlier: Vec<String> = (1..=7).map(|day| format!("simmer-202001{day:02}T000000Z-schema-1.db")).collect();
        let others = ["notes.txt", "other-20200101T000000Z-schema-1.db", "simmer-20200101T000000Z-schema-1.db.part"];
        for name in earlier.iter().map(String::as_str).chain(others) {
            std::fs::write(backups.join(name), b"x").unwrap();
        }

        sqlite::migrate(&pool).await.unwrap();

        let names = copies(dir.path());
        let mine: Vec<&String> = names.iter().filter(|n| copy_time("simmer", n).is_some()).collect();
        assert_eq!(mine.len(), KEEP, "{names:?}");
        // the new copy and the four newest of the earlier ones
        assert!(mine.iter().any(|n| !earlier.contains(n)), "{names:?}");
        for kept in &earlier[3..] {
            assert!(names.contains(kept), "{kept} is kept: {names:?}");
        }
        for gone in &earlier[..3] {
            assert!(!names.contains(gone), "{gone} is removed: {names:?}");
        }
        for other in others {
            assert!(names.iter().any(|n| n == other), "{other} is not ours to remove: {names:?}");
        }
    }

    #[tokio::test]
    async fn a_copy_that_cannot_be_made_stops_the_migration() {
        let dir = tempfile::tempdir().unwrap();
        let pool = old_database(dir.path()).await;
        // something else is where the directory should be (works as root too, unlike a mode)
        std::fs::write(dir.path().join(DIR_NAME), b"not a directory").unwrap();

        let e = sqlite::migrate(&pool).await.unwrap_err().to_string();
        assert!(e.contains("the database was not migrated") && e.contains("backups") && e.contains("Nothing was changed"), "{e}");
        assert!(!has_table(&pool, "user_state_accounts").await, "the migration did not run");
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT max(version) FROM _sqlx_migrations").fetch_one(&pool).await.unwrap(), 1);

        // a directory that exists but cannot take the copy: the reason comes from SQLite
        // (root writes into a read-only directory, so this part needs an ordinary user)
        std::fs::remove_file(dir.path().join(DIR_NAME)).unwrap();
        let backups = dir.path().join(DIR_NAME);
        std::fs::create_dir(&backups).unwrap();
        let root = std::fs::metadata("/proc/self").map(|m| std::os::unix::fs::MetadataExt::uid(&m)).ok() == Some(0);
        if !root {
            std::fs::set_permissions(&backups, std::fs::Permissions::from_mode(0o500)).unwrap();
            let r = sqlite::migrate(&pool).await;
            std::fs::set_permissions(&backups, std::fs::Permissions::from_mode(0o700)).unwrap();
            let e = r.unwrap_err().to_string();
            assert!(e.contains("the database was not migrated"), "{e}");
            assert!(!has_table(&pool, "user_state_accounts").await, "the migration did not run");
            assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 0, "no temporary file is left");
        }

        // once the directory can be written, the next start copies and migrates
        sqlite::migrate(&pool).await.unwrap();
        assert!(has_table(&pool, "user_state_accounts").await);
        assert_eq!(copies(dir.path()).len(), 1);
    }

    /// Migration 13 makes the plan's table again (SQLite cannot drop NOT NULL): every row comes
    /// across with its leftovers link, and the new states are checked by the table.
    #[tokio::test]
    async fn the_meal_plan_table_is_made_again_with_every_leftovers_link() {
        let dir = tempfile::tempdir().unwrap();
        let pool = sqlite::connect(&url(dir.path()), &Default::default()).await.unwrap();
        sqlite::migrate_with(&pool, &first(12)).await.unwrap();
        let ins = "INSERT INTO user_state_meal_plan_entry (id, day, position, kind, recipe_id, recipe_title, leftover_of, added_by, removed_at) VALUES ($1, $2, $3, $4, 'r', 'Soup', $5, 'a', $6)";
        for (id, day, pos, kind, of, removed) in [
            ("m1", "2026-12-21", 1.0, "recipe", None, None),
            ("l1", "2026-12-22", 2.5, "leftover", Some("m1"), None),
            ("l2", "2026-12-23", 1.0, "leftover", Some("m1"), Some("2026-12-20T00:00:00Z")),
            ("m2", "2026-12-24", 1.0, "recipe", None, None),
            ("l3", "2026-12-24", 2.0, "leftover", Some("m2"), None),
        ] {
            sqlx::query(ins).bind(id).bind(day).bind(pos).bind(kind).bind(of).bind(removed).execute(&pool).await.unwrap();
        }
        let links = "SELECT id || ':' || coalesce(leftover_of, '-') || ':' || day || ':' || position || ':' || coalesce(removed_at, '-') FROM user_state_meal_plan_entry ORDER BY id";
        let before: Vec<String> = sqlx::query_scalar(links).fetch_all(&pool).await.unwrap();
        sqlite::migrate(&pool).await.unwrap();
        let after: Vec<String> = sqlx::query_scalar(links).fetch_all(&pool).await.unwrap();
        assert_eq!(after, before);
        // the reference names the table under its own name, so deleting a meal still empties the link
        sqlx::query("DELETE FROM user_state_meal_plan_entry WHERE id = 'm2'").execute(&pool).await.unwrap();
        let of: Option<String> = sqlx::query_scalar("SELECT leftover_of FROM user_state_meal_plan_entry WHERE id = 'l3'").fetch_one(&pool).await.unwrap();
        assert_eq!(of, None);
        let fk: Vec<String> = sqlx::query_scalar("SELECT \"table\" FROM pragma_foreign_key_list('user_state_meal_plan_entry')").fetch_all(&pool).await.unwrap();
        assert_eq!(fk, ["user_state_meal_plan_entry"]);
        // the states: no day only for a recipe without a tick, a tick only with a day
        let bad = [
            "INSERT INTO user_state_meal_plan_entry (id, day, kind, added_by) VALUES ('n', NULL, 'note', 'a')",
            "INSERT INTO user_state_meal_plan_entry (id, day, kind, recipe_id, added_by, done_at) VALUES ('s', NULL, 'recipe', 'r', 'a', 'x')",
            "INSERT INTO user_state_meal_plan_entry (id, day, kind, added_by, done_at) VALUES ('t', '2026-12-21', 'note', 'a', 'x')",
        ];
        for b in bad {
            assert!(sqlx::query(b).execute(&pool).await.is_err(), "{b}");
        }
        sqlx::query("INSERT INTO user_state_meal_plan_entry (id, day, kind, recipe_id, added_by) VALUES ('shelf', NULL, 'recipe', 'r', 'a')").execute(&pool).await.unwrap();
        for index in ["meal_plan_entry_day_idx", "meal_plan_entry_leftover_idx", "meal_plan_entry_shelf_idx"] {
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = $1").bind(index).fetch_one(&pool).await.unwrap();
            assert_eq!(n, 1, "{index}");
        }
    }
}
