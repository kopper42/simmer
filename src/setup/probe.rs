//! The "Test" calls of the setup screen and the settings page: try a database, a recipe
//! store, an AI endpoint or an LDAP directory before it is saved (docs/SETUP_API.md).
//!
//! Each answers with a list of checks in plain words. A check that fails is an answer, not
//! an error: the call is 200 with `"ok": false`. Nothing is saved, nothing is created, and
//! no secret is echoed: not the database address, not a key, not a password.
//!
//! These calls make the server contact an address the caller names, so each is reachable
//! only with the setup code (in setup mode) or as a logged-in administrator; the handlers in
//! [`super`] and [`super::settings`] check that before anything here runs.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};

use super::ApiError;
use crate::config::Config;
use crate::ldap::{self, AuthzPolicy, Directory, LdapMethod};

/// One line of a test's answer.
#[derive(Debug, Clone)]
pub struct Check {
    pub id: &'static str,
    pub ok: bool,
    pub message: String,
}

/// A test's answer: the checks made, in order, what was learnt on the way, and notes: what
/// was not checked, said so that a passed test is not read as more than it is.
#[derive(Debug, Default)]
pub struct Report {
    pub checks: Vec<Check>,
    pub details: serde_json::Map<String, Value>,
    pub notes: Vec<String>,
}

impl Report {
    pub fn pass(&mut self, id: &'static str, message: impl Into<String>) {
        self.checks.push(Check { id, ok: true, message: message.into() });
    }

    pub fn fail(&mut self, id: &'static str, message: impl Into<String>) {
        self.checks.push(Check { id, ok: false, message: message.into() });
    }

    /// A sentence that neither passes nor fails (`notes` in the answer).
    pub fn note(&mut self, message: impl Into<String>) {
        self.notes.push(message.into());
    }

    pub fn detail(&mut self, key: &str, value: Value) {
        self.details.insert(key.to_string(), value);
    }

    pub fn ok(&self) -> bool {
        self.checks.iter().all(|c| c.ok)
    }

    /// `{"ok", "summary", "checks": [{"id", "ok", "message"}], "notes"?, ...details}`; `notes`
    /// (a list of sentences) only when there are any.
    pub fn to_json(&self) -> Value {
        let summary = match self.checks.iter().find(|c| !c.ok) {
            Some(c) => c.message.clone(),
            None => self.checks.last().map(|c| c.message.clone()).unwrap_or_default(),
        };
        let mut o = self.details.clone();
        o.insert("ok".into(), json!(self.ok()));
        o.insert("summary".into(), json!(summary));
        o.insert("checks".into(), self.checks.iter().map(|c| json!({ "id": c.id, "ok": c.ok, "message": c.message })).collect());
        if !self.notes.is_empty() {
            o.insert("notes".into(), json!(self.notes));
        }
        Value::Object(o)
    }
}

fn bad_request(message: impl Into<String>) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "bad_request", message)
}

// ----- database ---------------------------------------------------------------------------------

/// `{"kind": "sqlite"}`, `{"kind": "postgres", "url": "postgres://..."}`, or `{}` for the
/// database the server is set to use.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseTest {
    pub kind: Option<String>,
    pub url: Option<String>,
}

/// The address a database test is about: the one in the request, else the configured one.
pub fn database_url(req: &DatabaseTest, cfg: &Config) -> Result<String, ApiError> {
    let url = req.url.as_deref().map(str::trim).filter(|u| !u.is_empty());
    match (req.kind.as_deref(), url) {
        (Some("sqlite"), None) => Ok(format!("sqlite:{}", cfg.data_dir.join("simmer.db").display())),
        (Some("sqlite"), Some(u)) if u.starts_with("sqlite:") => Ok(u.to_string()),
        (Some("sqlite"), Some(_)) => Err(bad_request("a SQLite address starts with sqlite: (sqlite:/path/to/simmer.db)")),
        (Some("postgres"), Some(u)) if u.starts_with("postgres://") || u.starts_with("postgresql://") => Ok(u.to_string()),
        (Some("postgres"), Some(_)) => Err(bad_request("a PostgreSQL address starts with postgres:// (postgres://user:password@host/database)")),
        (Some("postgres"), None) => Err(bad_request("url is required for kind postgres")),
        (Some(other), _) => Err(bad_request(format!("kind {other:?} is not sqlite or postgres"))),
        (None, Some(u)) => Ok(u.to_string()),
        (None, None) => Ok(cfg.database_url.clone()),
    }
}

/// Connect, report what the database is and whether it holds a Simmer index.
pub async fn test_database(url: &str) -> Report {
    let mut r = Report::default();
    match crate::db::probe::probe(url).await {
        Err(why) => r.fail("connect", why),
        Ok(p) => {
            r.detail("backend", json!(p.backend));
            r.detail("version", json!(p.version));
            r.detail("exists", json!(p.exists));
            r.detail("simmer_index", json!(p.simmer_index));
            r.detail("recipes", json!(p.recipes));
            if let Some(f) = &p.file {
                r.detail("file", json!(f.display().to_string()));
            }
            match (&p.version, p.exists) {
                (Some(v), _) => r.pass("connect", format!("connected: {v}")),
                (None, _) => r.pass("connect", format!("the file {} does not exist yet; the server creates it", p.file.as_deref().map(|f| f.display().to_string()).unwrap_or_default())),
            }
            match (p.simmer_index, p.recipes) {
                (true, Some(n)) => r.pass("index", format!("it holds a Simmer index with {n} recipes; the server will use it as it is")),
                (true, None) => r.pass("index", "it holds a Simmer index; the server will use it as it is"),
                (false, _) if p.exists => r.pass("index", "it holds no Simmer index yet; the server creates its tables on the first start"),
                (false, _) => {}
            }
        }
    }
    r
}

// ----- recipe store (git) -----------------------------------------------------------------------

