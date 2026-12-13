//! Import from a git repository or from a folder on the server (docs/BACKUP.md, "From a git
//! repository or a folder"). Both end in the staging area like an uploaded archive
//! ([`Pending::stage_tree`]), so the preview, the choices and the apply step are the ones of
//! every other Import.
//!
//! * **A git repository** is cloned with the `git` command (`--depth 1 --single-branch
//!   --no-tags`, no submodules) into the upload's own directory, within
//!   `IMPORT_GIT_TIMEOUT_SECS`. `https://` and `http://` addresses must resolve to public
//!   addresses unless `IMPORT_GIT_ALLOW_PRIVATE` is on; so must the host of `ssh://` and
//!   `user@host:path` addresses, which use the server's own ssh key and known hosts. Only the
//!   one transport of the address is allowed to git, and redirects are not followed, so the
//!   checked address cannot be swapped for another by the remote. A `file://` address or a
//!   path must be inside `IMPORT_ROOTS`. A user name and password (or token) go to git through
//!   an inline credential helper that reads them from the environment of that one process:
//!   never in the address, the arguments, a log, `upload.json` or the report. A clone larger
//!   than `IMPORT_UNPACKED_MAX_BYTES` or with more than `IMPORT_ARCHIVE_MAX_ENTRIES` files is
//!   thrown away (413).
//! * **A folder** must be inside `IMPORT_ROOTS` after its links are resolved (the rule of
//!   `POST /api/import/dir`), and is read in place.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use super::{resolve_import_dir, AppService};
use crate::backup::{clean_entry_name, tree_size, Origin, Staged};
use crate::error::{AppError, AppResult};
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

/// The address of a repository, sorted by transport.
#[derive(Debug, PartialEq, Eq)]
enum Remote {
    /// `http` or `https`: the address to give git and the one to show.
    Http { scheme: &'static str, url: url::Url },
    /// `ssh://...` or `user@host:path`: the address as given, its host and port.
    Ssh { given: String, host: String, port: u16 },
    /// `file://...` or a path.
    Local(String),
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

fn parse_remote(raw: &str) -> AppResult<Remote> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(AppError::BadRequest("`git.url` is empty: give the address of a git repository".into()));
    }
    field("git.url", raw)?;
    if raw.starts_with('-') {
        return Err(AppError::BadRequest("`git.url` cannot start with `-`".into()));
    }
    if raw.starts_with('/') {
        return Ok(Remote::Local(raw.to_string()));
    }
    if let Some((scheme, _)) = raw.split_once("://") {
        let url = url::Url::parse(raw).map_err(|_| AppError::BadRequest("`git.url` is not a valid address".into()))?;
        let scheme = scheme.to_ascii_lowercase();
        return match scheme.as_str() {
            "http" | "https" => {
                if !url.username().is_empty() || url.password().is_some() {
                    return Err(AppError::UrlNotAllowed(
                        "addresses with a user name or password in them are not used; give the user name and password (or token) in their own fields".into(),
                    ));
                }
                if url.host().is_none() {
                    return Err(AppError::BadRequest("the address has no host".into()));
                }
                Ok(Remote::Http { scheme: if scheme == "http" { "http" } else { "https" }, url })
            }
            "ssh" => {
                if url.password().is_some() {
                    return Err(AppError::UrlNotAllowed("addresses with a password in them are not used".into()));
                }
                let host = url.host_str().ok_or_else(|| AppError::BadRequest("the address has no host".into()))?.to_string();
                Ok(Remote::Ssh { given: raw.to_string(), host, port: url.port().unwrap_or(22) })
            }
            "file" => {
                if url.host_str().is_some_and(|h| !h.is_empty() && h != "localhost") {
                    return Err(AppError::UrlNotAllowed("a file:// address must name a folder on this server".into()));
                }
                let path = url.to_file_path().map_err(|_| AppError::BadRequest("the file:// address is not a path".into()))?;
                Ok(Remote::Local(path.to_string_lossy().to_string()))
            }
            other => Err(AppError::UrlNotAllowed(format!("only https, http, ssh and file addresses (or a path) can be imported, not {other}://"))),
        };
    }
    // git's own transports (`ext::`, `fd::`, ...) are never used
    if raw.contains("::") {
        return Err(AppError::UrlNotAllowed("give an https://, http:// or ssh:// address, user@host:path, or a folder on the server".into()));
    }
    // the short ssh form: [user@]host:path (no scheme; a host before the first `:`, no `/` in it)
    if let Some((before, path)) = raw.split_once(':')
        && !before.contains('/')
        && !path.is_empty()
    {
        let host = before.rsplit_once('@').map_or(before, |(_, h)| h);
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if host.is_empty() || host.contains(':') && url::Host::parse(&format!("[{host}]")).is_err() {
            return Err(AppError::BadRequest("`git.url` is not a valid address".into()));
        }
        return Ok(Remote::Ssh { given: raw.to_string(), host: host.to_string(), port: 22 });
    }
    Err(AppError::UrlNotAllowed("give an https://, http:// or ssh:// address, user@host:path, or a folder on the server".into()))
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

/// A short, single-line excerpt of git's complaint (no control characters).
fn git_complaint(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text.lines().map(str::trim).filter(|l| !l.is_empty()).find(|l| l.starts_with("fatal:") || l.starts_with("error:")).or_else(|| text.lines().map(str::trim).rfind(|l| !l.is_empty())).unwrap_or("");
    let line: String = line.chars().filter(|c| !c.is_control()).take(300).collect();
    if line.is_empty() { "git gave no reason".into() } else { line }
}

/// The full commit of `HEAD` in `dir`, when it is a git working tree.
async fn head_of(dir: &Path) -> Option<String> {
    let out = tokio::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "--verify", "HEAD"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(30), out).await.ok()?.ok()?;
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && (sha.len() == 40 || sha.len() == 64) && sha.bytes().all(|b| b.is_ascii_hexdigit())).then_some(sha)
}

