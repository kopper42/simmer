//! Import from a git repository or from a folder on the server (docs/BACKUP.md, "From a git
//! repository or a folder"). Both end in the staging area like an uploaded archive
//! ([`Pending::stage_tree`]), so the preview, the choices and the apply step are the ones of
//! every other Import.
//!
//! * **A git repository** is cloned with the `git` command (`--depth 1 --single-branch
//!   --no-tags`, no submodules) into the upload's own directory, within
//!   `IMPORT_GIT_TIMEOUT_SECS`. The address is read by [`crate::git::remote::parse`], the
//!   same rules as the recipe store's address. `https://` and `http://` addresses must resolve
//!   to public addresses unless `IMPORT_GIT_ALLOW_PRIVATE` is on, and git is then told the
//!   checked address (`http.curloptResolve`), so a host name that resolves to another address
//!   the second time is not followed there; no proxy is used for them, and git older than 2.37
//!   (which cannot be told) refuses this form ([`crate::git::version`]). The host of `ssh://`
//!   and `user@host:path` addresses is checked the same way but not pinned (ssh has no such
//!   switch; the server's own key and strict known hosts apply). Only the one transport of the
//!   address is allowed to git, and redirects are not followed, so the checked address cannot
//!   be swapped for another by the remote. A failed clone answers one of a few fixed sentences;
//!   git's own words go to the server log only, so the answer says nothing about the network
//!   beyond the address that was typed. A `file://` address or a path must be inside
//!   `IMPORT_ROOTS`. A user name and password (or token) go to git through
//!   an inline credential helper that reads them from the environment of that one process:
//!   never in the address, the arguments, a log, `upload.json` or the report. A clone larger
//!   than `IMPORT_UNPACKED_MAX_BYTES` or with more than `IMPORT_ARCHIVE_MAX_ENTRIES` files is
//!   thrown away (413).
//! * **A folder** must be inside `IMPORT_ROOTS` after its links are resolved (the rule of
//!   `POST /api/import/dir`), and is read in place.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use super::{resolve_import_dir, AppService};
use crate::backup::{clean_entry_name, tree_size, Origin, Staged};
use crate::error::{AppError, AppResult};
use crate::git::remote::Remote;
use crate::models::BulkOptions;

/// Longest address, branch name, folder name, user name or password accepted.
const MAX_FIELD_CHARS: usize = 2000;
/// Names of the environment variables the inline credential helper reads.
const ENV_USER: &str = "SIMMER_IMPORT_CLONE_USERNAME";
const ENV_PASS: &str = "SIMMER_IMPORT_CLONE_PASSWORD";

/// A git repository to import from.
#[derive(Clone, Default)]
pub struct GitSource {
    pub url: String,
    /// A branch or tag; `None`: the repository's default branch.
    pub git_ref: Option<String>,
    /// A folder inside the repository.
    pub subdir: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
}

// never print the password
impl std::fmt::Debug for GitSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitSource")
            .field("url", &self.url)
            .field("git_ref", &self.git_ref)
            .field("subdir", &self.subdir)
            .field("username", &self.username.as_ref().map(|_| "<set>"))
            .field("password", &self.password.as_ref().map(|_| "<set>"))
            .finish()
    }
}

/// What to import from instead of an upload.
#[derive(Debug, Clone)]
pub enum ImportSource {
    Git(GitSource),
    /// A folder on the server (`subdir`: a folder inside it).
    Directory { path: String, subdir: Option<String> },
}

/// Who asks: the web (the rules of the settings) or the operator's command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceRules {
    /// Private addresses may be reached.
    pub allow_private: bool,
    /// Any local path or `file://` address may be read, not only those in `IMPORT_ROOTS`.
    pub any_path: bool,
}