/// `{"kind": "local"}` or `{"kind": "git", "url", "branch"?, "ssh_key"?, "known_hosts"?}`;
/// `{}` tests the store the server is set to use.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreTest {
    pub kind: Option<String>,
    pub url: Option<String>,
    pub branch: Option<String>,
    pub ssh_key: Option<String>,
    pub known_hosts: Option<String>,
}

/// Why `url` cannot be a recipe store address, if it cannot. Only `file://`, `ssh://`,
/// `user@host:path` and `http(s)://` without credentials are accepted: git has transports
/// that run commands (`ext::`), and a password never belongs in the address.
pub fn check_repo_url(url: &str) -> Result<(), String> {
    let u = url.trim();
    if u.is_empty() || u.starts_with('-') || u.contains(char::is_whitespace) || u.contains("::") {
        return Err("the address is not a git address (use ssh://git@host/owner/recipes.git, git@host:owner/recipes.git or file:///path)".into());
    }
    if let Some((scheme, _)) = u.split_once("://") {
        if !matches!(scheme, "ssh" | "file" | "https" | "http") {
            return Err(format!("{scheme}:// is not accepted for the recipe store (use ssh://, file:// or https://)"));
        }
        let parsed = url::Url::parse(u).map_err(|_| "the address is not a valid URL".to_string())?;
        if parsed.password().is_some() {
            return Err("the address must not hold a password; use an SSH key (storage.ssh_key) instead".into());
        }
        if scheme != "file" && parsed.host_str().is_none_or(str::is_empty) {
            return Err("the address has no host".into());
        }
        return Ok(());
    }
    // scp form: [user@]host:path
    let ok = u.split_once(':').is_some_and(|(host, path)| {
        !host.is_empty() && !path.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@')) && !host.starts_with('-')
    });
    if ok { Ok(()) } else { Err("the address is not a git address (use ssh://git@host/owner/recipes.git, git@host:owner/recipes.git or file:///path)".into()) }
}

/// A store to test: its address, branch and SSH files.
#[derive(Debug, Clone)]
pub struct Store {
    pub url: String,
    pub branch: String,
    pub ssh_key: Option<PathBuf>,
    pub known_hosts: Option<PathBuf>,
}

/// The store a test is about: what the request names, else what the server is set to use.
pub fn store_of(req: &StoreTest, cfg: &Config) -> Result<Store, ApiError> {
    let text = |v: &Option<String>| v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let url = match (req.kind.as_deref(), text(&req.url)) {
        (Some("local"), None) => format!("file://{}", cfg.data_dir.join("recipes.git").display()),
        (Some("local"), Some(u)) if u.starts_with("file://") => u,
        (Some("local"), Some(_)) => return Err(bad_request("a local repository is named file:///path")),
        (Some("git"), Some(u)) => u,
        (Some("git"), None) => return Err(bad_request("url is required for kind git")),
        (Some(other), _) => return Err(bad_request(format!("kind {other:?} is not local or git"))),
        (None, Some(u)) => u,
        (None, None) => cfg.repo_url.clone(),
    };
    check_repo_url(&url).map_err(bad_request)?;
    let named = req.kind.is_some() || req.url.is_some();
    let branch = text(&req.branch).unwrap_or_else(|| if named { "main".to_string() } else { cfg.repo_branch.clone() });
    if branch.starts_with('-') || branch.contains(char::is_whitespace) || branch.contains("..") {
        return Err(bad_request("that is not a branch name"));
    }
    let file = |given: &Option<String>, configured: &Option<PathBuf>| match text(given) {
        Some(p) => Some(PathBuf::from(p)),
        None if named => None,
        None => configured.clone(),
    };
    Ok(Store { url, branch, ssh_key: file(&req.ssh_key, &cfg.git_ssh_key), known_hosts: file(&req.known_hosts, &cfg.git_known_hosts) })
}

/// How long one git command of a test may take.
const GIT_TIMEOUT: Duration = Duration::from_secs(20);

/// Run git for a test: no prompts, the SSH key and known-hosts file of the store, host keys
/// always checked (as the server itself runs git), and only the plain transports.
async fn git(store: &Store, dir: Option<&Path>, args: &[&str]) -> Result<std::process::Output, String> {
    let mut c = tokio::process::Command::new("git");
    if let Some(d) = dir {
        c.current_dir(d);
    }
    c.args(["-c", "core.quotepath=off", "-c", "commit.gpgsign=false", "-c", "credential.helper="]);
    c.args(args);
    let mut ssh = String::from("ssh -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=10");
    if let Some(k) = &store.ssh_key {
        ssh.push_str(&format!(" -i {}", k.display()));
    }
    if let Some(h) = &store.known_hosts {
        ssh.push_str(&format!(" -o UserKnownHostsFile={}", h.display()));
    }
    c.env("GIT_SSH_COMMAND", ssh)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "ssh:file:https:http")
        .env("GIT_AUTHOR_NAME", "Simmer")
        .env("GIT_AUTHOR_EMAIL", crate::config::DEFAULT_AUTHOR_EMAIL)
        .env("GIT_COMMITTER_NAME", "Simmer")
        .env("GIT_COMMITTER_EMAIL", crate::config::DEFAULT_AUTHOR_EMAIL)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match tokio::time::timeout(GIT_TIMEOUT, c.output()).await {
        Err(_) => Err(format!("no answer within {} seconds", GIT_TIMEOUT.as_secs())),
        Ok(Err(e)) => Err(format!("cannot run git: {e}")),
        Ok(Ok(out)) => Ok(out),
    }
}

/// `text` with the user part of every address in it (`scheme://user:password@host`) replaced
/// by `***`. An address with a password never came from us ([`check_repo_url`]), but git, a
/// database driver or a proxy may print one.
pub fn without_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (before, after) = rest.split_at(i + 3);
        out.push_str(before);
        // the part up to the path: user[:password]@host[:port]
        let end = after.find(|c: char| c == '/' || c == '?' || c == '#' || c == '\'' || c == '"' || c.is_whitespace()).unwrap_or(after.len());
        match after[..end].rfind('@') {
            Some(at) => {
                out.push_str("***");
                rest = &after[at..];
            }
            None => rest = after,
        }
    }
    out.push_str(rest);
    out
}

