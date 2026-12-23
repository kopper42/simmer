//! `simmer serve`: start-up, the two modes of a serving process and the clean stop.
//!
//! A serving process is in one of two modes, and [`Shell`] is where a request finds out
//! which:
//!
//! * **setup mode** ([`crate::setup`]): a new installation. Only the setup screen and its
//!   API are served; the database and the repository are not opened.
//! * **normal operation**: the app of [`crate::routes`].
//!
//! Finishing setup swaps the first for the second in the same process, on the same
//! listening socket: [`open`] does everything a normal start does before it listens, and the
//! shell then routes every new request to the app. The order of a start is:
//!
//! 1. the settings are loaded (the caller, `main`);
//! 2. the data directory is created;
//! 3. [`mode_of`] chooses the mode: [`crate::setup::needs_setup`] from the settings alone,
//!    and, only for a server whose database and recipe store are both set by variables, a
//!    look into that database for an administrator account;
//! 4. normal operation only: [`open`] (session secret, database and migrations, the
//!    administrator from the password file, the local repository, clone and index), then the
//!    background work ([`background`]);
//! 5. the socket is bound and requests are served until SIGTERM or Ctrl-C.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use axum::Router;
use tower::ServiceExt;

use crate::config::load::Options;
use crate::config::{Config, Loaded};
use crate::routes;
use crate::service::live::{Boot, Live};
use crate::service::AppService;
use crate::setup::{self, SetupNeed, SetupState};

/// Where requests go: the router of the mode the process is in. Swapped once, when setup
/// is finished.
#[derive(Clone)]
pub struct Shell {
    current: Arc<RwLock<Router>>,
}

impl Default for Shell {
    fn default() -> Self {
        Self::new()
    }
}

impl Shell {
    /// A shell that answers 503 until it is given a router.
    pub fn new() -> Self {
        let starting = Router::new().fallback(|| async { crate::error::AppError::Unavailable("the server is starting".into()) });
        Self { current: Arc::new(RwLock::new(starting)) }
    }

    /// Serve `router` from the next request on. Requests in flight finish where they are.
    pub fn set(&self, router: Router) {
        *self.current.write().unwrap_or_else(|e| e.into_inner()) = router;
    }