/// Imports from a git repository that may run at once for one user (one caller principal).
pub const GIT_IMPORTS_PER_USER: usize = 1;
/// Imports from a git repository that may run at once on the whole server, administrators
/// included.
pub const GIT_IMPORTS_TOTAL: usize = 3;
/// The answer when the caller already runs an import from a repository (429).
pub const GIT_IMPORT_RUNNING: &str = "an import from a git repository of yours is still running; wait for it to finish, then try again";
/// The answer when the server runs as many imports from a repository as it allows (429).
pub const GIT_IMPORTS_BUSY: &str = "the server is importing from as many git repositories as it allows at once; try again in a few minutes";
/// The answer when the room for a clone cannot be reserved (503).
pub const NO_ROOM_FOR_CLONE: &str =
    "there is not enough room on the server to clone a repository right now; finish or discard an import that waits here, or try again later";

/// The imports from a git repository running now: how many per caller and in all. A place is
/// taken before anything is cloned and given back however the import ends ([`GitImportPlace`]).
/// One per process, kept across settings changes (a field of the service).
#[derive(Debug)]
pub struct GitImports {
    per_user: usize,
    total: usize,
    running: std::sync::Mutex<std::collections::HashMap<String, usize>>,
}

impl Default for GitImports {
    fn default() -> Self {
        Self::new(GIT_IMPORTS_PER_USER, GIT_IMPORTS_TOTAL)
    }
}

impl GitImports {
    pub fn new(per_user: usize, total: usize) -> Self {
        Self { per_user, total, running: Default::default() }
    }

    /// Imports running now, in all.
    pub fn running(&self) -> usize {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).values().sum()
    }

    /// Take a place for `principal`, or refuse at once (429 with a fixed message).
    pub fn enter(self: &std::sync::Arc<Self>, principal: &str) -> AppResult<GitImportPlace> {
        let mut m = self.running.lock().unwrap_or_else(|e| e.into_inner());
        if m.get(principal).copied().unwrap_or(0) >= self.per_user {
            return Err(AppError::Busy(GIT_IMPORT_RUNNING.into()));
        }
        if m.values().sum::<usize>() >= self.total {
            return Err(AppError::Busy(GIT_IMPORTS_BUSY.into()));
        }
        *m.entry(principal.to_string()).or_default() += 1;
        Ok(GitImportPlace { imports: self.clone(), principal: principal.to_string() })
    }
}

/// A running import's place in [`GitImports`], given back when dropped.
#[derive(Debug)]
pub struct GitImportPlace {
    imports: std::sync::Arc<GitImports>,
    principal: String,
}

impl Drop for GitImportPlace {
    fn drop(&mut self) {
        let mut m = self.imports.running.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(&self.principal) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                m.remove(&self.principal);
            }
        }
    }
}

/// What a test puts in place of what the server finds out itself. The server never sets it.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CloneHooks {
    /// The address git is told for an https/http host name, instead of [`crate::draft::fetch::check_host`]'s.
    pub pin: Option<SocketAddr>,
    /// The installed git's version, instead of [`crate::git::version::installed`].
    pub git_version: Option<Option<crate::git::version::Version>>,
}

fn field(name: &str, v: &str) -> AppResult<()> {
    if v.chars().count() > MAX_FIELD_CHARS {
        return Err(AppError::BadRequest(format!("`{name}` is longer than {MAX_FIELD_CHARS} characters")));
    }
    if v.chars().any(|c| c.is_control()) {
        return Err(AppError::BadRequest(format!("`{name}` contains a control character")));
    }
    Ok(())
}

/// The address of a repository to import from: the shared rules
/// ([`crate::git::remote::parse`]), and no user name in an https/http address (it has its own field).
fn import_remote(raw: &str) -> AppResult<Remote> {
    let remote = crate::git::remote::parse(raw)?;
    if let Remote::Http { url, .. } = &remote
        && !url.username().is_empty()
    {
        return Err(AppError::UrlNotAllowed("addresses with a user name or password in them are not used; give the user name and password (or token) in their own fields".into()));
    }
    Ok(remote)
}

/// `-c http.curloptResolve=` value that makes git (through curl) connect `host:port` to `at`
/// and to nothing else.
fn pin_value(host: &str, port: u16, at: std::net::IpAddr) -> String {
    match at {
        std::net::IpAddr::V4(a) => format!("http.curloptResolve={host}:{port}:{a}"),
        std::net::IpAddr::V6(a) => format!("http.curloptResolve={host}:{port}:[{a}]"),
    }
}