/// Lines git prints after every failed contact, whatever went wrong: they explain nothing.
const GIT_BOILERPLATE: &[&str] = &["please make sure you have the correct access rights", "and the repository exists.", "cloning into ", "fatal: could not read from remote repository."];
/// The most of git's own words that an answer carries.
const GIT_DETAIL_CHARS: usize = 200;

/// What git's error output says, for a person: a plain sentence about the cause where it is
/// one we know, and git's own words as a short detail (one line, no credentials, without
/// the lines git adds to every failure).
pub fn explain_git(stderr: &str) -> (Option<&'static str>, Option<String>) {
    let lower = stderr.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    let plain = if has(&["could not resolve hostname", "could not resolve host", "name or service not known", "temporary failure in name resolution"]) {
        Some("the name of the git server is not known (check the address)")
    } else if has(&["connection refused"]) {
        Some("the git server refused the connection (check the address and the port)")
    } else if has(&["timed out", "no route to host", "network is unreachable", "no answer within"]) {
        Some("the git server did not answer")
    } else if has(&["host key verification failed", "no ed25519 host key is known", "host key is known for"]) {
        Some("the git server's host key is not in the known-hosts file (storage.known_hosts), so the server does not trust it")
    } else if has(&["permission denied", "authentication failed", "could not read username", "terminal prompts disabled"]) {
        Some("the git server refused the login: it does not accept the SSH key (storage.ssh_key), or the address needs a login the server does not have")
    } else if has(&["does not appear to be a git repository", "repository not found", "not found", "does not exist"]) {
        Some("there is no repository at this address, or this key may not see it")
    } else {
        None
    };
    let lines: Vec<&str> = stderr
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("hint:"))
        .filter(|l| !GIT_BOILERPLATE.iter().any(|b| l.to_ascii_lowercase().starts_with(b)))
        .collect();
    let detail = without_credentials(&lines.join("; "));
    let detail = match detail.char_indices().nth(GIT_DETAIL_CHARS) {
        Some((i, _)) => format!("{}...", &detail[..i]),
        None => detail,
    };
    (plain, Some(detail).filter(|d| !d.is_empty()))
}

/// One sentence for a git command that failed: `what` (what could not be done), then the
/// cause in plain words, then git's own words in brackets.
fn git_failure(what: &str, stderr: &str) -> String {
    let (plain, detail) = explain_git(stderr);
    let mut out = what.to_string();
    if let Some(p) = plain {
        out.push_str(": ");
        out.push_str(p);
    }
    if let Some(d) = detail {
        out.push_str(&format!(" (git said: {d})"));
    }
    out
}

fn git_error(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// Why the server could not start with the settings of a finish, for the screen.
pub struct StartFailure {
    /// A sentence in plain words, without a full stop.
    pub plain: String,
    /// The words of git or of the database, short and without credentials.
    pub detail: Option<String>,
    /// The key of the setting to look at, where the failure is about one.
    pub setting: Option<&'static str>,
}

/// Put the error of a start that failed ([`crate::server::open`]) into plain words. A recipe
/// store on a git server fails with git's whole output and a database with its driver's
/// sentence: both become a plain sentence and a short detail.
pub fn explain_start_failure(why: &str) -> StartFailure {
    let one_line = |t: &str| without_credentials(&t.split(['\n', '\r']).map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("; "));
    let short = |t: String| match t.char_indices().nth(GIT_DETAIL_CHARS) {
        Some((i, _)) => format!("{}...", &t[..i]),
        None => t,
    };
    if why == "the recipe store cannot be reached" {
        return StartFailure { plain: "the recipe store cannot be reached: the git server did not answer".into(), detail: None, setting: Some("storage.repo_url") };
    }
    if let Some(rest) = why.strip_prefix("the recipe store cannot be used: ") {
        return match rest.strip_prefix("git: ") {
            Some(git) => {
                // "clone failed: <what git printed>"
                let git = match git.split_once(" failed: ") {
                    Some((step, printed)) if !step.contains(char::is_whitespace) => printed,
                    _ => git,
                };
                let (plain, detail) = explain_git(git);
                let plain = match plain {
                    Some(p) => format!("the recipe store cannot be used: {p}"),
                    None => "the recipe store cannot be used: git could not fetch the repository".to_string(),
                };
                StartFailure { plain, detail, setting: Some("storage.repo_url") }
            }
            None => StartFailure { plain: format!("the recipe store cannot be used: {}", short(one_line(rest))), detail: None, setting: Some("storage.repo_url") },
        };
    }
    if let Some(rest) = why.strip_prefix("database: ") {
        let lower = rest.to_ascii_lowercase();
        let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
        let cause = if has(&["timed out", "connection refused", "no route to host", "network is unreachable"]) {
            "it did not answer (check the address, and that the database is running)"
        } else if has(&["failed to lookup address", "name or service not known", "name resolution"]) {
            "the name of the database server is not known (check the address)"
        } else if has(&["password authentication failed", "authentication"]) {
            "it refused the user name or the password"
        } else if has(&["does not exist"]) {
            "the database or the user named in the address does not exist"
        } else if has(&["permission denied", "unable to open database file", "readonly", "read-only"]) {
            "the server may not read or write it"
        } else {
            "it answered with an error"
        };
        return StartFailure { plain: format!("the database cannot be opened: {cause}"), detail: Some(short(one_line(rest))), setting: Some("database.url") };
    }
    StartFailure { plain: short(one_line(why)), detail: None, setting: None }
}

/// Is the store reachable, does the branch exist, and would a push be accepted? The push
/// check is `git push --dry-run` of an empty commit to a branch name of its own: the git
/// server says whether this key may write, and nothing is sent or changed.
pub async fn test_store(store: &Store) -> Report {
    let mut r = Report::default();
    r.detail("branch", json!(store.branch));
    if let Some(path) = crate::git::local_remote_path(&store.url) {
        r.detail("kind", json!("local"));
        r.detail("path", json!(path.display().to_string()));
        return test_local_store(r, store, &path).await;
    }
    test_remote_store(r, store).await
}

/// The checks of a store on a git server: the SSH files, `ls-remote`, the branch, the push.
async fn test_remote_store(mut r: Report, store: &Store) -> Report {
    r.detail("kind", json!("git"));
    for (id, what, file) in [("ssh_key", "the SSH key file", &store.ssh_key), ("known_hosts", "the known-hosts file", &store.known_hosts)] {
        let Some(f) = file else { continue };
        match std::fs::File::open(f) {
            Ok(_) if f.is_file() => r.pass(id, format!("{what} {} can be read", f.display())),
            Ok(_) => r.fail(id, format!("{what} {} is not a file", f.display())),
            Err(e) => r.fail(id, format!("{what} {} cannot be read by the server ({})", f.display(), e.kind())),
        }
    }
    if !r.ok() {
        return r;
    }
    let heads = match git(store, None, &["ls-remote", "--heads", "--", &store.url]).await {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).to_string(),
        Ok(out) => {
            r.fail("reach", git_failure("the repository cannot be reached", &git_error(&out)));
            return r;
        }
        Err(why) => {
            r.fail("reach", format!("the repository cannot be reached: {why}"));
            return r; // `why` is our own sentence (no answer in time, or git cannot be run)
        }
    };
    r.pass("reach", "the repository can be reached and read");
    let branches: Vec<&str> = heads.lines().filter_map(|l| l.split('\t').nth(1)).filter_map(|n| n.strip_prefix("refs/heads/")).collect();
    r.detail("branches", json!(branches.iter().take(50).collect::<Vec<_>>()));
    if branches.contains(&store.branch.as_str()) {
        r.pass("branch", format!("the branch {} exists", store.branch));
    } else if branches.is_empty() {
        r.fail("branch", format!("the repository is empty: it has no branch yet. Push a first commit to {} (a README is enough), then test again", store.branch));
    } else {
        r.fail("branch", format!("there is no branch {} (the repository has: {})", store.branch, branches.iter().take(10).copied().collect::<Vec<_>>().join(", ")));
    }
    push_check(&mut r, store).await;
    r
}