    fn current(&self) -> Router {
        self.current.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The router to hand to the listener: every request goes to the current mode's router.
    pub fn router(&self) -> Router {
        // the security headers on whatever the mode's router answers, the starting 503 included
        Router::new().fallback(dispatch).with_state(self.clone()).layer(axum::middleware::from_fn(crate::security_headers::layer))
    }

    /// Setup mode on this shell: the state (for its code) with the shell serving the setup
    /// API now and the app as soon as setup is finished.
    pub fn enter_setup(&self, opts: Options, env: HashMap<String, String>) -> std::io::Result<Arc<SetupState>> {
        let shell = self.clone();
        let state = SetupState::new(
            opts,
            env,
            Arc::new(move |live: Live| {
                background(&live, false);
                log_warnings(&live.cfg());
                shell.set(routes::app_live(live));
            }),
        )?;
        self.set(setup::router(state.clone()));
        Ok(state)
    }
}

async fn dispatch(State(shell): State<Shell>, req: Request) -> Response {
    match shell.current().oneshot(req).await {
        Ok(r) => r,
        Err(never) => match never {},
    }
    .into_response()
}

/// Everything a serving process does before it answers requests: the data directory, the
/// session secret, the database with its migrations, the local repository, the clone and
/// the first index.
///
/// `strict` is what setup asks for: the recipe store must answer now. A normal start is not
/// strict: when the store cannot be reached but a clone exists, the server starts with the
/// last fetched state and keeps trying ([`background`]); the second value says that the
/// first sync has to be tried again.
pub async fn open(mut cfg: Config, strict: bool) -> anyhow::Result<(AppService, bool)> {
    std::fs::create_dir_all(&cfg.data_dir).map_err(|e| anyhow::anyhow!("cannot create the data directory {}: {e}", cfg.data_dir.display()))?;
    if cfg.session_secret.is_none() && cfg.login_method_enabled() {
        // No session secret in the settings: use the server's own, made on the first start
        // (<data directory>/secrets/session-secret). A configured one always wins.
        let path = crate::auth::session_secret_path(&cfg.data_dir);
        let secret = crate::auth::ensure_session_secret(&cfg.data_dir).map_err(|e| anyhow::anyhow!("cannot read or create the session secret {}: {e}", path.display()))?;
        cfg.session_secret = Some(secret);
        tracing::info!(file = %path.display(), "no session secret is configured; using the server's own");
    }
    check_clone_owner(&cfg.repo_dir)?;
    // of use to this start alone: the running server does not keep the password
    let admin_password = cfg.admin_password.take();
    // Migrations take a Postgres advisory lock (safe with a concurrently starting service) and
    // refuse to run against a schema newer than this binary.
    let svc = AppService::connect(cfg).await?;
    let opened = async {
        admin_from_file(&svc.pool, admin_password.as_deref()).await?;
        // REPO_URL=file://...: the local repository is created on the first start. Something
        // else at that path is a configuration error that no retry fixes, so stop here.
        svc.prepare_local_repo().await.map_err(|e| anyhow::anyhow!("cannot start: {e}"))?;
        // clone if needed, fetch, reset to the remote (preserving unpushed commits under
        // refs/simmer/orphaned/) and index. If the remote is unreachable but a clone exists,
        // init_repo indexes the clone's last fetched state, so the instance is ready
        // (degraded) instead of empty.
        match svc.init_repo().await {
            Ok(_) if strict && svc.remote_unreachable() => anyhow::bail!("the recipe store cannot be reached"),
            Ok(r) if svc.remote_unreachable() => {
                tracing::warn!(head = %r.new_head, "repo ready from the local clone; the remote is unreachable, writes fail until it is back")
            }
            Ok(r) => tracing::info!(head = %r.new_head, added = r.added, updated = r.updated, deleted = r.deleted, "repo ready"),
            Err(e) if strict => anyhow::bail!("the recipe store cannot be used: {e}"),
            Err(e) => {
                tracing::error!(error = %e, "initial sync failed; retrying with a short backoff");
                return Ok(true);
            }
        }
        Ok(svc.remote_unreachable())
    }
    .await;
    match opened {
        Ok(retry) => Ok((svc, retry)),
        Err(e) => {
            svc.pool.close().await;
            Err(e)
        }
    }
}

/// `auth.local.admin_password_file`: give the account `admin` its first password. An
/// account that exists is never touched. The password is not logged.
async fn admin_from_file(pool: &crate::db::Pool, password: Option<&str>) -> anyhow::Result<()> {
    let Some(password) = password else { return Ok(()) };
    let created = crate::accounts::create_admin_if_missing(pool, password).await.map_err(|e| anyhow::anyhow!("cannot create the administrator account from the password file (auth.local.admin_password_file): {e}"))?;
    if created {
        tracing::info!(account = crate::accounts::ADMIN, "the administrator account was created with the password from the password file (auth.local.admin_password_file)");
    } else {
        tracing::info!(account = crate::accounts::ADMIN, "the password file (auth.local.admin_password_file) was ignored: the administrator account exists already");
    }
    Ok(())
}

/// The mode a start is in. [`setup::needs_setup`] decides it from the settings alone in
/// every case but one: a server whose database and recipe store are both set by variables
/// needs setup only while it has no administrator, and that is in its database. The
/// database is opened (and migrated, as any start would) for this one question and closed
/// again. A database that cannot be opened stops the start: the server does not guess.
pub async fn mode_of(loaded: &Loaded, env: &HashMap<String, String>) -> anyhow::Result<SetupNeed> {
    match setup::needs_setup(&loaded.resolved, &loaded.config, env) {
        SetupNeed::IfNoAdministrator => {
            let explain = |e: crate::error::AppError| {
                anyhow::anyhow!(
                    "cannot open the database to see whether this server has an administrator yet: {e}. \
                     The database and the recipe store are both set by variables, so the server shows the setup screen only while there is no administrator, \
                     and it does not guess. Make the database reachable, or set {}=skip to start without this check",
                    setup::SETUP_VAR
                )
            };
            let pool = crate::db::connect_and_migrate_with(&loaded.config.database_url, &loaded.config.sqlite).await.map_err(explain)?;
            let exists = crate::accounts::administrator_exists(&pool).await;
            pool.close().await;
            Ok(if exists.map_err(explain)? { SetupNeed::NotNeeded(setup::BY_VARIABLES_WITH_ADMIN) } else { SetupNeed::Needed })
        }
        decided => Ok(decided),
    }
}

/// First delay and cap of the startup sync retry (doubling in between).
const STARTUP_RETRY_FIRST: Duration = Duration::from_secs(2);
const STARTUP_RETRY_CAP: Duration = Duration::from_secs(30);

/// The background work of a serving process: the poller (fetch and index every
/// `storage.sync_interval_secs`, sweeping pending pictures and import uploads), the scheduled
/// yt-dlp check, the shopping destination's dispatcher (`crate::shopping_sync::dispatcher`,
/// which also prunes the shopping outbox once an hour), and, when
/// the first sync did not reach the store (`retry`, or the store is marked unreachable),
/// the quick retries.
pub fn background(live: &Live, retry: bool) {
    let svc = live.current();
    if retry || svc.remote_unreachable() {
        // retry the startup sync after 2, 4, 8, 16, 30, 30, ... seconds instead of waiting
        // for the regular poll interval (SYNC_INTERVAL_SECS)
        let retry = svc.clone();
        tokio::spawn(async move {
            retry.retry_startup_sync(STARTUP_RETRY_FIRST, STARTUP_RETRY_CAP).await;
        });
    }
    schedule_ytdlp_checks(live);
    // shopping lists in another app: the outbox read and sent from this process only
    crate::shopping_sync::dispatcher::start(live);
    let every = Duration::from_secs(svc.cfg.sync_interval_secs.max(10));
    let live = live.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tick.tick().await;
            let poll = live.current();
            let sweeper = poll.clone();
            let _ = tokio::task::spawn_blocking(move || (sweeper.sweep_pending_images(), sweeper.sweep_import_staging())).await;
            match poll.sync_inner(false, "poll").await {
                Ok(r) if r.added + r.updated + r.deleted > 0 => {
                    tracing::info!(added = r.added, updated = r.updated, deleted = r.deleted, "poll picked up changes")
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "poll sync failed"),
            }
        }
    });
}