/// A path inside a tree: no `..`, not absolute, no empty or hidden component. `None` for an
/// empty one.
fn subdir_of(raw: Option<&str>, name: &str) -> AppResult<Option<String>> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty() && *s != "." && *s != "/") else { return Ok(None) };
    field(name, raw)?;
    let cleaned = clean_entry_name(raw.trim_end_matches('/')).map_err(|why| AppError::BadRequest(format!("`{name}` cannot be used ({why})")))?;
    if cleaned.split('/').any(|c| c.starts_with('.')) {
        return Err(AppError::BadRequest(format!("`{name}` cannot name a hidden folder")));
    }
    Ok(Some(cleaned))
}

/// `base/sub`, which must be a directory inside `base` after links are resolved.
fn descend(base: &Path, sub: &str, name: &str) -> AppResult<PathBuf> {
    let base = std::fs::canonicalize(base)?;
    let p = std::fs::canonicalize(base.join(sub)).map_err(|_| AppError::BadRequest(format!("`{name}`: there is no folder {sub}")))?;
    if !p.starts_with(&base) {
        return Err(AppError::BadRequest(format!("`{name}`: {sub} leads outside the folder")));
    }
    if !p.is_dir() {
        return Err(AppError::BadRequest(format!("`{name}`: {sub} is not a folder")));
    }
    Ok(p)
}

/// A short, single-line excerpt of git's complaint (no control characters), for the server log.
fn git_complaint(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text.lines().map(str::trim).filter(|l| !l.is_empty()).find(|l| l.starts_with("fatal:") || l.starts_with("error:")).or_else(|| text.lines().map(str::trim).rfind(|l| !l.is_empty())).unwrap_or("");
    let line: String = line.chars().filter(|c| !c.is_control()).take(300).collect();
    if line.is_empty() { "git gave no reason".into() } else { line }
}

/// Tell git the address to connect to (`pin`, from [`pin_value`]), and use no proxy: through a
/// proxy the proxy resolves the name, and the pin means nothing.
fn pinned(cmd: &mut tokio::process::Command, pin: &str) {
    cmd.args(["-c", pin, "-c", "http.proxy="]);
    for v in ["http_proxy", "HTTP_PROXY", "https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY", "no_proxy", "NO_PROXY"] {
        cmd.env_remove(v);
    }
}

/// The answer to a failed clone: one of a few fixed sentences that name only what the caller
/// typed (the address, the branch). Git's own words can tell which hosts and ports answer
/// inside the server's network, so they go to the server log only.
fn clone_failure(stderr: &[u8], shown: &str, git_ref: Option<&str>) -> AppError {
    let text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    let msg = if let Some(r) = git_ref.filter(|_| text.contains("remote branch") && text.contains("not found")) {
        format!("the repository {shown} has no branch or tag {r}; nothing was imported")
    } else if ["not found", "returned error: 401", "returned error: 403", "returned error: 404", "authentication failed", "could not read username", "could not read password", "permission denied", "does not appear to be a git repository", "access denied", "repository not exported"].iter().any(|w| text.contains(w)) {
        format!("the repository {shown} was not found, or the server refused access to it (check the address, the user name and the password); nothing was imported")
    } else {
        format!("the repository {shown} could not be reached or could not be cloned; nothing was imported")
    };
    AppError::FetchFailed(msg)
}

/// How often a running clone's folder is measured.
pub const CLONE_WATCH_EVERY: Duration = Duration::from_secs(1);

/// The answer when a clone grows past its limit while git runs (413).
fn clone_too_large(cap: u64) -> AppError {
    AppError::PayloadTooLarge(format!("the repository is larger than {cap} bytes (IMPORT_UNPACKED_MAX_BYTES) while it is cloned; the clone was stopped and nothing was imported"))
}