async fn push_check(r: &mut Report, store: &Store) {
    let tmp = match tempfile::tempdir() {
        Ok(t) => t,
        Err(e) => return r.fail("push", format!("cannot make a temporary directory for the push check: {e}")),
    };
    let dir = tmp.path();
    let made = async {
        for args in [&["init", "-q", "."][..], &["commit", "-q", "--allow-empty", "-m", "Simmer setup check (never pushed)"][..]] {
            let out = git(store, Some(dir), args).await?;
            if !out.status.success() {
                return Err(git_failure("git failed", &git_error(&out)));
            }
        }
        Ok::<_, String>(())
    }
    .await;
    if let Err(why) = made {
        return r.fail("push", format!("the push check could not be prepared: {why}"));
    }
    match git(store, Some(dir), &["push", "--dry-run", "--", &store.url, "HEAD:refs/heads/simmer-setup-check"]).await {
        Ok(out) if out.status.success() => r.pass("push", "the server may push here (asked with a dry run; nothing was sent)"),
        Ok(out) => r.fail("push", git_failure("the server may not push here", &git_error(&out))),
        Err(why) => r.fail("push", format!("the push check failed: {why}")),
    }
}

async fn test_local_store(mut r: Report, store: &Store, path: &Path) -> Report {
    if !path.exists() {
        let mut at = path.to_path_buf();
        while !at.exists() {
            match at.parent() {
                Some(p) if !p.as_os_str().is_empty() => at = p.to_path_buf(),
                _ => break,
            }
        }
        if at.is_dir() && dir_writable(&at) {
            r.pass("reach", format!("nothing is at {} yet; the server creates the repository there on the first start", path.display()));
        } else {
            r.fail("reach", format!("nothing is at {} and the server cannot write to {}", path.display(), at.display()));
        }
        return r;
    }
    let heads = match git(store, None, &["ls-remote", "--heads", "--", &store.url]).await {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).to_string(),
        Ok(_) | Err(_) => {
            let empty_dir = path.is_dir() && std::fs::read_dir(path).is_ok_and(|mut d| d.next().is_none());
            if empty_dir {
                r.pass("reach", format!("{} is an empty directory; the server creates the repository there on the first start", path.display()));
            } else {
                r.fail("reach", format!("{} exists and is not a git repository; the server never overwrites what is there", path.display()));
            }
            return r;
        }
    };
    r.pass("reach", format!("{} is a git repository", path.display()));
    let branches: Vec<&str> = heads.lines().filter_map(|l| l.split('\t').nth(1)).filter_map(|n| n.strip_prefix("refs/heads/")).collect();
    r.detail("branches", json!(branches.iter().take(50).collect::<Vec<_>>()));
    if branches.is_empty() {
        r.pass("branch", format!("it has no branch yet; the server makes the first commit on {}", store.branch));
    } else if branches.contains(&store.branch.as_str()) {
        r.pass("branch", format!("the branch {} exists", store.branch));
    } else {
        r.fail("branch", format!("there is no branch {} (the repository has: {})", store.branch, branches.iter().take(10).copied().collect::<Vec<_>>().join(", ")));
    }
    if dir_writable(path) {
        r.pass("push", "the server can write to it");
    } else {
        r.fail("push", format!("the server cannot write to {}", path.display()));
    }
    r
}

fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".simmer-write-check.{}", std::process::id()));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

// ----- AI endpoint ------------------------------------------------------------------------------

/// `{"base_url", "model"?, "api_key"?, "kind"?, "list_only"?}`. A field that is left out is
/// taken from the saved settings; the saved key is only ever sent to the saved endpoint. A
/// picture endpoint without a key of its own (none sent, none saved) at the address of the
/// saved text endpoint is sent the text endpoint's key, as the picture client does
/// ([`Config::text_key_for_pictures`]).
///
/// `kind` is `"text"` (the default: `ai.base_url`, its key and model) or `"pictures"`
/// (`ai.picture_gen.base_url`, its key and model). `list_only` asks for the endpoint's list of
/// models and nothing else: no model is checked and no request is sent to a model, so the
/// settings screen can ask whenever the address changes.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiTest {
    pub base_url: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub kind: Option<String>,
    #[serde(default)]
    pub list_only: bool,
}