impl AppService {
    /// Stage an import from a git repository or a folder, for this caller. The answer is the
    /// staged upload; the preview follows with [`AppService::backup_import`].
    pub async fn stage_import_source(&self, source: ImportSource, rules: SourceRules) -> AppResult<Staged> {
        let pending = {
            let svc = self.clone();
            tokio::task::spawn_blocking(move || {
                svc.sweep_import_staging();
                let staging = svc.import_staging();
                staging.check_room(0)?;
                staging.begin()
            })
            .await
            .map_err(|e| AppError::Internal(format!("staging area: {e}")))??
        };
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
                let cloned = self.clone_source(&g, rules, &clone_dir).await;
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

    /// Clone `g` into `into`; check its size and drop `.git`. Returns the origin and the
    /// folder to read.
    async fn clone_source(&self, g: &GitSource, rules: SourceRules, into: &Path) -> AppResult<(Origin, PathBuf)> {
        let remote = parse_remote(&g.url)?;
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
        let (target, shown, protocol) = match &remote {
            Remote::Http { scheme, url } => {
                // over plain http a password could be read on the way: only where the
                // network is trusted (IMPORT_GIT_ALLOW_PRIVATE, or the operator's command)
                if with_credentials && *scheme == "http" && !rules.allow_private {
                    return Err(AppError::BadRequest("a user name or password is sent over https only; use the https:// address".into()));
                }
                let host = url.host().ok_or_else(|| AppError::BadRequest("the address has no host".into()))?;
                crate::draft::fetch::check_host(host, url.port_or_known_default().unwrap_or(443), &allowed, "IMPORT_GIT_ALLOW_PRIVATE").await?;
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

        let mut cmd = tokio::process::Command::new("git");
        // only this one transport; no redirects to another host; no stored credentials
        cmd.args(["-c", "protocol.allow=never", "-c", &format!("protocol.{protocol}.allow=always")])
            .args(["-c", "http.followRedirects=false", "-c", "credential.helper=", "-c", "submodule.recurse=false"]);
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
        // neither the system's nor the service user's git configuration applies: a
        // `url.<base>.insteadOf` there could send the checked address somewhere else
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ASKPASS", "/bin/false")
            .env("SSH_ASKPASS", "/bin/false")
            .env("GIT_SSH_COMMAND", crate::git::ssh_command(&self.cfg))
            .env("GIT_LFS_SKIP_SMUDGE", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let secs = self.cfg.security.import_git_timeout_secs;
        let out = match tokio::time::timeout(Duration::from_secs(secs), cmd.output()).await {
            Err(_) => return Err(AppError::FetchFailed(format!("the clone of {shown} did not finish within {secs} seconds (IMPORT_GIT_TIMEOUT_SECS); nothing was imported"))),
            Ok(Err(e)) => return Err(AppError::Internal(format!("cannot run git: {e}"))),
            Ok(Ok(o)) => o,
        };
        if !out.status.success() {
            let why = git_complaint(&out.stderr);
            tracing::info!(url = %shown, reason = %why, "import: the clone failed");
            return Err(AppError::FetchFailed(format!("the repository {shown} could not be cloned: {why}")));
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
        assert!(matches!(parse_remote("https://example.org/a/b.git"), Ok(Remote::Http { scheme: "https", .. })));
        assert!(matches!(parse_remote("git@example.org:team/recipes.git"), Ok(Remote::Ssh { ref host, port: 22, .. }) if host == "example.org"));
        assert!(matches!(parse_remote("ssh://git@example.org:2222/r.git"), Ok(Remote::Ssh { ref host, port: 2222, .. }) if host == "example.org"));
        assert!(matches!(parse_remote("file:///srv/r.git"), Ok(Remote::Local(ref p)) if p == "/srv/r.git"));
        assert!(matches!(parse_remote("/srv/r"), Ok(Remote::Local(_))));
        for refused in ["https://user:pw@example.org/r.git", "https://user@example.org/r.git", "git://example.org/r.git", "ext::sh -c x", "ftp://example.org/r"] {
            assert_eq!(parse_remote(refused).unwrap_err().code(), "url_not_allowed", "{refused}");
        }
        for bad in ["", "-u/x", "relative/path", "https://exa mple.org/\n"] {
            assert!(parse_remote(bad).is_err(), "{bad}");
        }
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
