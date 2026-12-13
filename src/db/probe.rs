//! A look at a database before the server uses it: can it be reached, what is it, and does
//! it already hold a Simmer index. Used by the "Test" call of the setup screen and of the
//! settings page (docs/SETUP_API.md). Nothing is created, migrated or written, and a SQLite
//! file that does not exist is not created.

use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use sqlx::sqlite::SqliteConnectOptions;

use super::Backend;

/// What [`probe`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// `postgres` or `sqlite`.
    pub backend: &'static str,
    /// The version the database reports (`None` for a SQLite file that does not exist yet).
    pub version: Option<String>,
    /// SQLite: the file. Postgres: `None`.
    pub file: Option<PathBuf>,
    /// The database exists (always true for a Postgres server that answered).
    pub exists: bool,
    /// It has Simmer's tables.
    pub simmer_index: bool,
    /// Recipes in that index.
    pub recipes: Option<i64>,
}

/// How long a connection attempt may take.
const TIMEOUT: Duration = Duration::from_secs(8);

/// Look at the database `url` names. `Err` is a message for the person at the screen; it
/// never contains the address or its password.
pub async fn probe(url: &str) -> Result<Probe, String> {
    let url = url.trim();
    match tokio::time::timeout(TIMEOUT + Duration::from_secs(2), probe_inner(url)).await {
        Ok(r) => r,
        Err(_) => Err("the database did not answer in time".to_string()),
    }
}

async fn probe_inner(url: &str) -> Result<Probe, String> {
    if Backend::of_url(url) == Backend::Sqlite {
        return probe_sqlite(url).await;
    }
    if !(url.starts_with("postgres://") || url.starts_with("postgresql://")) {
        return Err("the address must start with postgres:// (a PostgreSQL server) or sqlite: (a local file)".to_string());
    }
    let pool = sqlx::postgres::PgPoolOptions::new().max_connections(1).acquire_timeout(TIMEOUT).connect(url).await.map_err(|e| public_error(&e))?;
    let found = async {
        let version: String = sqlx::query_scalar("SELECT current_setting('server_version')").fetch_one(&pool).await?;
        let simmer_index: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_schema = current_schema() AND table_name = 'recipes')").fetch_one(&pool).await?;
        let recipes: Option<i64> = if simmer_index { Some(sqlx::query_scalar("SELECT count(*) FROM recipes").fetch_one(&pool).await?) } else { None };
        Ok::<_, sqlx::Error>(Probe { backend: "postgres", version: Some(format!("PostgreSQL {version}")), file: None, exists: true, simmer_index, recipes })
    }
    .await;
    pool.close().await;
    found.map_err(|e| public_error(&e))
}

async fn probe_sqlite(url: &str) -> Result<Probe, String> {
    if url.contains(":memory:") || url.contains("mode=memory") {
        return Err("an in-memory SQLite database is not supported; name a file (sqlite:/path/to/simmer.db)".to_string());
    }
    let opts = SqliteConnectOptions::from_str(url).map_err(|_| "the address is not a SQLite address (sqlite:/path/to/simmer.db)".to_string())?;
    let file = opts.get_filename().to_path_buf();
    if !file.exists() {
        let dir = file.parent().filter(|d| !d.as_os_str().is_empty()).map(|d| d.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        // the nearest directory that exists must be one this process can write to
        let mut at = dir.clone();
        while !at.exists() {
            match at.parent() {
                Some(p) if !p.as_os_str().is_empty() => at = p.to_path_buf(),
                _ => break,
            }
        }
        if !at.is_dir() || !writable(&at) {
            return Err(format!("the SQLite file {} does not exist and the server cannot write to {}", file.display(), at.display()));
        }
        return Ok(Probe { backend: "sqlite", version: None, file: Some(file), exists: false, simmer_index: false, recipes: None });
    }
    let opts = opts.read_only(true).create_if_missing(false).busy_timeout(Duration::from_secs(3));
    let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).acquire_timeout(TIMEOUT).connect_with(opts).await.map_err(|e| public_error(&e))?;
    let found = async {
        let version: String = sqlx::query_scalar("SELECT sqlite_version()").fetch_one(&pool).await?;
        let tables: i64 = sqlx::query_scalar("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'recipes'").fetch_one(&pool).await?;
        let recipes: Option<i64> = if tables > 0 { Some(sqlx::query_scalar("SELECT count(*) FROM recipes").fetch_one(&pool).await?) } else { None };
        Ok::<_, sqlx::Error>(Probe { backend: "sqlite", version: Some(format!("SQLite {version}")), file: Some(file.clone()), exists: true, simmer_index: tables > 0, recipes })
    }
    .await;
    pool.close().await;
    found.map_err(|e| public_error(&e))
}

/// Can this process create a file in `dir`? Asked by creating and removing one.
fn writable(dir: &std::path::Path) -> bool {
    let probe = dir.join(format!(".simmer-write-check.{}", std::process::id()));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// What a person may be told about a failed attempt: the kind of failure and the database's
/// own message, never the address (it can hold a password).
fn public_error(e: &sqlx::Error) -> String {
    match e {
        sqlx::Error::Database(d) => format!("the database refused: {}", d.message()),
        sqlx::Error::Io(io) => format!("cannot connect to the database: {}", io.kind()),
        sqlx::Error::Tls(_) => "cannot connect to the database: the encrypted connection failed".to_string(),
        sqlx::Error::PoolTimedOut => "the database did not answer in time".to_string(),
        sqlx::Error::Configuration(_) => "the database address is not valid".to_string(),
        _ => "cannot use the database (the details are in the server log)".to_string(),
    }
}