/// An endpoint to test.
#[derive(Clone)]
pub struct AiTarget {
    pub base_url: String,
    pub model: Option<String>,
    pub api_key: Option<String>,
    /// The picture endpoint: a model that is not listed is never sent a chat request.
    pub pictures: bool,
    /// Where the models are listed, below the address: `models`, or for a picture endpoint
    /// the path of the provider preset with this address.
    pub models_path: String,
    /// Only the list of models is asked for: no model and no key is checked.
    pub list_only: bool,
    /// The name of the provider preset with this address and the path below the address that
    /// answers 2xx only with a valid key ([`crate::providers::key_check_for`]).
    pub key_check: Option<(String, String)>,
    /// `api_key` is the text endpoint's key, used by the picture endpoint at the same address.
    pub key_shared: bool,
}

fn check_base_url(base: &str) -> Result<(), String> {
    let u = url::Url::parse(base).map_err(|_| "the endpoint is not a URL (expected for example http://host:8080/v1)".to_string())?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none_or(str::is_empty) {
        return Err("the endpoint must be an http:// or https:// URL with a host".into());
    }
    if !u.username().is_empty() || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
        return Err("the endpoint must not carry credentials, a query or a fragment (the key has its own field)".into());
    }
    Ok(())
}

pub fn ai_target(req: &AiTest, cfg: &Config) -> Result<AiTarget, ApiError> {
    let text = |v: &Option<String>| v.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let pictures = match req.kind.as_deref().map(str::trim) {
        None | Some("") | Some("text") => false,
        Some("pictures") => true,
        Some(other) => return Err(bad_request(format!("kind is \"text\" or \"pictures\", not {other:?}"))),
    };
    // what is saved for this kind of endpoint: its address, key and model
    let (saved, saved_key, saved_model) = if pictures {
        (cfg.image_gen.base_url.clone().unwrap_or_default(), cfg.image_gen.api_key.clone(), cfg.image_gen.model.clone().unwrap_or_default())
    } else {
        (cfg.llm_base_url.clone(), cfg.llm_api_key.clone(), cfg.llm_model.clone())
    };
    let saved = saved.trim().trim_end_matches('/').to_string();
    let base_url = text(&req.base_url).map(|u| u.trim_end_matches('/').to_string()).unwrap_or_else(|| saved.clone());
    if base_url.is_empty() {
        return Err(bad_request(if pictures { "base_url is required: no picture endpoint is saved" } else { "base_url is required: no AI endpoint is saved" }));
    }
    check_base_url(&base_url).map_err(bad_request)?;
    let same_endpoint = !saved.is_empty() && base_url == saved;
    let mut api_key = text(&req.api_key).or_else(|| saved_key.filter(|_| same_endpoint));
    // the picture endpoint without a key of its own: the text key where the rule allows it
    let mut key_shared = false;
    if pictures && api_key.is_none() && text(&req.api_key).is_none() {
        api_key = cfg.text_key_for_pictures(&base_url).map(str::to_string);
        key_shared = api_key.is_some();
    }
    let model = if req.list_only { None } else { text(&req.model).or_else(|| Some(saved_model.trim().to_string()).filter(|m| same_endpoint && !m.is_empty())) };
    let presets = crate::providers::load(&cfg.data_dir).list;
    let models_path = if pictures { crate::providers::picture_paths_for(&presets, &base_url).1 } else { crate::providers::MODELS_PATH.to_string() };
    let key_check = crate::providers::key_check_for(&presets, &base_url);
    Ok(AiTarget { base_url, model, api_key, pictures, models_path, list_only: req.list_only, key_check, key_shared })
}

/// How long the endpoint may take to answer a test.
const AI_TIMEOUT: Duration = Duration::from_secs(8);
/// The most of an answer that is read.
const AI_MAX_BYTES: usize = 1024 * 1024;
/// The most model names passed on (a hosted provider can list several hundred).
const AI_MAX_MODELS: usize = 2000;