/// Bytes of every file under `root`, `.git` included (what a running clone has written).
/// Blocking.
pub fn bytes_under(root: &Path) -> u64 {
    let mut bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => stack.push(e.path()),
                Ok(t) if t.is_file() => bytes += e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => {}
            }
        }
    }
    bytes
}

/// What came of a watched clone.
enum Watched<T> {
    Done(T),
    /// The folder passed the limit; git was stopped (dropping its future kills it).
    TooLarge,
}

/// Run `git` (its `output()` future) while `into` is measured every [`CLONE_WATCH_EVERY`]:
/// past `cap` bytes the clone is given up, and `room` is shrunk to what may still come.
async fn watched<T>(git: impl std::future::Future<Output = T>, into: &Path, cap: u64, mut room: Option<&mut crate::export_lane::Reservation>) -> Watched<T> {
    tokio::pin!(git);
    let mut tick = tokio::time::interval(CLONE_WATCH_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await; // the first tick is at once
    loop {
        tokio::select! {
            out = &mut git => return Watched::Done(out),
            _ = tick.tick() => {
                let dir = into.to_path_buf();
                let on_disk = tokio::task::spawn_blocking(move || bytes_under(&dir)).await.unwrap_or(0);
                if on_disk > cap {
                    return Watched::TooLarge;
                }
                if let Some(r) = room.as_deref_mut() {
                    r.shrink_to(cap - on_disk);
                }
            }
        }
    }
}

/// The full commit of `HEAD` in `dir`, when it is a git working tree.
async fn head_of(dir: &Path) -> Option<String> {
    let out = crate::git::command(Some(dir)).args(["rev-parse", "--verify", "HEAD"]).env("GIT_CONFIG_NOSYSTEM", "1").output();
    let out = tokio::time::timeout(Duration::from_secs(30), out).await.ok()?.ok()?;
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && (sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|b| b.is_ascii_hexdigit())).then_some(sha)
}

impl AppService {
    /// Stage an import from a git repository or a folder, for this caller. The answer is the
    /// staged upload; the preview follows with [`AppService::backup_import`].
    pub async fn stage_import_source(&self, source: ImportSource, rules: SourceRules) -> AppResult<Staged> {
        // a clone: one place per caller and a few in all, taken before anything is fetched,
        // and room for what the clone may write (the clone's size limit) reserved beside the
        // exports and uploads. Both are held until the import is staged or has failed.
        let (place, clone_bytes) = match &source {
            ImportSource::Git(_) => (Some(self.git_imports.enter(&self.caller.principal)?), self.cfg.security.import_unpacked_max_bytes),
            ImportSource::Directory { .. } => (None, 0),
        };
        let (pending, room) = {
            let svc = self.clone();
            tokio::task::spawn_blocking(move || {
                svc.sweep_import_staging();
                let staging = svc.import_staging();
                staging.check_room(0)?;
                let room = match clone_bytes {
                    0 => None,
                    n => Some(svc.export_lane.reserve_incoming(&staging, n).ok_or_else(|| AppError::Unavailable(NO_ROOM_FOR_CLONE.into()))?),
                };
                Ok::<_, AppError>((staging.begin()?, room))
            })
            .await
            .map_err(|e| AppError::Internal(format!("staging area: {e}")))??
        };
        let _place = place;
        let mut room = room;
        let limits = self.import_limits();
        let principal = self.caller.principal.clone();
        match source {
            ImportSource::Directory { path, subdir } => {
                let read = async {
                    field("path", &path)?;
                    let sub = subdir_of(subdir.as_deref(), "subdir")?;
                    let roots = if rules.any_path { vec![PathBuf::from("/")] } else { self.cfg.import_roots.clone() };
                    if path.trim().is_empty() {
                        return Err(AppError::BadRequest("`path` is empty: give a folder on the server".into()));
                    }
                    let canon = resolve_import_dir(path.trim(), &roots).await?;
                    let commit = head_of(&canon).await;
                    let dir = match &sub {
                        Some(s) => descend(&canon, s, "subdir")?,
                        None => canon.clone(),
                    };
                    Ok((canon, dir, sub, commit))
                };
                let (canon, dir, sub, commit) = match read.await {
                    Ok(x) => x,
                    Err(e) => {
                        pending.discard_async().await;
                        return Err(e);
                    }
                };
                let origin = Origin { path: Some(canon.display().to_string()), subdir: sub, commit, ..Default::default() };
                let source = canon.display().to_string();
                crate::blocking::run_or(&crate::blocking::ARCHIVE, move || pending.stage_tree(&dir, &source, "directory", origin, &principal, &limits), |e| AppError::Internal(format!("reading the folder: {e}"))).await?
            }
            ImportSource::Git(g) => {
                let clone_dir = pending.clone_dir();
                let cloned = self.clone_into(&g, rules, &clone_dir, CloneHooks::default(), room.as_mut()).await;
                // the clone is in named files now, which the staging area's own count sees
                drop(room);
                let (origin, dir) = match cloned {
                    Ok(x) => x,
                    Err(e) => {
                        pending.discard_async().await;
                        return Err(e);
                    }
                };
                let source = origin.url.clone().unwrap_or_default();
                crate::blocking::run_or(&crate::blocking::ARCHIVE, move || pending.stage_tree(&dir, &source, "git", origin, &principal, &limits), |e| AppError::Internal(format!("reading the clone: {e}"))).await?
            }
        }
    }

