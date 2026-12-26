use clap::{Parser, Subcommand};
use simmer::config::Config;
use simmer::service::AppService;
use simmer::{mcp, routes};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(name = "simmer", version = env!("SIMMER_LONG_VERSION"), about = "Simmer: Cooklang recipe server (Axum + SQLx/Postgres + git)")]
struct Cli {
    /// The data directory: where the server keeps what it writes (the config file, the local
    /// recipe repository, the clone, pending pictures). Also SIMMER_DATA_DIR.
    /// Default: $XDG_DATA_HOME/simmer, else $HOME/.local/share/simmer.
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<std::path::PathBuf>,
    /// The config file. Also SIMMER_CONFIG. Default: <data directory>/config.toml, which is optional.
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<std::path::PathBuf>,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the HTTP server (default): REST API, web UI, /mcp, webhook and the sync poller.
    Serve,
    /// Run the MCP server over stdin/stdout.
    McpStdio,
    /// Print every setting with its value and where it came from (default, config file,
    /// variable, old variable name), with secrets hidden, and exit with status 1 when the
    /// settings are not valid. Loads the settings exactly as `serve` does and contacts nothing:
    /// not the database, the repository, LDAP or the AI endpoint.
    CheckConfig,
    /// Print the settings reference (docs/SETTINGS.md) generated from the settings table, or
    /// with --example the example config file (deploy/config.example.toml).
    SettingsDoc {
        #[arg(long)]
        example: bool,
    },
    /// Import every .cook file below DIR (one commit, per-file report).
    ImportDir { dir: String },
    /// Write every recipe's .cook file into DIR.
    ExportDir { dir: String },
    /// Fetch the repo and re-index (add --full to re-parse every file).
    Sync {
        #[arg(long)]
        full: bool,
    },
    /// Give every recipe without a persistent id its current path-derived id, in one commit
    /// (the one-time migration to stable ids; see docs/OPERATIONS.md). Prints a JSON report.
    AssignIds {
        /// List every path, its current id, the id that would be written and every file that
        /// would be skipped and why, without writing anything.
        #[arg(long)]
        dry_run: bool,
        /// Also convert files that keep their metadata only in `>>` lines (skipped otherwise).
        #[arg(long)]
        convert_meta_lines: bool,
        /// Idempotency key: rerunning with the same key after a lost response returns the
        /// original result instead of committing again.
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Remove picture files no recipe references (by hash, at the remote head) in one commit;
    /// the clean-up after bulk operations, imports and edits made in Forgejo (docs/IMAGES.md).
    /// Prints a JSON report.
    GcImages {
        /// List the unreferenced picture files without changing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Give every picture file without a thumbnail one, made from it, in one commit; the
    /// one-time pass for pictures stored before the server made thumbnails itself, or pushed
    /// to the git server by hand (docs/IMAGES.md). Prints a JSON report; pictures passed over
    /// are listed with a reason: small (its own thumbnail), too_large (over the decode limit
    /// of 40 megapixels; the picture stays), unreadable or changed.
    MakeThumbnails {
        /// List the pictures that would get a thumbnail, and those passed over and why,
        /// without changing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove hidden data (EXIF beyond the orientation, with the place a photo was taken; XMP,
    /// IPTC, comments, text chunks) from every picture file, without re-encoding, in one
    /// commit; cleaned pictures get new names and the recipes that use them are changed with
    /// them. The one-time pass for pictures stored before uploads were cleaned (docs/IMAGES.md).
    /// The old files stay in the repository's history. Prints a JSON report: how many pictures
    /// there are, how many carry hidden data and how many a location; pictures left as they
    /// are come with a reason.
    StripPictureMetadata {
        /// Count and list what would be removed without changing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Write a backup archive (docs/BACKUP.md) to FILE: every recipe file, the pictures they
    /// use and the tag and category definitions, from the indexed state. Not in it: settings,
    /// tokens, keys and the change history.
    ExportBackup {
        file: std::path::PathBuf,
        /// Also write the accounts (what export-user-state prints: password hashes, never
        /// passwords). Keep such a file private.
        #[arg(long)]
        with_accounts: bool,
    },
    /// Merge FILE into the collection in one commit: a backup archive, a zip of .cook files,
    /// one .cook file, or the export of another recipe app (Paprika .paprikarecipes, a Mealie,
    /// Tandoor or Nextcloud Cookbook export zip, schema.org Recipe JSON), converted to Cooklang
    /// without AI; or, with --git, a git repository; or, with --urls, a list of recipe pages.
    /// Prints a JSON report (added, replaced, kept, skipped, failed).
    Import {
        #[arg(required_unless_present_any = ["git", "urls"], conflicts_with_all = ["git", "urls"])]
        file: Option<std::path::PathBuf>,
        /// Import the recipe pages whose addresses are in this file, one per line (empty
        /// lines and lines starting with # are passed over). Each page is read like a web
        /// address on the Add page: its schema.org recipe data without AI, else the AI model.
        #[arg(long, value_name = "FILE", conflicts_with = "git")]
        urls: Option<std::path::PathBuf>,
        /// Import from this git repository instead of a file: https://, http://, ssh://,
        /// user@host:path, file:// or a path. A user name and password or token are read from
        /// SIMMER_IMPORT_GIT_USERNAME and SIMMER_IMPORT_GIT_PASSWORD.
        #[arg(long, value_name = "URL")]
        git: Option<String>,
        /// With --git: the branch or tag (default: the repository's default branch).
        #[arg(long = "ref", value_name = "REF", requires = "git")]
        git_ref: Option<String>,
        /// With --git: read only this folder of the repository.
        #[arg(long, value_name = "DIR", requires = "git")]
        subdir: Option<String>,
        /// A recipe with the same id and a different text: keep-mine (default), use-imported or keep-both.
        #[arg(long, value_name = "CHOICE", value_parser = parse_choice)]
        on_certain: Option<simmer::backup::Choice>,
        /// A recipe with the same title or source link: keep-both (default), keep-mine or use-imported.
        #[arg(long, value_name = "CHOICE", value_parser = parse_choice)]
        on_probable: Option<simmer::backup::Choice>,
        /// Also take in the accounts of a backup archive (the import-user-state rules).
        #[arg(long)]
        with_accounts: bool,
        /// Print what would happen and change nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Print the local accounts (schema user_state; password hashes, never passwords) as JSON
    /// on stdout. They are not in the recipes repository, so back this up (docs/OPERATIONS.md).
    ExportUserState,
    /// Restore the accounts from a file written by export-user-state ("-" reads stdin): every
    /// account in the file replaces the stored one of the same name; others are kept. All or nothing.
    ImportUserState { file: String },
    /// Create the local administrator account (named admin) or give it a new password, and
    /// end its sessions. On a terminal it asks for the password twice without showing it;
    /// otherwise it reads one line from standard input. At least 8 characters. It needs only
    /// the database, so it works while the server runs and when nobody can log in.
    SetAdminPassword,
    /// Print the UI -> API -> MCP parity table (markdown).
    ParityTable,
    /// Move database-only tag/category definitions into recipe-taxonomy.json (dry run unless --apply).
    ExportTaxonomy {
        #[arg(long)]
        apply: bool,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // `simmer healthcheck`: the container image's HEALTHCHECK (src/healthcheck.rs). Asks the
    // server on this machine for /ready; exit status 0 when it answers 200.
    if std::env::args().nth(1).as_deref() == Some("healthcheck") {
        std::process::exit(simmer::healthcheck::run(&simmer::config::load::Options { data_dir: None, config: None }));
    }
    let cli = Cli::parse();
    let opts = simmer::config::load::Options { data_dir: cli.data_dir.clone(), config: cli.config.clone() };
    match &cli.command {
        Some(Cmd::CheckConfig) => {
            let (text, ok) = simmer::config::doc::check(&opts, &simmer::config::load::process_env());
            print!("{text}");
            std::process::exit(if ok { 0 } else { 1 });
        }
        Some(Cmd::SettingsDoc { example }) => {
            print!("{}", if *example { simmer::config::doc::example_toml() } else { simmer::config::doc::settings_markdown() });
            return Ok(());
        }
        _ => {}
    }
    let serving = matches!(cli.command, None | Some(Cmd::Serve));
    // logs always go to stderr so stdio MCP keeps stdout clean
    let mut filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,tower_http=info,sqlx=warn"));
    if !serving {
        // The configuration warnings (logged below with the target simmer::config) concern the
        // HTTP server (login over plain HTTP, cookies, origin checks) and old variable names;
        // print them for `serve` only, not for every CLI command or the stdio server.
        // `simmer check-config` shows them at any time.
        if let Ok(d) = "simmer::config=error".parse() {
            filter = filter.add_directive(d);
        }
    }
    // The server also keeps its last lines in memory for Settings, Logs (src/logbuf.rs), under
    // the same filter, so RUST_LOG decides what both see. Not for CLI commands or the stdio
    // MCP server: nobody could read them there.
    let capture = serving.then(|| simmer::logbuf::CaptureLayer::new(simmer::logbuf::install()));
    tracing_subscriber::registry().with(filter).with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr)).with(capture).init();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), commit = env!("SIMMER_GIT_SHA"), dirty = env!("SIMMER_GIT_DIRTY"), built = env!("SIMMER_BUILD_TIME"), "Simmer starting");

    let command = cli.command.unwrap_or(Cmd::Serve);
    if let Cmd::ParityTable = command {
        print!("{}", routes::parity_markdown());
        return Ok(());
    }

    let env = simmer::config::load::process_env();
    let loaded = simmer::config::load_from(&opts, &env).map_err(|e| anyhow::anyhow!("{e} (`simmer check-config` shows every setting and where it comes from)"))?;
    for w in &loaded.warnings {
        tracing::warn!(target: "simmer::config", "{w}");
    }
    if matches!(command, Cmd::Serve) {
        // a new installation starts in setup mode, anything else opens the database and the
        // repository and serves (src/server.rs)
        return simmer::server::run(opts, env, loaded).await;
    }
    let cfg = loaded.config;
    if !matches!(command, Cmd::McpStdio) {
        // A one-off command creates nothing; say so before anything is asked or opened.
        no_installation_here(&cfg)?;
    }
    if matches!(command, Cmd::SetAdminPassword) {
        // only the database is opened: not the repository, the clone or anything else
        return set_admin_password(&cfg).await;
    }
    if matches!(command, Cmd::McpStdio) {
        // [mcp] mode = "off": refuse before the database or the repository is touched
        mcp::stdio_allowed(&cfg)?;
    }
    if matches!(command, Cmd::McpStdio) {
        // The data directory of a first start does not exist yet. Created only by the
        // long-running commands, so a one-off command run as the wrong user leaves nothing behind.
        std::fs::create_dir_all(&cfg.data_dir).map_err(|e| anyhow::anyhow!("cannot create the data directory {}: {e}", cfg.data_dir.display()))?;
    }
    // the user-state commands read and write the database only, never the clone
    if !matches!(command, Cmd::ExportDir { .. } | Cmd::ExportUserState | Cmd::ImportUserState { .. }) {
        simmer::server::check_clone_owner(&cfg.repo_dir)?;
    }
    // Migrations take a Postgres advisory lock (safe with a concurrently starting service) and
    // refuse to run against a schema newer than this binary.
    let svc = AppService::connect(cfg.clone()).await?;
    if !matches!(command, Cmd::ExportDir { .. } | Cmd::ExportBackup { .. } | Cmd::ExportUserState | Cmd::ImportUserState { .. }) {
        // REPO_URL=file://...: the local repository is created on the first start. Something
        // else at that path is a configuration error that no retry fixes, so stop here.
        svc.prepare_local_repo().await.map_err(|e| anyhow::anyhow!("cannot start: {e}"))?;
    }
    // What each command does to the shared clone. Every step that touches it takes the
    // cross-process repository lock, so a command started while the service is mid-write
    // waits for that write to finish instead of resetting the clone under it.
    match &command {
        Cmd::Serve => unreachable!("serve is run by simmer::server::run"),
        Cmd::McpStdio => {
            // clone if needed, fetch, reset to the remote (preserving unpushed commits under
            // refs/simmer/orphaned/) and index
            // If the remote is unreachable but a clone exists, init_repo indexes the clone's last
            // fetched state, so the instance is ready (degraded) instead of empty.
            match svc.init_repo().await {
                Ok(r) if svc.remote_unreachable() => {
                    tracing::warn!(head = %r.new_head, "repo ready from the local clone; the remote is unreachable, writes fail until it is back")
                }
                Ok(r) => tracing::info!(head = %r.new_head, added = r.added, updated = r.updated, deleted = r.deleted, "repo ready"),
                Err(e) => anyhow::bail!("repo not ready: {e}"),
            }
        }
        // import: the import itself syncs and indexes under the lock, then commits
        // sync: the sync below is the only reset
        Cmd::ImportDir { .. } | Cmd::Import { .. } | Cmd::Sync { .. } | Cmd::ExportTaxonomy { .. } | Cmd::AssignIds { .. } | Cmd::GcImages { .. } | Cmd::MakeThumbnails { .. } | Cmd::StripPictureMetadata { .. } => {
            svc.ensure_clone().await?
        }
        // export: reads the index only; the clone is not touched
        // export-backup: reads the indexed commit's files from the clone's objects, nothing else
        Cmd::ExportDir { .. }
        | Cmd::ExportBackup { .. }
        | Cmd::ParityTable
        | Cmd::ExportUserState
        | Cmd::ImportUserState { .. }
        | Cmd::CheckConfig
        | Cmd::SettingsDoc { .. }
        | Cmd::SetAdminPassword => {}
    }

    match command {
        Cmd::Serve => unreachable!("serve is run by simmer::server::run"),
        Cmd::McpStdio => mcp::serve_stdio(svc).await?,
        Cmd::ImportDir { dir } => {
            // the CLI is run by an operator, so it may read any directory
            let mut c = cfg.clone();
            c.import_roots = vec![std::path::PathBuf::from("/")];
            let svc = AppService::from_parts(svc.pool.clone(), c).as_caller(simmer::models::Caller::cli());
            let r = svc.import_dir(&dir).await?;
            println!("{}", serde_json::to_string_pretty(&r)?);
            if r.errors > 0 {
                std::process::exit(2);
            }
        }
        Cmd::ExportDir { dir } => {
            let n = svc.export_to_dir(std::path::Path::new(&dir)).await?;
            println!("exported {n} recipes to {dir} (from the index)");
        }
        Cmd::Sync { full } => {
            let r = svc.sync_inner(full, "cli").await?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::ExportTaxonomy { apply } => {
            let svc = svc.as_caller(simmer::models::Caller::cli());
            let opts = simmer::models::BulkOptions { preview: !apply, ..simmer::models::BulkOptions::latest() };
            println!("{}", serde_json::to_string_pretty(&svc.export_taxonomy_opts(opts).await?)?);
        }
        Cmd::AssignIds { dry_run, convert_meta_lines, idempotency_key } => {
            let svc = svc.as_caller(simmer::models::Caller::cli());
            let req = simmer::models::AssignIdsRequest { dry_run, convert_meta_lines };
            let r = svc.assign_ids(req, idempotency_key).await?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::GcImages { dry_run } => {
            let svc = svc.as_caller(simmer::models::Caller::cli());
            let r = svc.gc_images(dry_run).await?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::MakeThumbnails { dry_run } => {
            let svc = svc.as_caller(simmer::models::Caller::cli());
            let r = svc.make_thumbnails(dry_run).await?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::StripPictureMetadata { dry_run } => {
            let svc = svc.as_caller(simmer::models::Caller::cli());
            let r = svc.strip_picture_metadata(dry_run).await?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::ExportBackup { file, with_accounts } => {
            let m = svc.export_backup_to_file(&file, with_accounts).await?;
            eprintln!(
                "wrote {}: {} recipe files, {} picture files{}{}",
                file.display(),
                m.counts.recipes,
                m.counts.pictures,
                if m.counts.definitions > 0 { ", tag and category definitions" } else { "" },
                if m.accounts { ", accounts" } else { "" }
            );
            println!("{}", serde_json::to_string_pretty(&m)?);
        }
        Cmd::Import { file, urls, git, git_ref, subdir, on_certain, on_probable, with_accounts, dry_run } => {
            let svc = svc.as_caller(simmer::models::Caller::cli());
            let choices = simmer::backup::Choices { on_certain, on_probable, ..Default::default() };
            let req = simmer::service::BackupImportRequest { choices, accounts: with_accounts };
            let r = match (git, file) {
                _ if urls.is_some() => {
                    let path = urls.unwrap_or_default();
                    let text = std::fs::read_to_string(&path).map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
                    svc.import_urls(&text, req, dry_run).await?
                }
                (Some(url), _) => {
                    let env = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
                    let source = simmer::service::GitSource {
                        url,
                        git_ref,
                        subdir,
                        username: env("SIMMER_IMPORT_GIT_USERNAME"),
                        password: env("SIMMER_IMPORT_GIT_PASSWORD"),
                    };
                    svc.import_source(simmer::service::ImportSource::Git(source), req, dry_run).await?
                }
                (None, Some(file)) => svc.import_file(&file, req, dry_run).await?,
                (None, None) => unreachable!("clap requires FILE, --git or --urls"),
            };
            println!("{}", serde_json::to_string_pretty(&r)?);
            if r.summary.failed > 0 || r.accounts.status == "failed" || r.shopping.status == "failed" || r.meal_plan.status == "failed" {
                std::process::exit(2);
            }
        }
        Cmd::ExportUserState => {
            let doc = simmer::user_state::export(&svc.pool).await?;
            println!("{}", serde_json::to_string_pretty(&doc)?);
        }
        Cmd::ImportUserState { file } => {
            let text = if file == "-" {
                std::io::read_to_string(std::io::stdin())?
            } else {
                std::fs::read_to_string(&file).map_err(|e| anyhow::anyhow!("cannot read {file}: {e}"))?
            };
            let doc: serde_json::Value = serde_json::from_str(&text)
                .map_err(|e| anyhow::anyhow!("{file} is not JSON (line {}, column {})", e.line(), e.column()))?;
            let r = simmer::user_state::import(&svc.pool, &doc).await?;
            println!("{}", serde_json::to_string_pretty(&r)?);
        }
        Cmd::ParityTable | Cmd::CheckConfig | Cmd::SettingsDoc { .. } | Cmd::SetAdminPassword => unreachable!(),
    }
    Ok(())
}

/// A one-off command (`set-admin-password`, `export-backup`, ...) works on an existing
/// installation. Started without the server's settings it looks in the default data
/// directory; when there is nothing there, the server it was meant for almost always keeps
/// its settings somewhere this process did not get them from (a systemd unit and its env
/// file, a container). Say how to reach that server instead of failing on a missing file.
fn no_installation_here(cfg: &Config) -> anyhow::Result<()> {
    let Some(rest) = cfg.database_url.trim().strip_prefix("sqlite:") else { return Ok(()) };
    let file = std::path::PathBuf::from(rest.trim_start_matches("//").split('?').next().unwrap_or_default());
    let dir = file.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    if dir.as_os_str().is_empty() || dir.exists() {
        return Ok(());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = args.join(" ");
    anyhow::bail!(
        "there is no Simmer data in {dir}: this command was started without a server's settings, so it looked in the default place. Nothing was changed.\n\
         To reach the server you mean:\n\
         \x20 installed as a service (systemd):  sudo simmer-admin {args}\n\
         \x20 in a container:                    docker exec -it <container> simmer {args}\n\
         \x20 data in another directory:         simmer --data-dir <directory> {args}\n\
         `simmer check-config` shows every setting and where it comes from.",
        dir = dir.display()
    );
}

/// `simmer set-admin-password`: create the account named `admin` or reset its password.
/// The password is never echoed, logged or printed.
async fn set_admin_password(cfg: &Config) -> anyhow::Result<()> {
    check_database_owner(&cfg.database_url)?;
    let password = read_new_password()?;
    simmer::accounts::check_password(&password).map_err(|e| anyhow::anyhow!("{e}"))?;
    let pool = simmer::db::connect_and_migrate_with(&cfg.database_url, &cfg.sqlite).await?;
    let created = simmer::accounts::set_admin_password(&pool, &password).await?;
    pool.close().await;
    if created {
        println!("The administrator account \"{}\" was created.", simmer::accounts::ADMIN);
    } else {
        println!("The password of \"{}\" was changed; its open sessions are ended.", simmer::accounts::ADMIN);
    }
    if !cfg.auth_local_enabled {
        eprintln!("Note: local accounts are switched off (auth.local.enabled = false), so this account cannot log in until they are switched on.");
    }
    Ok(())
}

/// For a SQLite database: refuse to run as a user other than the owner of the file (or of
/// the directory it would be created in). Opening it as, say, root would leave files beside
/// it that the service's user cannot write, and the service would stop working.
fn check_database_owner(url: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let Some(rest) = url.trim().strip_prefix("sqlite:") else { return Ok(()) };
    let file = std::path::PathBuf::from(rest.trim_start_matches("//").split('?').next().unwrap_or_default());
    let probe = if file.exists() { file.clone() } else { file.parent().map(|p| p.to_path_buf()).unwrap_or_default() };
    let me = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
    let owner = std::fs::metadata(&probe).map(|m| m.uid()).ok();
    if let (Some(me), Some(owner)) = (me, owner)
        && me != owner
    {
        anyhow::bail!(
            "{} is owned by uid {owner}, but this process runs as uid {me}; run simmer as the owner of the database \
             (e.g. `runuser -u simmer -- simmer set-admin-password`) so the database stays usable by the service",
            probe.display()
        );
    }
    Ok(())
}

/// The new password: asked for twice without echo when standard input is a terminal, else
/// the first line of standard input (without its line end).
fn read_new_password() -> anyhow::Result<String> {
    use std::io::IsTerminal;
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        let mut line = String::new();
        stdin.lock().read_line_limited(&mut line)?;
        return Ok(line);
    }
    let first = prompt_hidden("New password for admin: ")?;
    let second = prompt_hidden("Again: ")?;
    if first != second {
        anyhow::bail!("the two passwords differ; nothing was changed");
    }
    Ok(first)
}

/// One line of standard input, at most a few kilobytes, without its line end.
trait ReadLineLimited {
    fn read_line_limited(&mut self, into: &mut String) -> anyhow::Result<()>;
}

impl<R: std::io::BufRead> ReadLineLimited for R {
    fn read_line_limited(&mut self, into: &mut String) -> anyhow::Result<()> {
        use std::io::{BufRead, Read};
        let mut bytes = Vec::new();
        let mut limited = (&mut *self).take(4096);
        limited.read_until(b'\n', &mut bytes)?;
        while matches!(bytes.last(), Some(b'\n' | b'\r')) {
            bytes.pop();
        }
        *into = String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("the password is not UTF-8 text"))?;
        Ok(())
    }
}

/// Print `prompt` to the terminal and read one line with echo switched off (termios), which
/// is switched back on whatever happens.
fn prompt_hidden(prompt: &str) -> anyhow::Result<String> {
    use std::io::Write;
    struct Restore(libc::termios);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: restores the terminal settings read below on the same descriptor
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0) };
        }
    }
    eprint!("{prompt}");
    std::io::stderr().flush().ok();
    // SAFETY: termios is plain data; tcgetattr fills it in and reports failure by its result
    let mut term: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut term) } != 0 {
        anyhow::bail!("cannot read the terminal settings: {}", std::io::Error::last_os_error());
    }
    let restore = Restore(term);
    term.c_lflag &= !libc::ECHO;
    term.c_lflag |= libc::ECHONL;
    // SAFETY: sets the settings just read, with echo off, on standard input
    if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &term) } != 0 {
        anyhow::bail!("cannot switch off the terminal echo: {}", std::io::Error::last_os_error());
    }
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line_limited(&mut line);
    drop(restore);
    read?;
    Ok(line)
}

fn parse_choice(s: &str) -> Result<simmer::backup::Choice, String> {
    simmer::backup::Choice::parse(s).ok_or_else(|| format!("{s:?} is not one of keep-mine, use-imported, keep-both"))
}