/// The scheduled yt-dlp check (`drafts.video_ytdlp_check`, docs/VIDEO_TOOLS.md). Only a
/// serving process starts it, here; `simmer mcp-stdio` and the other commands never do. Every
/// tick reads the current settings, so a change in Settings applies without a restart and
/// `off` stops the checks. What is due comes from the recorded last check
/// ([`crate::ytdlp::YtdlpManager::scheduled_tick`]).
pub fn schedule_ytdlp_checks(live: &Live) {
    let ytdlp = live.current().ytdlp.clone();
    if ytdlp.schedule_start().is_some() {
        return; // already running in this process
    }
    let not_before = ytdlp.start_schedule(chrono::Utc::now());
    let tick = ytdlp.schedule_timing().tick;
    tracing::debug!(not_before = %not_before, "yt-dlp: scheduler started");
    let live = live.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(tick).await;
            let svc = live.current();
            // for the marker of a release an earlier check found (also a pressed one, so also
            // with the schedule off): the version in use, asked once; contacts nobody
            if let Some(program) = svc.cfg.drafts.video_ytdlp.clone().filter(|p| !p.as_os_str().is_empty()) {
                svc.ytdlp.remember_version_in_use(&program).await;
            }
            let every = svc.cfg.drafts.video_ytdlp_check;
            if every == crate::ytdlp::CheckEvery::Off {
                continue;
            }
            let base = svc.video_links_program();
            let _ = svc.ytdlp.scheduled_tick(every, base.as_deref(), chrono::Utc::now()).await;
        }
    });
}

/// The security warnings of a start, in the log.
pub fn log_warnings(cfg: &Config) {
    for w in crate::auth::proxy_warnings(cfg) {
        tracing::error!(target: "simmer::security", "CONFIGURATION WARNING: {w}");
    }
    if let Some(w) = bind_warning(cfg) {
        tracing::error!(target: "simmer::security", "CONFIGURATION WARNING: {w}");
    }
}

/// `simmer serve`.
pub async fn run(opts: Options, env: HashMap<String, String>, loaded: Loaded) -> anyhow::Result<()> {
    let cfg = loaded.config.clone();
    // The data directory of a first start does not exist yet.
    std::fs::create_dir_all(&cfg.data_dir).map_err(|e| anyhow::anyhow!("cannot create the data directory {}: {e}", cfg.data_dir.display()))?;
    // the git version, found and logged once: below 2.37 the import from an https:// git
    // address is refused (src/git/version.rs)
    crate::git::version::installed().await;
    let shell = Shell::new();
    let setup = match mode_of(&loaded, &env).await? {
        // mode_of has answered the question
        SetupNeed::Needed | SetupNeed::IfNoAdministrator => {
            if setup::fixed_from_outside(&loaded.resolved) {
                tracing::info!(
                    data_dir = %cfg.data_dir.display(),
                    "the database and the recipe store are set by variables, but there is no administrator yet: starting in setup mode to choose the password \
                     (to start without the setup screen, name a password file with SIMMER_ADMIN_PASSWORD_FILE or set SIMMER_SETUP=skip)"
                );
            } else {
                tracing::info!(data_dir = %cfg.data_dir.display(), "no config file: starting in setup mode (the database and the repository are not opened)");
            }
            Some(shell.enter_setup(opts, env).map_err(|e| anyhow::anyhow!("cannot start setup mode: {e}"))?)
        }
        SetupNeed::NotNeeded(why) => {
            tracing::debug!(why, "no setup needed");
            let (svc, retry) = open(cfg.clone(), false).await?;
            let live = Live::with_boot(svc, Boot { opts, env, resolved: loaded.resolved.clone() });
            background(&live, retry);
            log_warnings(&live.cfg());
            shell.set(routes::app_live(live));
            None
        }
    };
    let listener = tokio::net::TcpListener::bind(&cfg.bind).await.map_err(|e| anyhow::anyhow!("cannot listen on {}: {e}", cfg.bind))?;
    let addr = listener.local_addr().map(|a| a.to_string()).unwrap_or_else(|_| cfg.bind.clone());
    tracing::info!(bind = %addr, "listening");
    if let Some(state) = &setup {
        state.announce(&addr);
    }
    // A clean stop on Ctrl-C and on SIGTERM (`docker stop`, `systemctl stop`): no new
    // connections, requests in flight get STOP_GRACE to finish, then the process ends.
    // A request cut off there is the same as a crash in the middle of it, which every
    // write is built to survive (the next start reconciles the clone with the remote).
    let (stopping, stopped) = tokio::sync::oneshot::channel::<()>();
    // The accept loop of src/listen.rs: axum::serve's, plus the time to send a request head
    // and the cap on open connections (src/overload.rs). It puts the socket peer into every
    // request (ConnectInfo) for the gate (client address / trusted-proxy check).
    let serve = crate::listen::serve(listener, shell.router(), crate::listen::ServeLimits::default(), async move {
        let signal = stop_signal().await;
        tracing::info!(signal, "stopping: no new connections, waiting for requests in flight");
        let _ = stopping.send(());
    });
    tokio::select! {
        r = serve => r?,
        _ = async {
            let _ = stopped.await;
            tokio::select! {
                _ = tokio::time::sleep(STOP_GRACE) => tracing::warn!(seconds = STOP_GRACE.as_secs(), "requests still in flight after the grace period; stopping anyway"),
                signal = stop_signal() => tracing::warn!(signal, "second signal; stopping at once"),
            }
        } => {}
    }
    tracing::info!("stopped");
    // Leave now rather than at the end of main: dropping the runtime would wait for
    // blocking work (a git or yt-dlp call in flight) without a limit.
    std::process::exit(0);
}