    /// Clone `g` into `into` with what a test puts in place ([`CloneHooks`]); see
    /// [`AppService::clone_into`].
    #[doc(hidden)]
    pub async fn clone_source_with(&self, g: &GitSource, rules: SourceRules, into: &Path, hooks: CloneHooks) -> AppResult<(Origin, PathBuf)> {
        self.clone_into(g, rules, into, hooks, None).await
    }

    /// Clone `g` into `into`; check its size and drop `.git`. Returns the origin and the
    /// folder to read. While git runs, the folder (its `.git` included) is measured every
    /// [`CLONE_WATCH_EVERY`]: past `IMPORT_UNPACKED_MAX_BYTES` the clone is stopped (413), and
    /// `room`, the reservation made for it, is given back as far as the bytes are on the disk.
    async fn clone_into(&self, g: &GitSource, rules: SourceRules, into: &Path, hooks: CloneHooks, room: Option<&mut crate::export_lane::Reservation>) -> AppResult<(Origin, PathBuf)> {
        let remote = import_remote(&g.url)?;
        let git_ref = match g.git_ref.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(r) => {
                field("git.ref", r)?;
                if r.starts_with('-') || r.contains("..") || r.chars().any(|c| c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')) {
                    return Err(AppError::BadRequest(format!("`git.ref` {r:?} is not a branch or tag name")));
                }
                Some(r.to_string())
            }
            None => None,
        };
        let sub = subdir_of(g.subdir.as_deref(), "git.subdir")?;
        let username = g.username.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let password = g.password.as_deref().filter(|s| !s.is_empty());
        for (n, v) in [("git.username", username), ("git.password", password)] {
            if let Some(v) = v {
                field(n, v)?;
            }
        }
        let with_credentials = username.is_some() || password.is_some();
        let allowed = |ip: std::net::IpAddr| rules.allow_private || crate::draft::fetch::is_public(ip);
        // `-c http.curloptResolve=...`: the address git must connect to (https/http only)
        let mut pin: Option<String> = None;
        let (target, shown, protocol) = match &remote {
            Remote::Http { scheme, url } => {
                // over plain http a password could be read on the way: only where the
                // network is trusted (IMPORT_GIT_ALLOW_PRIVATE, or the operator's command)
                if with_credentials && *scheme == "http" && !rules.allow_private {
                    return Err(AppError::BadRequest("a user name or password is sent over https only; use the https:// address".into()));
                }
                // git ignores a key it does not know: below 2.37 the pin would be dropped silently
                let version = match hooks.git_version {
                    Some(v) => v,
                    None => crate::git::version::installed().await,
                };
                if !crate::git::version::can_pin(version) {
                    return Err(AppError::Unavailable(crate::git::version::PIN_MISSING.into()));
                }
                let host = url.host().ok_or_else(|| AppError::BadRequest("the address has no host".into()))?;
                let port = url.port_or_known_default().unwrap_or(443);
                let checked = match hooks.pin {
                    Some(a) => a,
                    None => crate::draft::fetch::check_host(host.clone(), port, &allowed, "IMPORT_GIT_ALLOW_PRIVATE").await?,
                };
                // an IP address is not resolved again; a name is, so git is told the checked address
                if let url::Host::Domain(d) = host {
                    pin = Some(pin_value(d, port, checked.ip()));
                }
                (url.to_string(), crate::draft::fetch::loggable(url), *scheme)
            }
            Remote::Ssh { given, host, port } => {
                if with_credentials {
                    return Err(AppError::BadRequest("over ssh the server's own key is used; a user name or password cannot be given (use an https:// address for a token)".into()));
                }
                let h = url::Host::parse(host).or_else(|_| url::Host::parse(&format!("[{host}]"))).map_err(|_| AppError::BadRequest("`git.url` has a host name that cannot be used".into()))?;
                let h = match &h {
                    url::Host::Domain(d) => url::Host::Domain(d.as_str()),
                    url::Host::Ipv4(a) => url::Host::Ipv4(*a),
                    url::Host::Ipv6(a) => url::Host::Ipv6(*a),
                };
                crate::draft::fetch::check_host(h, *port, &allowed, "IMPORT_GIT_ALLOW_PRIVATE").await?;
                (given.clone(), given.clone(), "ssh")
            }
            Remote::Local(path) => {
                if with_credentials {
                    return Err(AppError::BadRequest("a repository on this server needs no user name or password".into()));
                }
                let roots = if rules.any_path { vec![PathBuf::from("/")] } else { self.cfg.import_roots.clone() };
                let canon = resolve_import_dir(path, &roots).await?;
                // file:// so that --depth is honoured (a plain path is copied whole)
                let u = format!("file://{}", canon.display());
                (u.clone(), u, "file")
            }
        };