async fn limited_body(resp: reqwest::Response) -> Option<Vec<u8>> {
    let mut resp = resp;
    let mut buf = vec![];
    while let Ok(Some(chunk)) = resp.chunk().await {
        if buf.len() + chunk.len() > AI_MAX_BYTES {
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    Some(buf)
}

fn http_failure(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        format!("the endpoint did not answer within {} seconds", AI_TIMEOUT.as_secs())
    } else if e.is_connect() {
        "cannot connect to the endpoint (wrong host or port, or it is not running)".to_string()
    } else {
        "the request to the endpoint failed".to_string()
    }
}

/// Ask the endpoint for its models (`GET <base>/models`, or where the provider preset of a
/// picture endpoint lists its picture models); where it has no such list, send
/// one tiny chat request to the named model instead. Then, unless only the list is asked for,
/// check the key where the provider preset has a key check (`GET <base>/<key_check_path>`);
/// a picture endpoint without one says that its key was not checked. Redirects are not
/// followed.
pub async fn test_ai(t: &AiTarget) -> Report {
    let mut r = Report::default();
    let http = match reqwest::Client::builder().timeout(AI_TIMEOUT).connect_timeout(AI_TIMEOUT).redirect(reqwest::redirect::Policy::none()).build() {
        Ok(h) => h,
        Err(_) => {
            r.fail("endpoint", "the server could not prepare the request");
            return r;
        }
    };
    let auth = |b: reqwest::RequestBuilder| match &t.api_key {
        Some(k) => b.bearer_auth(k),
        None => b,
    };
    let resp = match auth(http.get(format!("{}/{}", t.base_url, t.models_path))).send().await {
        Ok(resp) => resp,
        Err(e) => {
            r.fail("endpoint", http_failure(&e));
            return r;
        }
    };
    let status = resp.status();
    if matches!(status.as_u16(), 401 | 403) {
        r.fail("endpoint", format!("the endpoint answered {}: it wants a key, or does not accept this one", status.as_u16()));
        return r;
    }
    let listed: Option<Vec<String>> = if status.is_success() {
        limited_body(resp).await.and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| {
            let items = v.get("data").and_then(Value::as_array).or_else(|| v.as_array())?.clone();
            Some(items.iter().filter_map(|m| m.get("id").and_then(Value::as_str).or_else(|| m.as_str()).map(str::to_string)).collect())
        })
    } else {
        None
    };
    match (&listed, &t.model) {
        (Some(models), model) => {
            r.pass("endpoint", format!("the endpoint answers and lists {} models", models.len()));
            r.detail("models", json!(models.iter().take(AI_MAX_MODELS).collect::<Vec<_>>()));
            match model {
                Some(m) if models.iter().any(|x| x == m) => r.pass("model", format!("the model {m} is offered")),
                Some(m) => r.fail("model", format!("the endpoint does not list a model named {m}")),
                None => {}
            }
        }
        (None, Some(model)) if t.pictures => {
            // a picture model takes no chat request, so without a list there is nothing to ask
            r.fail("endpoint", format!("the endpoint answered {} and no list of models, so the model {model} cannot be checked", status.as_u16()));
        }
        (None, Some(model)) => {
            // no usable model list: one tiny request to the model itself
            let body = json!({ "model": model, "messages": [{ "role": "user", "content": "Say OK." }], "max_tokens": 1 });
            match auth(http.post(format!("{}/chat/completions", t.base_url))).json(&body).send().await {
                Ok(resp) if resp.status().is_success() => {
                    r.pass("endpoint", "the endpoint answers (it has no list of models)");
                    r.pass("model", format!("the model {model} answered a test request"));
                }
                Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => r.fail("endpoint", format!("the endpoint answered {}: it wants a key, or does not accept this one", resp.status().as_u16())),
                Ok(resp) => r.fail("endpoint", format!("the endpoint answered {} to a test request for the model {model}", resp.status().as_u16())),
                Err(e) => r.fail("endpoint", http_failure(&e)),
            }
        }
        (None, None) => r.fail("endpoint", format!("the endpoint answered {} and no list of models; is the address the one of the OpenAI-compatible API (it usually ends in /v1)?", status.as_u16())),
    }
    if t.list_only {
        return r;
    }
    match &t.key_check {
        Some((provider, path)) => check_key(&mut r, &http, t, provider, path).await,
        // a list of picture models can be public: a test that passed says nothing about the key
        None if t.pictures => r.note("the key was not checked for certain: a provider can list its models without a key, and this test does not make a picture"),
        None => {}
    }
    if t.key_shared {
        r.note("no key is set for the picture endpoint, so the key of the AI endpoint above is used: the address is the same");
    }
    r
}

/// `GET <base>/<path>` with the key: the provider answers 2xx only with a valid key. A 401 or
/// 403 fails the test; any other answer, or none, leaves the key not checked (a note), so a
/// key check address that is out of order does not fail a test of an endpoint that works.
async fn check_key(r: &mut Report, http: &reqwest::Client, t: &AiTarget, provider: &str, path: &str) {
    let Some(key) = &t.api_key else {
        r.fail("key", format!("no key is set for this endpoint, and {provider} needs one"));
        return;
    };
    match http.get(format!("{}/{}", t.base_url, path)).bearer_auth(key).send().await {
        Ok(resp) if resp.status().is_success() => r.pass("key", format!("{provider} accepts the key")),
        Ok(resp) if matches!(resp.status().as_u16(), 401 | 403) => {
            r.fail("key", format!("{provider} answered {}: it does not accept this key", resp.status().as_u16()))
        }
        Ok(resp) => r.note(format!("the key was not checked: {provider} answered {} when asked about it", resp.status().as_u16())),
        Err(e) => r.note(format!("the key was not checked: {}", http_failure(&e))),
    }
}

// ----- LDAP -------------------------------------------------------------------------------------

/// The LDAP settings to try, and whom to try them with. A setting that is left out is taken
/// from the saved settings. `name` is required; `password` is required for the simple
/// method and optional for the advanced one.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LdapTest {
    pub url: Option<String>,
    pub name_pattern: Option<String>,
    pub bind_dn: Option<String>,
    pub bind_password: Option<String>,
    pub user_base: Option<String>,
    pub user_filter: Option<String>,
    pub allowed_group: Option<String>,
    pub allowed_users: Option<Vec<String>>,
    pub admin_group: Option<String>,
    pub admin_users: Option<Vec<String>>,
    pub tls_ca: Option<String>,
    pub name: Option<String>,
    pub password: Option<String>,
}