/// How long requests in flight may take to finish after a stop signal. Below the 10 seconds
/// `docker stop` waits before it kills the process, and the unit's `TimeoutStopSec`.
const STOP_GRACE: Duration = Duration::from_secs(8);

/// Wait for Ctrl-C (SIGINT) or SIGTERM and return its name.
async fn stop_signal() -> &'static str {
    use tokio::signal::unix::{signal, SignalKind};
    match signal(SignalKind::terminate()) {
        Ok(mut term) => tokio::select! {
            _ = tokio::signal::ctrl_c() => "SIGINT",
            _ = term.recv() => "SIGTERM",
        },
        Err(e) => {
            tracing::warn!(error = %e, "cannot listen for SIGTERM; only Ctrl-C stops the server cleanly");
            let _ = tokio::signal::ctrl_c().await;
            "SIGINT"
        }
    }
}

/// Once a reverse proxy terminates HTTPS (`TRUSTED_PROXIES` or an https
/// `PUBLIC_ORIGIN` is set), the application should listen on loopback only; otherwise clients
/// can still send passwords and bearer tokens in clear text to `BIND` directly.
pub fn bind_warning(cfg: &Config) -> Option<String> {
    let behind_proxy = !cfg.security.trusted_proxies.is_empty() || cfg.security.public_origin.as_deref().is_some_and(|o| o.starts_with("https://"));
    let host = cfg.bind.rsplit_once(':').map(|(h, _)| h).unwrap_or(&cfg.bind).trim_matches(|c| c == '[' || c == ']');
    let loopback = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
    (behind_proxy && !loopback).then(|| {
        format!(
            "BIND={} accepts plain-HTTP connections from other hosts although HTTPS is configured (TRUSTED_PROXIES / PUBLIC_ORIGIN); \
             set SIMMER_BIND=127.0.0.1:8080 (server.bind in the config file) so passwords and bearer tokens only travel through the proxy (docs/HTTPS_ROLLOUT.md)",
            cfg.bind
        )
    })
}

/// Refuse to run as a user other than the owner of the clone (or of the directory it will be
/// created in). Running e.g. `simmer sync` as root would leave root-owned files in the
/// clone and a root-owned `<repo_dir>.lock` that the service user cannot open, breaking the
/// service's next write.
pub fn check_clone_owner(repo_dir: &std::path::Path) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let me = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
    let probe = if repo_dir.exists() { repo_dir.to_path_buf() } else { repo_dir.parent().map(|p| p.to_path_buf()).unwrap_or_default() };
    let owner = std::fs::metadata(&probe).map(|m| m.uid()).ok();
    if let (Some(me), Some(owner)) = (me, owner)
        && me != owner
    {
        anyhow::bail!(
            "{} is owned by uid {owner}, but this process runs as uid {me}; run simmer as the clone's owner \
             (e.g. `runuser -u recipes -- simmer ...`) so the clone and its lock file stay usable by the service",
            probe.display()
        );
    }
    Ok(())
}