        let mut cmd = crate::git::command(None);
        // only this one transport; no redirects to another host; no stored credentials
        cmd.args(["-c", "protocol.allow=never", "-c", &format!("protocol.{protocol}.allow=always")])
            .args(["-c", "http.followRedirects=false", "-c", "credential.helper=", "-c", "submodule.recurse=false"]);
        if let Some(p) = &pin {
            pinned(&mut cmd, p);
        }
        if with_credentials {
            // the helper's text is in the arguments; the values are only in this process's environment
            let helper = format!(r#"credential.helper=!f() {{ test "$1" = get || exit 0; printf 'username=%s\npassword=%s\n' "${ENV_USER}" "${ENV_PASS}"; }}; f"#);
            cmd.args(["-c", &helper]);
            cmd.env(ENV_USER, username.unwrap_or("git")).env(ENV_PASS, password.unwrap_or(""));
        }
        cmd.args(["clone", "--quiet", "--depth", "1", "--single-branch", "--no-tags", "--no-recurse-submodules"]);
        if let Some(r) = &git_ref {
            cmd.arg("--branch").arg(r);
        }
        cmd.arg("--").arg(&target).arg(into);
        // neither the service user's git configuration (`crate::git::command`) nor the system's
        // applies: a `url.<base>.insteadOf` there could send the checked address somewhere else
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ASKPASS", "/bin/false")
            .env("SSH_ASKPASS", "/bin/false")
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            // configuration from the server's own environment would come after ours
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_CONFIG_COUNT")
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // the server's own key and known hosts, through the environment (never the command text)
        crate::git::apply_ssh(
            &mut cmd,
            self.cfg.git_ssh_key.as_deref(),
            self.cfg.git_known_hosts.as_deref(),
            crate::git::SshOptions::default(),
        );
        let secs = self.cfg.security.import_git_timeout_secs;
        let cap = self.cfg.security.import_unpacked_max_bytes;
        let out = match tokio::time::timeout(Duration::from_secs(secs), watched(cmd.output(), into, cap, room)).await {
            Err(_) => return Err(AppError::FetchFailed(format!("the clone of {shown} did not finish within {secs} seconds (IMPORT_GIT_TIMEOUT_SECS); nothing was imported"))),
            Ok(Watched::TooLarge) => return Err(clone_too_large(cap)),
            Ok(Watched::Done(Err(e))) => return Err(AppError::Internal(format!("cannot run git: {e}"))),
            Ok(Watched::Done(Ok(o))) => o,
        };
        if !out.status.success() {
            let why = git_complaint(&out.stderr);
            tracing::info!(url = %shown, reason = %why, "import: the clone failed");
            return Err(clone_failure(&out.stderr, &shown, git_ref.as_deref()));
        }
        let commit = head_of(into).await;
        let limits = self.import_limits();
        let dir = into.to_path_buf();
        let (entries, bytes) = tokio::task::spawn_blocking(move || tree_size(&dir)).await.map_err(|e| AppError::Internal(format!("reading the clone: {e}")))??;
        if entries > limits.max_entries {
            return Err(AppError::PayloadTooLarge(format!("the repository has {entries} files and folders; the limit is {} (IMPORT_ARCHIVE_MAX_ENTRIES)", limits.max_entries)));
        }
        if bytes > limits.unpacked_max_bytes {
            return Err(AppError::PayloadTooLarge(format!("the repository's files are {bytes} bytes; the limit is {} (IMPORT_UNPACKED_MAX_BYTES)", limits.unpacked_max_bytes)));
        }
        tokio::fs::remove_dir_all(into.join(".git")).await?;
        let dir = match &sub {
            Some(s) => descend(into, s, "git.subdir")?,
            None => into.to_path_buf(),
        };
        let origin = Origin { url: Some(shown), git_ref, subdir: sub, commit, path: None, urls: None };
        Ok((origin, dir))
    }