/// The settings an LDAP test runs with: the saved ones with the request's fields over them.
/// The saved service-account password is used only against the saved server and account.
pub fn ldap_settings(req: &LdapTest, saved: &Config) -> Result<Config, ApiError> {
    let mut c = saved.clone();
    let text = |v: &Option<String>| v.as_deref().map(|s| s.trim().to_string());
    if let Some(v) = text(&req.url) {
        c.ldap_url = v;
    }
    if let Some(v) = text(&req.name_pattern) {
        c.ldap_name_pattern = v;
    }
    if let Some(v) = text(&req.bind_dn) {
        c.ldap_bind_dn = v;
    }
    if let Some(v) = text(&req.user_base) {
        c.ldap_user_base = v;
    }
    if let Some(v) = text(&req.user_filter).filter(|v| !v.is_empty()) {
        c.ldap_user_filter = v;
    }
    if let Some(v) = text(&req.tls_ca) {
        c.ldap_tls_ca = Some(PathBuf::from(v)).filter(|p| !p.as_os_str().is_empty());
    }
    if let Some(v) = text(&req.allowed_group) {
        c.security.ldap_allowed_group = Some(v).filter(|v| !v.is_empty());
    }
    if let Some(v) = text(&req.admin_group) {
        c.security.ldap_admin_group = Some(v).filter(|v| !v.is_empty());
    }
    let lower = |v: &Vec<String>| v.iter().map(|u| u.trim().to_ascii_lowercase()).filter(|u| !u.is_empty()).collect::<Vec<_>>();
    if let Some(v) = &req.allowed_users {
        c.security.ldap_allowed_users = lower(v);
    }
    if let Some(v) = &req.admin_users {
        c.security.admin_users = lower(v);
    }
    let same_account = c.ldap_url == saved.ldap_url && c.ldap_bind_dn == saved.ldap_bind_dn;
    match text(&req.bind_password) {
        Some(p) => c.ldap_bind_password = Some(p).filter(|p| !p.is_empty()),
        None if !same_account => c.ldap_bind_password = None,
        None => {}
    }
    if c.ldap_url.is_empty() {
        return Err(bad_request("url is required: no LDAP server is saved"));
    }
    if !(c.ldap_url.starts_with("ldap://") || c.ldap_url.starts_with("ldaps://")) {
        return Err(bad_request("the LDAP address starts with ldap:// or ldaps://"));
    }
    if !c.ldap_name_pattern.is_empty()
        && let Err(why) = ldap::check_name_pattern(&c.ldap_name_pattern)
    {
        return Err(bad_request(format!("name_pattern is not usable: {why}")));
    }
    if LdapMethod::from_config(&c) == LdapMethod::Off {
        return Err(bad_request("give name_pattern (the simple method) or bind_dn and bind_password (the advanced method)"));
    }
    Ok(c)
}