    /// `simmer import --git URL`: stage, then preview (`dry_run`) or apply, as an operator
    /// (private addresses and any local path allowed).
    pub async fn import_source(&self, source: ImportSource, req: super::backup::ImportRequest, dry_run: bool) -> AppResult<super::backup::ImportReport> {
        let staged = self.stage_import_source(source, SourceRules { allow_private: true, any_path: true }).await?;
        let staging = self.import_staging();
        if req.accounts && staged.accounts.is_none() {
            staging.remove_async(&staged.id).await;
            return Err(AppError::BadRequest("--with-accounts: this import has no accounts part".into()));
        }
        let opts = if dry_run { BulkOptions { preview: true, ..Default::default() } } else { BulkOptions::latest() };
        let res = self.backup_import(&staged.id, req, super::backup::ImportRights::all(), opts).await;
        staging.remove_async(&staged.id).await;
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes() {
        // the shared rules are tested in git::remote; the import adds: no user name in an https address
        assert!(matches!(import_remote("https://example.org/a/b.git"), Ok(Remote::Http { scheme: "https", .. })));
        assert!(matches!(import_remote("git@example.org:team/recipes.git"), Ok(Remote::Ssh { .. })));
        for refused in ["https://user:pw@example.org/r.git", "https://user@example.org/r.git", "http://user@example.org/r.git"] {
            assert_eq!(import_remote(refused).unwrap_err().code(), "url_not_allowed", "{refused}");
        }
        // git dials port 2222 for this one; it was checked on 22
        assert!(import_remote("u@[host:2222]:p.git").is_err());
    }

    #[test]
    fn pins() {
        assert_eq!(pin_value("git.example.org", 443, "93.184.216.34".parse().unwrap()), "http.curloptResolve=git.example.org:443:93.184.216.34");
        assert_eq!(pin_value("git.example.org", 8443, "2001:db8::1".parse().unwrap()), "http.curloptResolve=git.example.org:8443:[2001:db8::1]");
    }

    #[test]
    fn a_pinned_clone_uses_no_proxy() {
        let mut cmd = tokio::process::Command::new("git");
        cmd.env("https_proxy", "http://proxy.example:3128");
        pinned(&mut cmd, "http.curloptResolve=h:443:192.0.2.1");
        let args: Vec<_> = cmd.as_std().get_args().map(|a| a.to_string_lossy().to_string()).collect();
        assert_eq!(args, ["-c", "http.curloptResolve=h:443:192.0.2.1", "-c", "http.proxy="]);
        let removed: Vec<_> = cmd.as_std().get_envs().filter(|(_, v)| v.is_none()).map(|(k, _)| k.to_string_lossy().to_string()).collect();
        for v in ["http_proxy", "HTTP_PROXY", "https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY", "no_proxy", "NO_PROXY"] {
            assert!(removed.iter().any(|r| r == v), "{v} is cleared: {removed:?}");
        }
    }

    #[test]
    fn a_failed_clone_says_a_fixed_sentence() {
        let refused = b"Cloning into '/x'...\nfatal: unable to access 'https://h/r.git/': Failed to connect to 10.0.0.7 port 8080 after 0 ms: Couldn't connect to server\n";
        let m = clone_failure(refused, "https://h/r.git", None).to_string();
        assert_eq!(m, "the repository https://h/r.git could not be reached or could not be cloned; nothing was imported");
        let gone = b"remote: Not Found\nfatal: repository 'https://h/r.git/' not found\n";
        assert!(clone_failure(gone, "https://h/r.git", None).to_string().contains("was not found, or the server refused access"));
        let auth = b"fatal: Authentication failed for 'https://h/r.git/'\n";
        assert!(clone_failure(auth, "https://h/r.git", None).to_string().contains("refused access"));
        let branch = b"warning: Could not find remote branch nope to clone.\nfatal: Remote branch nope not found in upstream origin\n";
        assert_eq!(clone_failure(branch, "https://h/r.git", Some("nope")).to_string(), "the repository https://h/r.git has no branch or tag nope; nothing was imported");
        for m in [clone_failure(refused, "https://h/r.git", None), clone_failure(gone, "https://h/r.git", None)] {
            let m = m.to_string();
            assert!(!m.contains("10.0.0.7") && !m.contains("8080") && !m.contains("fatal"), "{m}");
        }
    }

    #[tokio::test]
    async fn a_running_clone_is_stopped_past_its_cap_and_gives_back_room() {
        let tmp = tempfile::tempdir().unwrap();
        let into = tmp.path().join("clone");
        std::fs::create_dir_all(into.join(".git/objects")).unwrap();
        std::fs::write(into.join(".git/objects/pack"), vec![0u8; 600]).unwrap();
        std::fs::write(into.join("a.cook"), vec![b'a'; 300]).unwrap();
        assert_eq!(bytes_under(&into), 900, "the .git folder counts while the clone runs");
        // a "git" that never ends: past the cap the watcher gives up on it
        let r = watched(std::future::pending::<()>(), &into, 800, None).await;
        assert!(matches!(r, Watched::TooLarge));
        // under the cap the reservation shrinks to what may still come, then git ends
        let budget = crate::export_lane::SpaceBudget::new();
        let mut room = budget.try_reserve(1000, u64::MAX).unwrap();
        let git = async {
            tokio::time::sleep(CLONE_WATCH_EVERY + CLONE_WATCH_EVERY / 2).await;
            7
        };
        let r = watched(git, &into, 1000, Some(&mut room)).await;
        assert!(matches!(r, Watched::Done(7)));
        assert_eq!(room.bytes(), 100);
        assert_eq!(budget.reserved(), 100);
        drop(room);
        assert_eq!(budget.reserved(), 0);
    }

    #[test]
    fn subdirs() {
        assert_eq!(subdir_of(Some("recipes/"), "s").unwrap().as_deref(), Some("recipes"));
        assert_eq!(subdir_of(Some(" "), "s").unwrap(), None);
        for bad in ["../x", "/etc", "a/../../b", ".git", "a/.hidden"] {
            assert!(subdir_of(Some(bad), "s").is_err(), "{bad}");
        }
    }
}