/// Try a name against the directory `dir` with the settings `cfg`.
///
/// * Simple method: bind as the name pattern with the name filled in, with the password.
/// * Advanced method: search for the name with the service account; say whether it is
///   found, allowed to log in and an administrator; and, when a password is given, bind as
///   the user with it.
pub async fn test_ldap(cfg: &Config, dir: &dyn Directory, name: &str, password: Option<&str>) -> Report {
    let mut r = Report::default();
    let method = LdapMethod::from_config(cfg);
    r.detail("method", json!(method.name()));
    let name = name.trim();
    if !crate::auth::valid_uid(name) {
        r.fail("name", "that is not a user name the server accepts (letters, digits, . _ -)");
        return r;
    }
    let unreachable = "the directory cannot be reached or refused the server's request (address, certificate, or the service account's name and password)";
    match method {
        LdapMethod::Off => r.fail("method", "LDAP login is off with these settings"),
        LdapMethod::Direct(pattern) => {
            let dn = ldap::bind_name(&pattern, name);
            r.detail("bind_as", json!(dn));
            let Some(password) = password.filter(|p| !p.is_empty()) else {
                r.fail("bind", "the simple method needs the password of the name to test");
                return r;
            };
            match dir.verify_password(&dn, password).await {
                Ok(true) => r.pass("bind", format!("the directory accepted {dn} with this password; {name} could log in as a user")),
                Ok(false) => r.fail("bind", format!("the directory refused {dn} with this password (wrong password, or the name pattern does not fit this directory)")),
                Err(_) => r.fail("bind", unreachable),
            }
        }
        LdapMethod::Search => {
            let user = match dir.find_user(name).await {
                Ok(Some(u)) => u,
                Ok(None) => {
                    r.detail("found", json!(false));
                    r.fail("find", format!("the service account can search, but found nobody named {name} (check the user base and the filter)"));
                    return r;
                }
                Err(_) => {
                    r.fail("find", unreachable);
                    return r;
                }
            };
            r.detail("found", json!(true));
            r.detail("dn", json!(user.dn));
            r.pass("find", format!("found {name} at {}", user.dn));
            match ldap::authorize(&AuthzPolicy::from_config(cfg), dir, &user).await {
                Ok(d) => {
                    r.detail("allowed", json!(d.allowed));
                    r.detail("admin", json!(d.admin));
                    if d.allowed {
                        r.pass("allowed", format!("{name} may log in{}", if d.admin { ", as an administrator" } else { ", as a user" }));
                    } else {
                        r.fail("allowed", format!("{name} may not log in: not in the allowed group or the list of allowed users"));
                    }
                }
                Err(_) => r.fail("allowed", "the groups could not be read from the directory"),
            }
            if let Some(password) = password.filter(|p| !p.is_empty()) {
                match dir.verify_password(&user.dn, password).await {
                    Ok(true) => r.pass("bind", "the password is right"),
                    Ok(false) => r.fail("bind", "the directory refused this password"),
                    Err(_) => r.fail("bind", unreachable),
                }
            }
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "commit.gpgsign=false", "-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn check<'a>(r: &'a Report, id: &str) -> &'a Check {
        r.checks.iter().find(|c| c.id == id).unwrap_or_else(|| panic!("no check {id}: {:?}", r.checks))
    }

    /// The checks of a git server (`ls-remote`, the branch, the dry-run push), run against a
    /// bare repository on disk: git speaks the same protocol to it.
    #[tokio::test]
    async fn the_remote_checks_read_the_branches_and_push_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (bare, seed) = (root.join("remote.git"), root.join("seed"));
        sh(root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
        let store = |branch: &str| Store { url: format!("file://{}", bare.display()), branch: branch.into(), ssh_key: None, known_hosts: None };

        // an empty repository: reachable, but there is nothing to index yet
        let r = test_remote_store(Report::default(), &store("main")).await;
        assert!(check(&r, "reach").ok && !check(&r, "branch").ok, "{:?}", r.checks);
        assert!(check(&r, "branch").message.contains("empty"));

        sh(root, &["init", "-q", "-b", "main", seed.to_str().unwrap()]);
        std::fs::write(seed.join("README.md"), "recipes\n").unwrap();
        sh(&seed, &["add", "-A"]);
        sh(&seed, &["commit", "-q", "-m", "first"]);
        sh(&seed, &["push", "-q", bare.to_str().unwrap(), "main"]);
        let refs = || std::fs::read_dir(bare.join("refs/heads")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();

        let r = test_remote_store(Report::default(), &store("main")).await;
        assert!(r.ok(), "{:?}", r.checks);
        assert_eq!(r.checks.iter().map(|c| c.id).collect::<Vec<_>>(), ["reach", "branch", "push"]);
        assert_eq!(r.details["branches"], json!(["main"]));
        assert_eq!(refs(), ["main"], "the dry run sent nothing");

        let r = test_remote_store(Report::default(), &store("recipes")).await;
        assert!(!r.ok() && check(&r, "reach").ok && !check(&r, "branch").ok, "{:?}", r.checks);
        assert!(check(&r, "branch").message.contains("main"), "it names the branches there are");

        // nothing there
        let gone = Store { url: format!("file://{}", root.join("nowhere.git").display()), branch: "main".into(), ssh_key: None, known_hosts: None };
        let r = test_remote_store(Report::default(), &gone).await;
        assert!(!r.ok() && !check(&r, "reach").ok, "{:?}", r.checks);
        assert_eq!(r.checks.len(), 1, "nothing more is tried");

        // an SSH file that cannot be read is said before anything is contacted
        let keyed = Store { ssh_key: Some(root.join("no-such-key")), known_hosts: Some(seed.join("README.md")), ..store("main") };
        let r = test_remote_store(Report::default(), &keyed).await;
        assert!(!check(&r, "ssh_key").ok && check(&r, "known_hosts").ok && r.checks.len() == 2, "{:?}", r.checks);
    }

    #[test]
    fn only_plain_git_addresses_without_a_password_are_accepted() {
        for ok in ["ssh://git@git.example.org/me/recipes.git", "ssh://git@git.example.org:2222/me/recipes.git", "git@git.example.org:me/recipes.git", "file:///srv/recipes.git", "https://git.example.org/me/recipes.git", "https://me@git.example.org/me/recipes.git"] {
            assert_eq!(check_repo_url(ok), Ok(()), "{ok}");
        }
        for bad in ["", "ext::sh -c id", "ext::id", "--upload-pack=id", "-oProxyCommand=id", "https://me:pw@git.example.org/r.git", "ssh://git:pw@host/r.git", "git://host/r.git", "ftp://host/r.git", "ssh:///r.git", "host with space:r", "/srv/recipes.git", "recipes"] {
            assert!(check_repo_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_git_error_is_a_plain_sentence_and_a_short_detail_without_credentials() {
        // what git prints when nothing listens at the address: the cause is in the first
        // line, and the last lines are the same after every failure
        let refused = "Cloning into '/data/repo'...\nssh: connect to host 127.0.0.1 port 1: Connection refused\r\nfatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights\nand the repository exists.\n";
        let said = git_failure("the repository cannot be reached", refused);
        assert_eq!(said, "the repository cannot be reached: the git server refused the connection (check the address and the port) (git said: ssh: connect to host 127.0.0.1 port 1: Connection refused)");
        // a failure is never followed by words that sound like a success
        for stderr in [refused, "fatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights\nand the repository exists.\n"] {
            let said = git_failure("the repository cannot be reached", stderr);
            assert!(!said.contains("repository exists") && !said.contains("access rights") && !said.ends_with(": "), "{said}");
        }
        assert_eq!(git_failure("the repository cannot be reached", "\n"), "the repository cannot be reached");
        // causes we know
        for (stderr, word) in [
            ("ssh: Could not resolve hostname git.example.org: Name or service not known", "name of the git server is not known"),
            ("ssh: connect to host git.example.org port 22: Connection timed out", "did not answer"),
            ("Host key verification failed.", "storage.known_hosts"),
            ("git@git.example.org: Permission denied (publickey).", "storage.ssh_key"),
            ("fatal: '/srv/none.git' does not appear to be a git repository", "no repository at this address"),
        ] {
            assert!(git_failure("x", stderr).contains(word), "{stderr}: {}", git_failure("x", stderr));
        }
        // a credential in an address git prints is never passed on, and hints are left out
        let (plain, detail) = explain_git("hint: try again\nfatal: unable to access 'https://me:hunter2@git.example.org/r.git/': 403\n");
        assert_eq!((plain, detail.as_deref()), (None, Some("fatal: unable to access 'https://***@git.example.org/r.git/': 403")));
        assert_eq!(without_credentials("a postgres://u:pw@db/x b ssh://git@h/r.git c http://plain.example.org/x@y"), "a postgres://***@db/x b ssh://***@h/r.git c http://plain.example.org/x@y");
        // the detail is short
        let long = format!("fatal: {}", "x".repeat(1000));
        assert!(explain_git(&long).1.unwrap().chars().count() <= GIT_DETAIL_CHARS + 3);
    }

    #[test]
    fn a_start_that_failed_is_told_in_plain_words_with_the_setting_to_look_at() {
        let f = explain_start_failure("the recipe store cannot be used: git: clone failed: Cloning into '/data/repo'...\nssh: connect to host 127.0.0.1 port 1: Connection refused\r\nfatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights\nand the repository exists.");
        assert_eq!(f.plain, "the recipe store cannot be used: the git server refused the connection (check the address and the port)");
        assert_eq!(f.detail.as_deref(), Some("ssh: connect to host 127.0.0.1 port 1: Connection refused"));
        assert_eq!(f.setting, Some("storage.repo_url"));
        let f = explain_start_failure("database: pool timed out while waiting for an open connection");
        assert_eq!((f.plain.as_str(), f.setting), ("the database cannot be opened: it did not answer (check the address, and that the database is running)", Some("database.url")));
        assert_eq!(f.detail.as_deref(), Some("pool timed out while waiting for an open connection"));
        let f = explain_start_failure("database: error connecting to postgres://u:pw-SECRET@db/x: boom");
        assert!(!f.detail.unwrap().contains("pw-SECRET"));
        // anything else is passed on as one line
        let f = explain_start_failure("cannot start: cannot create /proc/none\n  caused by: no");
        assert_eq!((f.plain.as_str(), f.detail, f.setting), ("cannot start: cannot create /proc/none; caused by: no", None, None));
    }
}
