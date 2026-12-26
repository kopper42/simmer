//! The yt-dlp program of the video reader, and the copies of it an administrator installs from
//! Settings, "Video import tools" (docs/VIDEO_TOOLS.md).
//!
//! Two kinds of copy:
//!
//! * **Bundled**: the program at `drafts.video_ytdlp` (the image's `/usr/local/bin/yt-dlp`, or a
//!   system package). Simmer never writes it.
//! * **Managed**: releases Simmer downloaded, each in its own directory below
//!   `<data directory>/tools/yt-dlp/versions/<version>/yt-dlp`, with `state.json` next to them
//!   saying which one is active and which one came before it.
//!
//! `drafts.video_ytdlp_updates = external` switches the managed copies off: the bundled program
//! is always used, and Settings only shows its version and the latest release.
//!
//! The rules an update follows:
//!
//! * The release is the latest stable one of the official repository, asked of the GitHub API.
//!   The version (its tag) must look like `2026.12.06` or `2026.12.06.1`; every address is
//!   built here from the checked version, never taken from the answer. Requests are HTTPS only,
//!   with a time limit and a size cap, and follow at most [`MAX_REDIRECTS`] redirects, each to
//!   one of [`OFFICIAL_HOSTS`].
//! * The release's `SHA2-256SUMS` is used only after its OpenPGP signature (`SHA2-256SUMS.sig`)
//!   verifies over its exact bytes with yt-dlp's release key, compiled into Simmer, or the key
//!   file named by `drafts.video_ytdlp_extra_key` ([`signature`]). There is no fallback to the
//!   checksum alone: a missing or bad signature, or a named key file that cannot be used,
//!   refuses the update and leaves the copy in use alone.
//! * The program is checked against that checksum while it is downloaded into a fresh private
//!   staging directory, then run once with `--version` ([`run`]: its own process group, output
//!   read with a cap), which must print the release's version. Only then does it move to
//!   `versions/<version>/`.
//! * The switch is the rename of `state.json` (written to a temporary file, synced, renamed):
//!   a crash leaves either the old or the new state. The copy that was active stays as the
//!   previous one, for "Restore previous version"; older copies are removed when no video is
//!   being read.
//! * One update or restore at a time ([`YtdlpManager::try_begin`]). A video being read keeps the
//!   program it started with ([`Lease`]); the next one uses the new copy.
//! * At start the active copy is hashed again. A copy that is missing or changed is not run: the
//!   bundled program is used, and Settings says why.
//! * A bundled program newer than the active managed copy (a new image) is used instead of it.
//!
//! Two processes can open the same data directory: the server and `simmer mcp-stdio`, each with
//! its own [`YtdlpManager`]. Only the server updates and restores; both read videos. So:
//!
//! * A run of a managed copy holds `tools/yt-dlp/.lock` shared (an `flock`, like the repository
//!   lock in `src/git.rs`), and a copy is removed only under that lock held exclusively and
//!   taken without waiting: when a video is being read in any process, old copies are kept for
//!   now. The kernel releases the lock when a process ends, so there is no stale lock. A lock
//!   file that cannot be used means the bundled program for that run, never an unprotected
//!   managed copy.
//! * Before a run, `state.json` is looked at (one `metadata` call) and read again when another
//!   process changed it, so the stdio process follows an update without a restart.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::error::{AppError, AppResult};

pub mod run;
pub mod signature;

/// The repository releases come from.
pub const OFFICIAL_REPO: &str = "yt-dlp/yt-dlp";
/// The hosts a request or a redirect may go to: the API, the release pages, and where GitHub
/// keeps the release files.
pub const OFFICIAL_HOSTS: &[&str] = &["api.github.com", "github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];
/// The release file that is installed: the Python zip program, the same file the image carries.
pub const ASSET: &str = "yt-dlp";
/// The release file with the SHA-256 of every other one.
pub const SUMS_ASSET: &str = "SHA2-256SUMS";
/// Most redirects one request follows.
pub const MAX_REDIRECTS: usize = 5;
/// Largest answer of the release API read.
pub const RELEASE_JSON_MAX: usize = 2 * 1024 * 1024;
/// Largest checksum file read.
pub const SUMS_MAX: usize = 64 * 1024;
/// Largest program downloaded (the release file is about 3 MB).
pub const PROGRAM_MAX: u64 = 32 * 1024 * 1024;
/// Release notes are cut to this many characters.
pub const NOTES_MAX_CHARS: usize = 20_000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Time limit of a check (the API answer).
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// Time limit of each download.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
/// Time limit of a `--version` run.
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);
/// Version of the format of `state.json`.
const STATE_FORMAT: u32 = 1;
/// The cross-process lock file, in the tools directory. [`YtdlpManager::prune`] never removes it.
const LOCK_FILE: &str = ".lock";

/// Who keeps yt-dlp up to date (`drafts.video_ytdlp_updates`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdateMode {
    /// Administrators install releases from Settings.
    #[default]
    Managed,
    /// Somebody else (a package manager, a new image); Simmer only uses the configured program.
    External,
}

impl UpdateMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "managed" => Some(Self::Managed),
            "external" => Some(Self::External),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::External => "external",
        }
    }
}

/// How often the server checks for a new release by itself (`drafts.video_ytdlp_check`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheckEvery {
    /// Never: only when an administrator presses "Check for updates".
    #[default]
    Off,
    Daily,
    Weekly,
}

impl CheckEvery {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "off" => Some(Self::Off),
            "daily" => Some(Self::Daily),
            "weekly" => Some(Self::Weekly),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
        }
    }

    /// The time between two checks; `None` when off.
    pub fn interval(self) -> Option<chrono::Duration> {
        match self {
            Self::Off => None,
            Self::Daily => Some(chrono::Duration::days(1)),
            Self::Weekly => Some(chrono::Duration::days(7)),
        }
    }
}

/// How a check was started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckBy {
    /// An administrator pressed "Check for updates". A record without `by` (written before the
    /// scheduled check existed) was always this.
    #[default]
    Admin,
    /// The scheduled check (`drafts.video_ytdlp_check`).
    Schedule,
}

/// When the next scheduled check is due: one interval after the last check (pressed or
/// scheduled, failed or not), and never before `not_before` (the start delay of this process).
/// `None` when the schedule is off. A last check whose time cannot be read counts as none; one
/// in the future (the clock was set back) counts as made `now`.
pub fn next_check_at(every: CheckEvery, last_at: Option<&str>, now: DateTime<Utc>, not_before: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let interval = every.interval()?;
    let last = last_at.and_then(|a| DateTime::parse_from_rfc3339(a).ok()).map(|a| a.with_timezone(&Utc).min(now));
    Some(match last {
        Some(at) => (at + interval).max(not_before),
        None => not_before,
    })
}

/// Is a scheduled check due at `now` ([`next_check_at`])?
pub fn check_due(every: CheckEvery, last_at: Option<&str>, now: DateTime<Utc>, not_before: DateTime<Utc>) -> bool {
    next_check_at(every, last_at, now, not_before).is_some_and(|at| at <= now)
}

/// The timing of the scheduler of a serving process ([`YtdlpManager::start_schedule`]).
#[derive(Debug, Clone, Copy)]
pub struct ScheduleTiming {
    /// No scheduled check before this long after the start, so a server that restarts again
    /// and again asks GitHub at most once per interval anyway.
    pub start_delay: Duration,
    /// Up to this much more, chosen at random at each start.
    pub jitter: Duration,
    /// How often the scheduler looks whether a check is due (and at the setting).
    pub tick: Duration,
}

impl Default for ScheduleTiming {
    fn default() -> Self {
        Self { start_delay: Duration::from_secs(10 * 60), jitter: Duration::from_secs(20 * 60), tick: Duration::from_secs(60) }
    }
}

/// Is `v` a release version: `YYYY.MM.DD`, optionally `.N` (1 to 6 digits)?
pub fn valid_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    let digits = |s: &str, min: usize, max: usize| (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    match parts.as_slice() {
        [y, m, d] => digits(y, 4, 4) && digits(m, 2, 2) && digits(d, 2, 2),
        [y, m, d, n] => digits(y, 4, 4) && digits(m, 2, 2) && digits(d, 2, 2) && digits(n, 1, 6),
        _ => false,
    }
}

/// Order of two versions; `None` when one of them is not a version.
pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let key = |v: &str| -> Option<Vec<u64>> {
        if !valid_version(v) {
            return None;
        }
        let mut k: Vec<u64> = v.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        k.resize(4, 0);
        Some(k)
    };
    Some(key(a)?.cmp(&key(b)?))
}

// ----- upstream -------------------------------------------------------------------------------

/// Where releases come from. Only [`Upstream::official`] in a real server; tests point it at a
/// local stub ([`Upstream::for_tests`]).
#[derive(Debug, Clone)]
pub struct Upstream {
    /// The API address of the latest release.
    pub latest_api: String,
    /// `<base><version>/<file>` is a release file.
    pub download_base: String,
    /// `<base><version>` is the release page shown to the administrator.
    pub page_base: String,
    pub allowed_hosts: Vec<String>,
    /// Plain HTTP allowed (tests only).
    pub allow_http: bool,
    /// The release key the checksum file must be signed with (armored), besides the additional
    /// key of the manager: [`signature::BUILTIN_KEY`] unless a test replaces it.
    release_key: std::borrow::Cow<'static, str>,
}

impl Upstream {
    pub fn official() -> Self {
        Self {
            latest_api: format!("https://api.github.com/repos/{OFFICIAL_REPO}/releases/latest"),
            download_base: format!("https://github.com/{OFFICIAL_REPO}/releases/download/"),
            page_base: format!("https://github.com/{OFFICIAL_REPO}/releases/tag/"),
            allowed_hosts: OFFICIAL_HOSTS.iter().map(|h| h.to_string()).collect(),
            allow_http: false,
            release_key: signature::BUILTIN_KEY.into(),
        }
    }

    /// Nowhere: every request fails at once. What a test build starts with, so that no test
    /// reaches GitHub (or installs a real copy into a shared data directory) unless it sets an
    /// upstream itself.
    pub fn unreachable() -> Self {
        Self::for_tests("http://127.0.0.1:9")
    }

    /// A stub on `http://127.0.0.1:<port>`: `/latest`, `/download/<version>/<file>`.
    pub fn for_tests(base: &str) -> Self {
        let host = url::Url::parse(base).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        Self {
            latest_api: format!("{base}/latest"),
            download_base: format!("{base}/download/"),
            page_base: format!("{base}/tag/"),
            allowed_hosts: vec![host],
            allow_http: true,
            release_key: signature::BUILTIN_KEY.into(),
        }
    }

    /// The same upstream with another key in the place of yt-dlp's release key (tests, whose
    /// releases are signed with a test key).
    #[cfg(any(test, feature = "testing"))]
    pub fn with_release_key(mut self, armored: &str) -> Self {
        self.release_key = armored.to_string().into();
        self
    }

    fn allowed(&self, u: &url::Url) -> bool {
        let scheme_ok = u.scheme() == "https" || (self.allow_http && u.scheme() == "http");
        scheme_ok && u.host_str().is_some_and(|h| self.allowed_hosts.iter().any(|a| a.eq_ignore_ascii_case(h))) && u.username().is_empty() && u.password().is_none()
    }

    fn client(&self, timeout: Duration) -> AppResult<reqwest::Client> {
        let up = self.clone();
        let policy = reqwest::redirect::Policy::custom(move |attempt| {
            // `previous` holds the first address too: N entries means N - 1 redirects so far
            if attempt.previous().len() > MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if up.allowed(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("redirect to a host that is not allowed")
            }
        });
        reqwest::Client::builder()
            .user_agent(concat!("simmer/", env!("CARGO_PKG_VERSION"), " (yt-dlp updater)"))
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(timeout)
            .redirect(policy)
            .https_only(!self.allow_http)
            .build()
            .map_err(|e| AppError::Internal(format!("http client: {e}")))
    }

    async fn get(&self, client: &reqwest::Client, url: &str, accept: &str) -> AppResult<reqwest::Response> {
        let parsed = url::Url::parse(url).map_err(|_| AppError::Internal(format!("bad release address {url}")))?;
        if !self.allowed(&parsed) {
            return Err(AppError::Internal(format!("release address not allowed: {url}")));
        }
        let resp = client.get(parsed).header(reqwest::header::ACCEPT, accept).send().await.map_err(|e| {
            let why = if e.is_timeout() {
                "the request took too long".to_string()
            } else if e.is_redirect() {
                "it redirected somewhere that is not allowed".to_string()
            } else if e.is_connect() {
                "it could not be reached".to_string()
            } else {
                "the request failed".to_string()
            };
            tracing::warn!(url, error = %e, "yt-dlp release request failed");
            AppError::BadGateway(format!("GitHub did not answer: {why}"))
        })?;
        if !resp.status().is_success() {
            tracing::warn!(url, status = %resp.status(), "yt-dlp release request refused");
            return Err(AppError::BadGateway(format!("GitHub answered {} for {}", resp.status().as_u16(), resp.url().path())));
        }
        Ok(resp)
    }

    /// The body, at most `cap` bytes (more is an error).
    async fn read_capped(mut resp: reqwest::Response, cap: usize, what: &str) -> AppResult<Vec<u8>> {
        if resp.content_length().is_some_and(|l| l > cap as u64) {
            return Err(AppError::BadGateway(format!("{what} is larger than {cap} bytes")));
        }
        let mut out = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| AppError::BadGateway(format!("{what} could not be read: {e}")))? {
            if out.len() + chunk.len() > cap {
                return Err(AppError::BadGateway(format!("{what} is larger than {cap} bytes")));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }

    /// The latest stable release.
    pub async fn latest(&self) -> AppResult<Release> {
        let client = self.client(CHECK_TIMEOUT)?;
        let resp = self.get(&client, &self.latest_api, "application/vnd.github+json").await?;
        let body = Self::read_capped(resp, RELEASE_JSON_MAX, "the release information").await?;
        let v: Value = serde_json::from_slice(&body).map_err(|_| AppError::BadGateway("the release information is not JSON".into()))?;
        self.release_from(&v)
    }

    fn release_from(&self, v: &Value) -> AppResult<Release> {
        let tag = v["tag_name"].as_str().unwrap_or("").trim();
        if !valid_version(tag) {
            return Err(AppError::BadGateway(format!("the latest release has a version this server does not accept ({:?})", tag.chars().take(40).collect::<String>())));
        }
        if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
            return Err(AppError::BadGateway("the latest release is marked as a draft or a pre-release".into()));
        }
        let published_at = v["published_at"].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&chrono::Utc).to_rfc3339());
        Ok(Release { version: tag.to_string(), published_at, notes: clean_notes(v["body"].as_str().unwrap_or("")), url: format!("{}{tag}", self.page_base) })
    }

    /// The expected SHA-256 of [`ASSET`] in `version`, from a checksum file whose signature
    /// verifies with the release key or the key file `extra` ([`signature::verify_sums`]).
    async fn expected_sha256(&self, client: &reqwest::Client, version: &str, extra: Option<&Path>) -> AppResult<String> {
        let resp = self.get(client, &format!("{}{version}/{SUMS_ASSET}", self.download_base), "application/octet-stream").await?;
        let body = Self::read_capped(resp, SUMS_MAX, "the checksum file").await?;
        let refused = |r: signature::Refusal| AppError::Unprocessable { message: r.message().to_string(), reason: "ytdlp_signature_refused", path: None };
        // never the checksum alone: no signature, no update
        let sig = match self.get(client, &format!("{}{version}/{}", self.download_base, signature::SIG_ASSET), "application/octet-stream").await {
            Ok(resp) => Self::read_capped(resp, signature::SIG_MAX, "the signature file").await,
            Err(e) => Err(e),
        };
        let sig = sig.map_err(|e| {
            tracing::warn!(version, error = %e, "yt-dlp: the signature of the checksum file could not be downloaded");
            refused(signature::Refusal::Missing)
        })?;
        let (sums, key, extra) = (body.clone(), self.release_key.to_string(), extra.map(Path::to_path_buf));
        let verified = tokio::task::spawn_blocking(move || signature::verify_sums(&sums, &sig, &key, extra.as_deref()))
            .await
            .map_err(|e| AppError::Internal(format!("signature check task failed: {e}")))?;
        match verified {
            Ok(fp) => tracing::info!(version, key = %fp, "yt-dlp: the checksum file's signature verifies"),
            Err(r) => {
                tracing::warn!(version, refusal = %r, "yt-dlp: update refused");
                return Err(refused(r));
            }
        }
        let text = String::from_utf8_lossy(&body);
        sha_for(&text, ASSET).ok_or_else(|| AppError::BadGateway(format!("the checksum file of {version} has no line for {ASSET}")))
    }
}

/// The SHA-256 of `name` in a `sha256sum` style file (`<hex>  <name>`, or `*<name>`).
pub fn sha_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let (hex, file) = (it.next()?, it.next()?);
        let file = file.strip_prefix('*').unwrap_or(file);
        (file == name && it.next().is_none() && hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
    })
}

/// Release notes as plain text: control characters other than line ends and tabs removed,
/// cut to [`NOTES_MAX_CHARS`].
fn clean_notes(s: &str) -> String {
    let cleaned: String = s.replace("\r\n", "\n").chars().filter(|c| !c.is_control() || *c == '\n' || *c == '\t').collect();
    let mut out: String = cleaned.chars().take(NOTES_MAX_CHARS).collect();
    if cleaned.chars().count() > NOTES_MAX_CHARS {
        out.push_str("\n…");
    }
    out
}

/// A stable release.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Release {
    pub version: String,
    pub published_at: Option<String>,
    /// Plain text (Markdown as written by the project); never HTML for the page.
    pub notes: String,
    pub url: String,
}

// ----- state ----------------------------------------------------------------------------------

/// A copy of yt-dlp: the bundled program or one managed version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Selection {
    Bundled,
    Managed(String),
}

impl TryFrom<String> for Selection {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        if s == "bundled" {
            Ok(Self::Bundled)
        } else if valid_version(&s) {
            Ok(Self::Managed(s))
        } else {
            Err(format!("not a yt-dlp version: {s:?}"))
        }
    }
}

impl From<Selection> for String {
    fn from(s: Selection) -> String {
        match s {
            Selection::Bundled => "bundled".into(),
            Selection::Managed(v) => v,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Installed {
    pub sha256: String,
    pub installed_at: String,
    #[serde(default)]
    pub installed_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CheckRecord {
    pub at: String,
    pub latest: Option<Release>,
    pub error: Option<String>,
    /// Who started it. Missing in a `state.json` of an older version: an administrator. An
    /// older version reading this field ignores it (no change of [`STATE_FORMAT`]).
    #[serde(default)]
    pub by: CheckBy,
}

/// The last update or restore, as the administrator is told about it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActionRecord {
    /// `update` or `restore`.
    pub action: String,
    pub at: String,
    pub ok: bool,
    pub message: String,
    pub version: Option<String>,
    #[serde(default)]
    pub by: Option<String>,
}

/// `state.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub format: u32,
    pub active: Selection,
    pub previous: Option<Selection>,
    #[serde(default)]
    pub installed: BTreeMap<String, Installed>,
    #[serde(default)]
    pub last_check: Option<CheckRecord>,
    #[serde(default)]
    pub last_action: Option<ActionRecord>,
}

impl Default for State {
    fn default() -> Self {
        Self { format: STATE_FORMAT, active: Selection::Bundled, previous: None, installed: BTreeMap::new(), last_check: None, last_action: None }
    }
}

// ----- the job --------------------------------------------------------------------------------

/// What a running update is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Checking,
    Downloading,
    Verifying,
    Testing,
    Activating,
}

#[derive(Debug, Clone, Default)]
struct Job {
    running: Option<Running>,
}

#[derive(Debug, Clone)]
struct Running {
    action: &'static str,
    step: Step,
    version: Option<String>,
    bytes: u64,
    total: Option<u64>,
    started_at: String,
}

/// A running update, from [`YtdlpManager::start_update`] to its end. Dropping it ends the job:
/// an outcome is recorded if [`JobGuard::finish`] did not record one (the task panicked or was
/// dropped), then the job is cleared, then the ticket is released, in that order, so a job has
/// always recorded its outcome before it ends ([`YtdlpManager::status`]).
struct JobGuard {
    me: Arc<YtdlpManager>,
    by: Option<String>,
    finished: bool,
    // last: fields drop after `Drop::drop`, in this order, so the ticket goes after all of it
    ticket: Ticket,
}

impl JobGuard {
    fn start(me: Arc<YtdlpManager>, ticket: Ticket, by: Option<String>) -> Self {
        me.set_running(Running { action: "update", step: Step::Checking, version: None, bytes: 0, total: None, started_at: now() });
        Self { me, by, finished: false, ticket }
    }

    fn running_version(&self) -> Option<String> {
        self.me.job.lock().unwrap_or_else(|e| e.into_inner()).running.as_ref().and_then(|r| r.version.clone())
    }

    /// Record how the update ended; the job ends when the guard is dropped right after.
    fn finish(mut self, r: AppResult<(String, bool)>) {
        let by = self.by.clone();
        let rec = match &r {
            Ok((v, changed)) => {
                let message = if *changed { format!("yt-dlp {v} is installed and used from now on.") } else { format!("yt-dlp {v} is already the latest release; nothing was changed.") };
                tracing::info!(version = %v, changed, by = by.as_deref().unwrap_or(""), "yt-dlp: update finished");
                ActionRecord { action: "update".into(), at: now(), ok: true, message, version: Some(v.clone()), by }
            }
            Err(e) => {
                tracing::warn!(error = %e, by = by.as_deref().unwrap_or(""), "yt-dlp: update failed; the copy in use is unchanged");
                ActionRecord { action: "update".into(), at: now(), ok: false, message: format!("The update failed, and the yt-dlp in use was not changed: {e}"), version: self.running_version(), by }
            }
        };
        self.me.record(|s| s.last_action = Some(rec));
        self.finished = true;
    }
}

impl Drop for JobGuard {
    // may run while a panic unwinds: nothing here may panic (poisoned locks are taken anyway)
    fn drop(&mut self) {
        if !self.finished {
            let by = self.by.clone();
            tracing::warn!(by = by.as_deref().unwrap_or(""), "yt-dlp: the update stopped unexpectedly; the copy in use is unchanged");
            let rec = ActionRecord {
                action: "update".into(),
                at: now(),
                ok: false,
                message: "The update stopped unexpectedly, and the yt-dlp in use was not changed.".into(),
                version: self.running_version(),
                by,
            };
            self.me.record(|s| s.last_action = Some(rec));
        }
        self.me.job.lock().unwrap_or_else(|e| e.into_inner()).running = None;
    }
}

// ----- the manager ----------------------------------------------------------------------------

/// The yt-dlp copies of this server (module docs). One per process, kept across settings
/// changes.
pub struct YtdlpManager {
    root: PathBuf,
    mode: UpdateMode,
    upstream: RwLock<Upstream>,
    state: RwLock<State>,
    /// Why the managed copy in `state.active` is not used (missing, changed, state unreadable).
    problem: RwLock<Option<String>>,
    /// Held (shared) by every yt-dlp run; old copies are removed only when it is free. Within
    /// this process; [`LOCK_FILE`] does the same between processes.
    files: Arc<tokio::sync::RwLock<()>>,
    /// One update or restore at a time.
    busy: Arc<tokio::sync::Mutex<()>>,
    /// One change of `state.json` at a time (read, change, write, swap), and a read of a
    /// `state.json` another process wrote.
    writing: Mutex<()>,
    /// The `state.json` this manager last read or wrote (`None`: there was none).
    seen: Mutex<Option<Stamp>>,
    job: Mutex<Job>,
    /// `--version` of programs Simmer did not install, by path, size and change time.
    probes: Mutex<BTreeMap<PathBuf, (u64, Option<SystemTime>, Result<String, String>)>>,
    /// The scheduled check of this process: `None` until [`Self::start_schedule`] (only the
    /// HTTP server calls it), then the earliest time of a scheduled check.
    schedule: Mutex<Option<DateTime<Utc>>>,
    timing: RwLock<ScheduleTiming>,
    /// `drafts.video_ytdlp_extra_key`: a file with one more key a release may be signed with.
    extra_key: RwLock<Option<PathBuf>>,
}

impl std::fmt::Debug for YtdlpManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("YtdlpManager").field("root", &self.root).field("mode", &self.mode).finish()
    }
}

/// Which program a yt-dlp run uses, held for the length of the run.
pub struct Lease {
    pub path: PathBuf,
    pub source: Selection,
    _files: tokio::sync::OwnedRwLockReadGuard<()>,
    /// [`LOCK_FILE`] held shared while a managed copy runs, so no process removes it; `None` for
    /// the bundled program. The lock belongs to this open file and goes with it.
    _lock: Option<std::fs::File>,
}

/// Permission to update or restore; only one exists at a time.
pub struct Ticket(#[allow(dead_code)] tokio::sync::OwnedMutexGuard<()>);

/// Sole access to the managed copies, in this process and in every other one: no yt-dlp run
/// holds them. Copies are removed only while one is held.
struct Exclusive {
    _files: tokio::sync::OwnedRwLockWriteGuard<()>,
    _lock: std::fs::File,
}

/// Why [`YtdlpManager::try_exclusive`] gave no [`Exclusive`].
enum NotExclusive {
    /// A video is being read, in this process or in another one.
    InUse,
    /// The lock file cannot be opened or locked.
    Failed(String),
}

/// What tells one `state.json` from another, without reading it.
///
/// Every write of `state.json` is a new file renamed over the old one, so the file's identity
/// (device and inode, on unix) changes with every write. Identity alone is not enough: the inode
/// of a file that was just replaced is free and may be given to the next new file. So length and
/// modification time (nanoseconds on current file systems) are compared too; they also catch a
/// file edited in place by hand. Taken from the open file before the rename (a rename does not
/// change any of these), so a manager knows its own writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl Stamp {
    fn of(m: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            len: m.len(),
            modified: m.modified().ok(),
            #[cfg(unix)]
            dev: m.dev(),
            #[cfg(unix)]
            ino: m.ino(),
        }
    }

    /// The `state.json` at `path` now; `None` when there is none or it cannot be looked at.
    fn at(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().map(|m| Self::of(&m))
    }
}

/// The directory of the managed copies.
pub fn tools_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("tools").join("yt-dlp")
}

/// Open (and create, private) the lock file of `root`. Every lock taken opens its own file: an
/// `flock` belongs to one open file, so two of them conflict even within one process.
fn open_lock_file(root: &Path) -> std::io::Result<std::fs::File> {
    mkdir_private(root)?;
    let mut o = std::fs::OpenOptions::new();
    o.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(root.join(LOCK_FILE))
}

/// Read `state.json` below `root`: its stamp and the state, or why it is not used (the
/// message Settings shows). No file is the default state.
fn read_state_file(root: &Path) -> (Option<Stamp>, Result<State, String>) {
    use std::io::Read as _;
    let unreadable = |e: &dyn std::fmt::Display| format!("{}/state.json could not be read ({e}); the bundled yt-dlp is used", root.display());
    let mut f = match std::fs::File::open(root.join("state.json")) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (None, Ok(State::default())),
        Err(e) => return (None, Err(unreadable(&e))),
    };
    // the stamp of the file that is read, not of whatever is at the path a moment later
    let stamp = f.metadata().ok().map(|m| Stamp::of(&m));
    let mut bytes = Vec::new();
    if let Err(e) = f.read_to_end(&mut bytes) {
        return (stamp, Err(unreadable(&e)));
    }
    let state = match serde_json::from_slice::<State>(&bytes) {
        Ok(s) if s.format == STATE_FORMAT => Ok(s),
        Ok(s) => Err(format!("{}/state.json has format {}, which this version does not read; the bundled yt-dlp is used", root.display(), s.format)),
        Err(e) => Err(unreadable(&e)),
    };
    (stamp, state)
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn sha256_file(p: &Path) -> std::io::Result<String> {
    use std::io::Read as _;
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

#[cfg(unix)]
fn mkdir_private(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p)
}

#[cfg(not(unix))]
fn mkdir_private(p: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(p)
}

fn sync_dir(p: &Path) {
    if let Ok(d) = std::fs::File::open(p) {
        let _ = d.sync_all();
    }
}

impl YtdlpManager {
    /// The copies below `<data directory>/tools/yt-dlp`, checked: the active managed copy must
    /// still be there with the hash it was installed with.
    pub fn open(data_dir: &Path, mode: UpdateMode) -> Self {
        let root = tools_dir(data_dir);
        let (stamp, read) = read_state_file(&root);
        let (state, problem) = match read {
            Ok(s) => {
                let problem = Self::active_problem(&root, mode, &s);
                (s, problem)
            }
            Err(p) => (State::default(), Some(p)),
        };
        if let Some(p) = &problem {
            tracing::warn!(problem = %p, "yt-dlp: the installed copy is not used");
        }
        Self {
            root,
            mode,
            upstream: RwLock::new(if cfg!(any(test, feature = "testing")) { Upstream::unreachable() } else { Upstream::official() }),
            state: RwLock::new(state),
            problem: RwLock::new(problem),
            files: Arc::new(tokio::sync::RwLock::new(())),
            busy: Arc::new(tokio::sync::Mutex::new(())),
            writing: Mutex::new(()),
            seen: Mutex::new(stamp),
            job: Mutex::new(Job::default()),
            probes: Mutex::new(BTreeMap::new()),
            schedule: Mutex::new(None),
            timing: RwLock::new(ScheduleTiming::default()),
            extra_key: RwLock::new(None),
        }
    }

    /// The additional key file a release may be signed with (`drafts.video_ytdlp_extra_key`);
    /// `None`: only yt-dlp's release key. Read at every update, so a file put right is used at
    /// the next one.
    pub fn set_extra_key(&self, path: Option<PathBuf>) {
        *self.extra_key.write().unwrap_or_else(|e| e.into_inner()) = path;
    }

    fn extra_key(&self) -> Option<PathBuf> {
        self.extra_key.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Why the active managed copy of `state` may not run (missing, changed, not recorded);
    /// `None` when it may, or when no managed copy is active or used.
    fn active_problem(root: &Path, mode: UpdateMode, state: &State) -> Option<String> {
        match &state.active {
            Selection::Managed(v) if mode == UpdateMode::Managed => Self::check_copy(root, state, v).err(),
            _ => None,
        }
    }

    /// Has another process written `state.json` since this manager last read or wrote it? The
    /// stamp now, when it has. One `metadata` call.
    fn state_changed(&self) -> Option<Option<Stamp>> {
        let now = Stamp::at(&self.root.join("state.json"));
        (now != *self.seen.lock().unwrap_or_else(|e| e.into_inner())).then_some(now)
    }

    /// Read `state.json` again after another process changed it, and use it the way
    /// [`Self::open`] does, hash check included. A file this version does not read changes
    /// nothing; that is logged once for each such file.
    fn reload_state(&self) {
        // no `update_state` or `record` of this manager in between: a change of its own is
        // never lost, and its own write is never taken for another process's
        let _w = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let (stamp, read) = read_state_file(&self.root);
        // a file that is there but cannot be opened: remembered too, so it is reported once
        let stamp = stamp.or_else(|| Stamp::at(&self.root.join("state.json")));
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if stamp == *seen {
            return; // another lease of this manager read it first
        }
        *seen = stamp;
        drop(seen);
        match read {
            Ok(s) => {
                let problem = Self::active_problem(&self.root, self.mode, &s);
                tracing::info!(active = %String::from(s.active.clone()), "yt-dlp: state.json was changed by another process; it is used from now on");
                if let Some(p) = &problem {
                    tracing::warn!(problem = %p, "yt-dlp: the installed copy is not used");
                }
                *self.state.write().unwrap_or_else(|e| e.into_inner()) = s;
                *self.problem.write().unwrap_or_else(|e| e.into_inner()) = problem;
            }
            Err(p) => tracing::warn!(problem = %p, "yt-dlp: state.json was changed by another process and cannot be used; the copy chosen before is kept"),
        }
    }

    /// Releases from somewhere else (tests).
    #[cfg(any(test, feature = "testing"))]
    pub fn set_upstream(&self, u: Upstream) {
        *self.upstream.write().unwrap_or_else(|e| e.into_inner()) = u;
    }

    /// Another timing for the scheduler (tests).
    #[cfg(any(test, feature = "testing"))]
    pub fn set_schedule_timing(&self, t: ScheduleTiming) {
        *self.timing.write().unwrap_or_else(|e| e.into_inner()) = t;
    }

    pub fn schedule_timing(&self) -> ScheduleTiming {
        *self.timing.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn mode(&self) -> UpdateMode {
        self.mode
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn program_of(root: &Path, version: &str) -> PathBuf {
        root.join("versions").join(version).join(ASSET)
    }

    /// The managed copy of `version` is there and has the hash it was installed with.
    fn check_copy(root: &Path, state: &State, version: &str) -> Result<(), String> {
        let Some(rec) = state.installed.get(version) else {
            return Err(format!("yt-dlp {version} is not recorded as installed; the bundled yt-dlp is used"));
        };
        match sha256_file(&Self::program_of(root, version)) {
            Ok(sha) if sha == rec.sha256 => Ok(()),
            Ok(_) => Err(format!("the installed yt-dlp {version} was changed on disk; it is not run, and the bundled yt-dlp is used. Update again or restore the previous version.")),
            Err(e) => Err(format!("the installed yt-dlp {version} cannot be read ({e}); the bundled yt-dlp is used. Update again or restore the previous version.")),
        }
    }

    pub fn state(&self) -> State {
        self.state.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn problem(&self) -> Option<String> {
        self.problem.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The managed copy to use, if any (before comparing it with the bundled one).
    fn managed_active(&self) -> Option<(String, PathBuf)> {
        if self.mode != UpdateMode::Managed || self.problem().is_some() {
            return None;
        }
        match &self.state().active {
            Selection::Managed(v) => Some((v.clone(), Self::program_of(&self.root, v))),
            Selection::Bundled => None,
        }
    }

    /// Which program to run and why, for `base` (the configured program, `drafts.video_ytdlp`).
    async fn choose(&self, base: Option<&Path>) -> Option<(PathBuf, Selection, Option<String>)> {
        if let Some((v, path)) = self.managed_active() {
            // gone when it was removed by hand; for a run this is asked under the lock file
            // ([`Self::lease`]), so a copy that is there now stays there for the whole run
            if path.is_file() {
                let newer_bundled = match base {
                    Some(b) => self.probe(b).await.ok().filter(|bv| compare_versions(bv, &v) == Some(std::cmp::Ordering::Greater)),
                    None => None,
                };
                match newer_bundled {
                    Some(bv) => {
                        let why = format!("The bundled yt-dlp ({bv}) is newer than the installed copy ({v}), so the bundled one is used.");
                        return base.map(|b| (b.to_path_buf(), Selection::Bundled, Some(why)));
                    }
                    None => return Some((path, Selection::Managed(v), None)),
                }
            }
        }
        base.map(|b| (b.to_path_buf(), Selection::Bundled, None))
    }

    /// The program for one yt-dlp run. Held until the run ends, so its file is not removed
    /// under it by a later update, of this process or of another one.
    pub async fn lease(&self, base: &Path) -> Lease {
        // Protect selection itself: pruning may otherwise remove the chosen file before
        // this run acquires its lease.
        let guard = self.files.clone().read_owned().await;
        let bundled = |guard| Lease { path: base.to_path_buf(), source: Selection::Bundled, _files: guard, _lock: None };
        let changed = if self.mode == UpdateMode::Managed { self.state_changed() } else { None };
        if matches!(changed, Some(None)) {
            // state.json is gone (removed by hand): the bundled program, nothing to lock
            self.reload_state();
        }
        // the lock file before the choice, so the copy chosen is there under the lock; none
        // (and nothing written) when the bundled program is used anyway
        let early = if self.managed_active().is_some() || matches!(changed, Some(Some(_))) { Some(self.lock_shared().await) } else { None };
        if matches!(changed, Some(Some(_))) {
            self.reload_state();
        }
        let Some((path, source, _)) = self.choose(Some(base)).await else {
            return bundled(guard);
        };
        if source == Selection::Bundled {
            return Lease { path, source, _files: guard, _lock: None };
        }
        let lock = match early {
            Some(l) => l,
            None => {
                // a copy made active in this process since the look above (an update
                // finishing, another lease reading state.json): lock now, look again
                let l = self.lock_shared().await;
                if l.is_ok() && !path.is_file() {
                    return bundled(guard);
                }
                l
            }
        };
        match lock {
            Ok(f) => Lease { path, source, _files: guard, _lock: Some(f) },
            Err(why) => {
                tracing::warn!(error = %why, "yt-dlp: the lock file cannot be used, so the installed copy is not run; this video is read with the bundled yt-dlp");
                bundled(guard)
            }
        }
    }

    /// [`LOCK_FILE`] held shared, waited for on a blocking thread (as `GitRepo::lock` does).
    /// Waits only while a process removes copies.
    async fn lock_shared(&self) -> Result<std::fs::File, String> {
        let root = self.root.clone();
        let path = root.join(LOCK_FILE);
        tokio::task::spawn_blocking(move || -> std::io::Result<std::fs::File> {
            let f = open_lock_file(&root)?;
            f.lock_shared()?;
            Ok(f)
        })
        .await
        .map_err(|e| format!("lock task failed: {e}"))?
        .map_err(|e| format!("cannot lock {}: {e}", path.display()))
    }

    /// Sole access to the copies, or why not; never waits. Removing a copy needs it.
    fn try_exclusive(&self) -> Result<Exclusive, NotExclusive> {
        let Ok(files) = self.files.clone().try_write_owned() else {
            return Err(NotExclusive::InUse);
        };
        let path = self.root.join(LOCK_FILE);
        let f = open_lock_file(&self.root).map_err(|e| NotExclusive::Failed(format!("cannot open {}: {e}", path.display())))?;
        match f.try_lock() {
            Ok(()) => Ok(Exclusive { _files: files, _lock: f }),
            Err(std::fs::TryLockError::WouldBlock) => Err(NotExclusive::InUse),
            Err(std::fs::TryLockError::Error(e)) => Err(NotExclusive::Failed(format!("cannot lock {}: {e}", path.display()))),
        }
    }

    /// `--version` of a program Simmer did not install, remembered until the file changes.
    async fn probe(&self, path: &Path) -> Result<String, String> {
        let meta = tokio::fs::metadata(path).await.map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
        let key = (meta.len(), meta.modified().ok());
        if let Some((len, at, r)) = self.probes.lock().unwrap_or_else(|e| e.into_inner()).get(path)
            && (*len, *at) == key
        {
            return r.clone();
        }
        let r = program_version(path, &["--version"], VERSION_TIMEOUT).await.map(|out| out.lines().next().unwrap_or("").trim().chars().take(100).collect::<String>());
        self.probes.lock().unwrap_or_else(|e| e.into_inner()).insert(path.to_path_buf(), (key.0, key.1, r.clone()));
        r
    }

    /// The remembered `--version` of `path`, if it was asked since the file last changed; never
    /// runs anything. One `metadata` call.
    fn probed(&self, path: &Path) -> Option<String> {
        let meta = std::fs::metadata(path).ok()?;
        let key = (meta.len(), meta.modified().ok());
        match self.probes.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
            Some((len, at, Ok(v))) if (*len, *at) == key => Some(v.clone()),
            _ => None,
        }
    }

    /// Write `state.json` (temporary file, sync, rename, sync the directory), then use it.
    /// Called with `writing` held.
    fn persist(&self, next: State) -> AppResult<()> {
        mkdir_private(&self.root).map_err(|e| AppError::Internal(format!("cannot create {}: {e}", self.root.display())))?;
        let tmp = self.root.join(format!(".state.json.{}", uuid::Uuid::new_v4().simple()));
        let write = || -> std::io::Result<Stamp> {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            f.write_all(serde_json::to_string_pretty(&next).map_err(std::io::Error::other)?.as_bytes())?;
            f.write_all(b"\n")?;
            f.sync_all()?;
            // before the rename, which changes none of it: what is at the path afterwards may
            // already be another process's
            let stamp = Stamp::of(&f.metadata()?);
            std::fs::rename(&tmp, self.root.join("state.json"))?;
            sync_dir(&self.root);
            Ok(stamp)
        };
        let stamp = match write() {
            Ok(s) => s,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(AppError::Internal(format!("cannot write {}/state.json: {e}", self.root.display())));
            }
        };
        // its own write is not read back as another process's change
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(stamp);
        *self.state.write().unwrap_or_else(|e| e.into_inner()) = next;
        Ok(())
    }

    /// Change the state and save it. Callers that switch copies hold a [`Ticket`].
    fn update_state(&self, f: impl FnOnce(&mut State)) -> AppResult<()> {
        let _w = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = self.state();
        f(&mut next);
        self.persist(next)
    }

    /// Record a check or an outcome. When `state.json` cannot be written (a read-only data
    /// directory) it is still shown until the next start, so the administrator learns what
    /// happened; the copies in use are never switched this way.
    fn record(&self, f: impl FnOnce(&mut State)) {
        let _w = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = self.state();
        f(&mut next);
        if let Err(e) = self.persist(next.clone()) {
            tracing::warn!(error = %e, "yt-dlp: could not be recorded in state.json; kept until the next start");
            *self.state.write().unwrap_or_else(|e| e.into_inner()) = next;
        }
    }

    /// Permission to update or restore, or 409 while another one runs.
    pub fn try_begin(&self) -> AppResult<Ticket> {
        self.busy.clone().try_lock_owned().map(Ticket).map_err(|_| AppError::Conflict("an update of yt-dlp is already running; wait for it to finish".into()))
    }

    fn refuse_external(&self) -> AppResult<()> {
        if self.mode == UpdateMode::External {
            return Err(AppError::Conflict(
                "yt-dlp is managed outside Simmer on this server (drafts.video_ytdlp_updates = external): update it the way it was installed, for example with a new image or the system's package manager".into(),
            ));
        }
        Ok(())
    }

    // ----- check ----------------------------------------------------------------------------

    /// Ask for the latest release and remember the answer (also a failure): "Check for updates".
    pub async fn check(&self) -> AppResult<Release> {
        self.check_by(CheckBy::Admin).await
    }

    /// [`Self::check`], recorded as started by `by`.
    pub async fn check_by(&self, by: CheckBy) -> AppResult<Release> {
        let up = self.upstream.read().unwrap_or_else(|e| e.into_inner()).clone();
        let r = up.latest().await;
        let rec = match &r {
            Ok(rel) => CheckRecord { at: now(), latest: Some(rel.clone()), error: None, by },
            Err(e) => CheckRecord { at: now(), latest: self.state().last_check.and_then(|c| c.latest), error: Some(e.to_string()), by },
        };
        self.record(|s| s.last_check = Some(rec));
        match &r {
            Ok(rel) => tracing::info!(latest = %rel.version, by = ?by, "yt-dlp: checked for a new release"),
            Err(e) if by == CheckBy::Schedule => tracing::info!(error = %e, "yt-dlp: the scheduled check failed; the next one is due after the usual interval"),
            Err(_) => {}
        }
        r
    }

    // ----- the scheduled check --------------------------------------------------------------

    /// Mark this process as the one that schedules checks, with its start delay; the earliest
    /// time of a scheduled check. Called once by the HTTP server ([`crate::server::background`]);
    /// a process that never calls it never checks by itself.
    pub fn start_schedule(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        let t = self.schedule_timing();
        let jitter_ms = u64::try_from(t.jitter.as_millis()).unwrap_or(u64::MAX);
        let extra = if jitter_ms == 0 { 0 } else { (uuid::Uuid::new_v4().as_u128() as u64) % (jitter_ms + 1) };
        let delay = t.start_delay + Duration::from_millis(extra);
        let at = now + chrono::Duration::from_std(delay).unwrap_or(chrono::Duration::hours(1));
        *self.schedule.lock().unwrap_or_else(|e| e.into_inner()) = Some(at);
        at
    }

    /// The earliest time of a scheduled check, `None` when this process does not schedule.
    pub fn schedule_start(&self) -> Option<DateTime<Utc>> {
        *self.schedule.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// When the next scheduled check is due in this process: `None` when it does not schedule,
    /// the setting is off, or video links are off (`usable`).
    pub fn next_scheduled(&self, every: CheckEvery, usable: bool, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let not_before = self.schedule_start()?;
        if !usable {
            return None;
        }
        let last = self.state().last_check.map(|c| c.at);
        next_check_at(every, last.as_deref(), now, not_before)
    }

    /// One look of the scheduler: check when the schedule is on, video links are usable
    /// (`base`: `drafts.video_ytdlp` when video links are available, else `None`), no update or
    /// restore runs, and a check is due. Never downloads anything. `None` when nothing was
    /// asked; else the outcome of the check.
    pub async fn scheduled_tick(&self, every: CheckEvery, base: Option<&Path>, now: DateTime<Utc>) -> Option<AppResult<Release>> {
        let not_before = self.schedule_start()?;
        let base = base?;
        let last = self.state().last_check.map(|c| c.at);
        if !check_due(every, last.as_deref(), now, not_before) {
            return None;
        }
        // an update or a restore runs: the next look checks again
        if self.busy.try_lock().is_err() {
            return None;
        }
        let r = self.check_by(CheckBy::Schedule).await;
        // so that the marker of Settings knows the version in use without running anything on
        // a page load ([`Self::known_update`]); contacts nobody
        let _ = self.probe(base).await;
        Some(r)
    }

    /// Ask the bundled program's `--version` once (remembered until the file changes) when a
    /// check has found a release, so the marker of Settings and the sentence of a failed video
    /// read ([`Self::known_update`]) also work after a restart, before anybody opens the
    /// section. Only in the process that schedules; runs the local program, contacts nobody.
    pub async fn remember_version_in_use(&self, base: &Path) {
        if self.schedule_start().is_none() || self.state().last_check.and_then(|c| c.latest).is_none() {
            return;
        }
        let _ = self.probe(base).await;
    }

    /// The version in use, without running a program: the active managed copy, or the bundled
    /// program's remembered `--version` (and the bundled one when it is newer, as
    /// [`Self::choose`] decides). `None` when it is not known without running something.
    fn version_in_use_known(&self, base: &Path) -> Option<String> {
        let bundled = self.probed(base);
        if let Some((v, path)) = self.managed_active()
            && path.is_file()
        {
            return Some(match bundled {
                Some(bv) if compare_versions(&bv, &v) == Some(std::cmp::Ordering::Greater) => bv,
                _ => v,
            });
        }
        bundled
    }

    /// The release newer than the version in use that the last check found, if any: what the
    /// marker of Settings and the message of a failed video read say. Runs nothing and asks
    /// nobody; reads `state.json` again when another process changed it.
    pub fn known_update(&self, base: Option<&Path>) -> Option<String> {
        let base = base?;
        if self.state_changed().is_some() {
            self.reload_state();
        }
        let latest = self.state().last_check?.latest?.version;
        let in_use = self.version_in_use_known(base)?;
        (compare_versions(&in_use, &latest) == Some(std::cmp::Ordering::Less)).then_some(latest)
    }

    /// The sentence added to a failed video read when a newer release is known. Asks nobody
    /// and runs nothing: only the recorded check and a version in use already known
    /// ([`Self::known_update`]).
    pub fn failure_hint(&self, base: &Path) -> Option<String> {
        let latest = self.known_update(Some(base))?;
        Some(match self.mode {
            UpdateMode::Managed => format!("A newer yt-dlp ({latest}) is available; an administrator can install it in Settings, Video import tools."),
            UpdateMode::External => format!("A newer yt-dlp ({latest}) is available; it should be updated the way it was installed."),
        })
    }

    // ----- update ---------------------------------------------------------------------------

    /// Start installing the latest release in the background; follow it with [`Self::status`].
    pub fn start_update(self: &Arc<Self>, base: Option<PathBuf>, by: Option<String>) -> AppResult<()> {
        self.refuse_external()?;
        if base.is_none() {
            return Err(AppError::Conflict("video links are off on this server (drafts.video_ytdlp is not set), so yt-dlp is not updated".into()));
        }
        let ticket = self.try_begin()?;
        let job = JobGuard::start(self.clone(), ticket, by);
        // the guard goes into the task before it first runs: however the task ends (finished,
        // panicked, dropped by a runtime shutting down), the job ends with it
        tokio::spawn(async move {
            let r = job.me.run_update(&job.ticket, base.as_deref()).await;
            job.finish(r);
        });
        Ok(())
    }

    fn set_running(&self, r: Running) {
        self.job.lock().unwrap_or_else(|e| e.into_inner()).running = Some(r);
    }

    fn step(&self, f: impl FnOnce(&mut Running)) {
        if let Some(r) = self.job.lock().unwrap_or_else(|e| e.into_inner()).running.as_mut() {
            f(r);
        }
    }

    /// The version of the copy in use, as far as it is known.
    async fn version_in_use(&self, base: Option<&Path>) -> Option<String> {
        match self.choose(base).await? {
            (_, Selection::Managed(v), _) => Some(v),
            (p, Selection::Bundled, _) => self.probe(&p).await.ok(),
        }
    }

    /// The update itself: `(version, whether anything changed)`.
    async fn run_update(&self, _ticket: &Ticket, base: Option<&Path>) -> AppResult<(String, bool)> {
        let up = self.upstream.read().unwrap_or_else(|e| e.into_inner()).clone();
        let rel = self.check().await?;
        let v = rel.version.clone();
        self.step(|r| r.version = Some(v.clone()));
        if let Some(cur) = self.version_in_use(base).await
            && compare_versions(&cur, &v).is_some_and(|o| o != std::cmp::Ordering::Less)
        {
            return Ok((cur, false));
        }

        mkdir_private(&self.root.join("versions")).map_err(|e| AppError::Internal(format!("cannot create {}/versions: {e}", self.root.display())))?;
        let staging = self.root.join(format!("staging-{}", uuid::Uuid::new_v4().simple()));
        mkdir_private(&staging).map_err(|e| AppError::Internal(format!("cannot create a staging directory in {}: {e}", self.root.display())))?;
        let r = self.download_and_install(&up, &v, &staging).await;
        let _ = std::fs::remove_dir_all(&staging);
        let sha = r?;

        self.step(|r| r.step = Step::Activating);
        // the copy in use becomes the previous one; a copy that failed its check at start, or
        // the same version installed again, does not
        let previous = self.choose(base).await.map(|(_, selection, _)| selection);
        let new = Selection::Managed(v.clone());
        self.update_state(|s| {
            s.previous = previous.clone().filter(|p| *p != new);

            s.active = new.clone();
            s.installed.insert(v.clone(), Installed { sha256: sha, installed_at: now(), installed_by: None });
            let keep = [Some(s.active.clone()), s.previous.clone()];
            s.installed.retain(|k, _| keep.contains(&Some(Selection::Managed(k.clone()))));
        })?;
        *self.problem.write().unwrap_or_else(|e| e.into_inner()) = None;
        self.prune();
        Ok((v, true))
    }

    /// Download, check and try the program; move it to `versions/<version>/`. The hash.
    async fn download_and_install(&self, up: &Upstream, v: &str, staging: &Path) -> AppResult<String> {
        self.step(|r| r.step = Step::Downloading);
        let client = up.client(DOWNLOAD_TIMEOUT)?;
        let expected = up.expected_sha256(&client, v, self.extra_key().as_deref()).await?;
        let mut resp = up.get(&client, &format!("{}{v}/{ASSET}", up.download_base), "application/octet-stream").await?;
        let total = resp.content_length();
        if total.is_some_and(|t| t > PROGRAM_MAX) {
            return Err(AppError::BadGateway(format!("the program file is larger than {PROGRAM_MAX} bytes")));
        }
        self.step(|r| r.total = total);
        let file = staging.join(ASSET);
        let mut out = open_new_file(&file).await.map_err(|e| AppError::Internal(format!("cannot write {}: {e}", file.display())))?;
        let mut hasher = Sha256::new();
        let mut got: u64 = 0;
        while let Some(chunk) = resp.chunk().await.map_err(|e| AppError::BadGateway(format!("the download broke off: {e}")))? {
            got += chunk.len() as u64;
            if got > PROGRAM_MAX {
                return Err(AppError::BadGateway(format!("the program file is larger than {PROGRAM_MAX} bytes")));
            }
            hasher.update(&chunk);
            out.write_all(&chunk).await.map_err(|e| AppError::Internal(format!("cannot write {}: {e}", file.display())))?;
            self.step(|r| r.bytes = got);
        }
        out.sync_all().await.map_err(|e| AppError::Internal(format!("cannot write {}: {e}", file.display())))?;
        drop(out);

        self.step(|r| r.step = Step::Verifying);
        let sha = hex::encode(hasher.finalize());
        if sha != expected {
            return Err(AppError::BadGateway(format!("the downloaded file does not match the release's checksum (expected {expected}, got {sha}); it was not run")));
        }

        self.step(|r| r.step = Step::Testing);
        set_mode(&file, 0o755).map_err(|e| AppError::Internal(format!("cannot make {} runnable: {e}", file.display())))?;
        let reported = program_version(&file, &["--ignore-config", "--version"], VERSION_TIMEOUT).await.map_err(|e| AppError::Unprocessable {
            message: format!("the downloaded yt-dlp {v} did not run here: {e}"),
            reason: "ytdlp_test_failed",
            path: None,
        })?;
        let reported = reported.lines().next().unwrap_or("").trim().to_string();
        if reported != v {
            return Err(AppError::Unprocessable {
                message: format!("the downloaded yt-dlp says it is version {:?}, not {v}", reported.chars().take(40).collect::<String>()),
                reason: "ytdlp_test_failed",
                path: None,
            });
        }

        // into place: versions/<version>/ is never changed once it exists
        let dest = self.root.join("versions").join(v);
        if dest.exists() {
            match sha256_file(&dest.join(ASSET)) {
                Ok(s) if s == sha => return Ok(sha),
                _ => {
                    // a broken copy of the same version (not active, or the check at start
                    // would have refused it): replaced, but never under a run of it, here or
                    // in another process
                    let _sole = self.try_exclusive().map_err(|why| match why {
                        NotExclusive::InUse => AppError::Conflict(format!("a broken copy of yt-dlp {v} must be replaced, but a video is being read right now; try again when it is done")),
                        NotExclusive::Failed(e) => AppError::Internal(e),
                    })?;
                    std::fs::remove_dir_all(&dest).map_err(|e| AppError::Internal(format!("cannot remove {}: {e}", dest.display())))?;
                    std::fs::rename(staging, &dest).map_err(|e| AppError::Internal(format!("cannot move the new yt-dlp into {}: {e}", dest.display())))?;
                    sync_dir(&self.root.join("versions"));
                    return Ok(sha);
                }
            }
        }
        std::fs::rename(staging, &dest).map_err(|e| AppError::Internal(format!("cannot move the new yt-dlp into {}: {e}", dest.display())))?;
        sync_dir(&self.root.join("versions"));
        Ok(sha)
    }

    /// Remove copies that are neither active nor previous, and staging directories left by a
    /// crash, when no yt-dlp run holds the files, in this process or in another one. Called
    /// with a [`Ticket`] held. Never removes [`LOCK_FILE`] or `state.json`.
    fn prune(&self) {
        let _sole = match self.try_exclusive() {
            Ok(x) => x,
            Err(NotExclusive::InUse) => {
                tracing::info!("yt-dlp: old copies are kept for now, a video is being read");
                return;
            }
            Err(NotExclusive::Failed(e)) => {
                tracing::warn!(error = %e, "yt-dlp: old copies are kept for now, the lock file cannot be used");
                return;
            }
        };
        let s = self.state();
        let keep: Vec<String> = [Some(s.active), s.previous].into_iter().flatten().filter_map(|x| if let Selection::Managed(v) = x { Some(v) } else { None }).collect();
        if let Ok(rd) = std::fs::read_dir(self.root.join("versions")) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if !keep.contains(&name) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        if let Ok(rd) = std::fs::read_dir(&self.root) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with("staging-") {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }

    // ----- restore --------------------------------------------------------------------------

    /// Make the previous copy the active one (and the active one the previous one).
    pub async fn restore(&self, base: Option<&Path>, by: Option<String>) -> AppResult<()> {
        self.refuse_external()?;
        let _ticket = self.try_begin()?;
        let s = self.state();
        let Some(target) = s.previous.clone() else {
            return Err(AppError::Conflict("there is no previous version of yt-dlp to restore".into()));
        };
        match &target {
            Selection::Managed(v) => {
                if let Err(why) = Self::check_copy(&self.root, &s, v) {
                    return Err(AppError::Conflict(format!("the previous version cannot be restored: {why}")));
                }
            }
            Selection::Bundled => {
                if base.is_none() {
                    return Err(AppError::Conflict("the bundled yt-dlp cannot be restored: drafts.video_ytdlp is not set".into()));
                }
            }
        }
        let label = match &target {
            Selection::Managed(v) => format!("yt-dlp {v}"),
            Selection::Bundled => "the bundled yt-dlp".to_string(),
        };
        // a copy that failed its check at start is not kept as "previous"
        let broken = self.problem().is_some();
        // a bundled program newer than the restored copy is used instead of it ([`Self::choose`])
        let newer_bundled = match (&target, base) {
            (Selection::Managed(v), Some(b)) => self.probe(b).await.ok().filter(|bv| compare_versions(bv, v) == Some(std::cmp::Ordering::Greater)),
            _ => None,
        };
        let message = match newer_bundled {
            Some(bv) => format!("Restored {label}, but the bundled yt-dlp ({bv}) is newer, so the bundled one is still used."),
            None => format!("Restored {label}; it is used from now on."),
        };
        self.update_state(|st| {
            st.previous = if broken { None } else { Some(st.active.clone()) };
            st.active = target.clone();
            st.last_action = Some(ActionRecord { action: "restore".into(), at: now(), ok: true, message: message.clone(), version: if let Selection::Managed(v) = &target { Some(v.clone()) } else { None }, by: by.clone() });
        })?;
        *self.problem.write().unwrap_or_else(|e| e.into_inner()) = None;
        tracing::info!(to = %String::from(target), by = by.as_deref().unwrap_or(""), "yt-dlp: previous version restored");
        Ok(())
    }

    // ----- status ---------------------------------------------------------------------------

    /// What Settings shows. `base`: `drafts.video_ytdlp`.
    pub async fn status(&self, base: Option<&Path>) -> Value {
        // the job before the state: a job records its outcome before it ends, so an ended job
        // is never shown with the outcome of the one before
        let running = self.job.lock().unwrap_or_else(|e| e.into_inner()).running.clone();
        let s = self.state();
        let bundled = match base {
            Some(b) => {
                let r = self.probe(b).await;
                json!({ "path": b.display().to_string(), "version": r.as_ref().ok(), "error": r.as_ref().err() })
            }
            None => Value::Null,
        };
        let chosen = self.choose(base).await;
        let active = match &chosen {
            Some((p, Selection::Managed(v), _)) => json!({ "source": "managed", "version": v, "path": p.display().to_string() }),
            Some((p, Selection::Bundled, _)) => json!({ "source": "bundled", "version": bundled["version"], "path": p.display().to_string() }),
            None => Value::Null,
        };
        let note = chosen.as_ref().and_then(|c| c.2.clone());
        let in_use = active["version"].as_str().map(str::to_string);
        let latest = s.last_check.as_ref().and_then(|c| c.latest.clone());
        let update_available = match (&latest, &in_use) {
            (Some(l), Some(cur)) => compare_versions(cur, &l.version) == Some(std::cmp::Ordering::Less),
            (Some(_), None) => active.is_object(),
            _ => false,
        };
        let previous = s.previous.as_ref().filter(|_| self.mode == UpdateMode::Managed).map(|p| match p {
            Selection::Managed(v) => json!({ "source": "managed", "version": v }),
            Selection::Bundled => json!({ "source": "bundled", "version": bundled["version"] }),
        });
        let job = match &running {
            Some(r) => json!({ "state": "running", "action": r.action, "step": r.step, "version": r.version, "bytes": r.bytes, "total": r.total, "started_at": r.started_at }),
            None => json!({ "state": "idle" }),
        };
        let deno = deno_info(self).await;
        let managed = self.mode == UpdateMode::Managed;
        let extra = self.extra_key();
        let extra_key = match extra.as_deref().map(signature::read_key_file) {
            None => Value::Null,
            Some(Ok(k)) => json!({ "fingerprint": signature::fingerprint(&k), "problem": null }),
            Some(Err(r)) => json!({ "fingerprint": null, "problem": r.message() }),
        };
        json!({
            "enabled": base.is_some(),
            "mode": self.mode.as_str(),
            "active": active,
            "note": note,
            "bundled": bundled,
            "managed_dir": self.root.display().to_string(),
            "previous": previous,
            "problem": self.problem().filter(|_| managed),
            "last_check": s.last_check,
            "latest": latest,
            "update_available": update_available,
            "last_action": s.last_action,
            "job": job,
            "can_update": managed && running.is_none() && base.is_some(),
            "can_restore": managed && running.is_none() && previous.is_some(),
            "deno": deno,
            "release_keys": { "builtin": signature::BUILTIN_FINGERPRINT, "extra": extra_key },
            "limits": { "program_max_bytes": PROGRAM_MAX, "release_json_max_bytes": RELEASE_JSON_MAX, "notes_max_chars": NOTES_MAX_CHARS, "max_redirects": MAX_REDIRECTS },
        })
    }
}

/// Deno, the JavaScript runtime yt-dlp needs for YouTube: where it is on the `PATH` and its
/// version. Simmer never updates it.
async fn deno_info(m: &YtdlpManager) -> Value {
    let Some(path) = find_on_path("deno") else {
        return json!({ "path": null, "version": null });
    };
    let v = m.probe(&path).await.ok().map(|l| l.split_whitespace().nth(1).unwrap_or(&l).to_string());
    json!({ "path": path.display().to_string(), "version": v })
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

async fn open_new_file(p: &Path) -> std::io::Result<tokio::fs::File> {
    let mut o = tokio::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    o.mode(0o600);
    o.open(p).await
}

#[cfg(unix)]
fn set_mode(p: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) -> std::io::Result<()> {
    Ok(())
}

/// The environment variables a yt-dlp run gets, when they are set: where programs (Deno), the
/// home and cache directories and temporary files are, the language, and how the network is
/// reached (proxy, certificates).
pub const PROGRAM_ENV: &[&str] = &[
    "PATH", "HOME", "LANG", "LC_ALL", "LC_CTYPE", "TZ", "TMPDIR", "XDG_CACHE_HOME", "DENO_DIR",
    "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY", "http_proxy", "https_proxy", "all_proxy", "no_proxy",
    "SSL_CERT_FILE", "SSL_CERT_DIR", "REQUESTS_CA_BUNDLE",
];

/// Give `cmd` only [`PROGRAM_ENV`] of the server's environment. yt-dlp is a program from the
/// internet, updated from Settings: it never sees the server's own settings (`SIMMER_*`, the
/// database address, keys), neither in its trial run nor when it reads a video.
pub fn program_env(cmd: &mut tokio::process::Command) {
    cmd.env_clear();
    for k in PROGRAM_ENV {
        if let Some(v) = std::env::var_os(k) {
            cmd.env(k, v);
        }
    }
}

/// Most output kept of a `--version` run, each of stdout and stderr: a version is one short line.
const VERSION_OUTPUT_MAX: usize = 4096;

/// Run `path args` the way a video is read ([`run::run_capped`]: no shell, stdin closed, its own
/// process group killed when the run ends, output read with a cap of [`VERSION_OUTPUT_MAX`]),
/// inside `timeout`; its standard output.
async fn program_version(path: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new(path);
    // never the server's own settings for a program that was just downloaded
    program_env(&mut cmd);
    cmd.args(args);
    match run::run_capped(&mut cmd, timeout, VERSION_OUTPUT_MAX).await {
        Err(run::RunError::Spawn(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(format!("it may not be run ({e}); is the data directory mounted with noexec?")),
        Err(run::RunError::Spawn(e)) => Err(format!("it could not be started ({e})")),
        Err(run::RunError::TimedOut) => Err(format!("it did not answer within {} seconds", timeout.as_secs())),
        Ok(f) => match f.status {
            Err(e) => Err(format!("it could not be run ({e})")),
            Ok(st) if st.success() => Ok(String::from_utf8_lossy(&f.stdout).to_string()),
            Ok(st) => {
                let err = String::from_utf8_lossy(&f.stderr);
                let line = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().chars().take(200).collect::<String>();
                Err(format!("it ended with {st}{}", if line.is_empty() { String::new() } else { format!(": {line}") }))
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lease_waits_for_file_protection_before_selecting() {
        let dir = tempfile::tempdir().unwrap();
        let manager = Arc::new(YtdlpManager::open(dir.path(), UpdateMode::Managed));
        let version = "2026.12.20";
        let path = YtdlpManager::program_of(manager.root(), version);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "placeholder").unwrap();
        manager.update_state(|s| s.active = Selection::Managed(version.into())).unwrap();
        let writer = manager.files.clone().write_owned().await;
        let base = dir.path().join("bundled");
        let mut pending = Box::pin(manager.lease(&base));
        // Poll selection while pruning owns the files. It must not retain the old path.
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut pending).await.is_err());
        manager.update_state(|s| s.active = Selection::Bundled).unwrap();
        std::fs::remove_file(path).unwrap();
        drop(writer);
        let lease = pending.await;
        assert_eq!(lease.source, Selection::Bundled);
        assert_eq!(lease.path, base);
    }

    /// A managed copy of `version` on disk, recorded with its hash and active.
    fn install(m: &YtdlpManager, version: &str) -> PathBuf {
        let path = YtdlpManager::program_of(m.root(), version);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("#!/bin/sh\necho {version}\n")).unwrap();
        let sha = sha256_file(&path).unwrap();
        m.update_state(|s| {
            s.active = Selection::Managed(version.into());
            s.installed.insert(version.into(), Installed { sha256: sha, installed_at: now(), installed_by: None });
        })
        .unwrap();
        path
    }

    #[tokio::test]
    async fn a_lease_of_the_bundled_program_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("bundled");
        let m = YtdlpManager::open(dir.path(), UpdateMode::Managed);
        let lease = m.lease(&base).await;
        assert_eq!((lease.source.clone(), lease.path.clone()), (Selection::Bundled, base.clone()));
        drop(lease);
        assert!(!m.root().exists(), "no lock file, no directory");

        // external: a managed copy is there and active, but not used, and not locked
        let path = install(&m, "2026.12.20");
        let ext = YtdlpManager::open(dir.path(), UpdateMode::External);
        let lease = ext.lease(&base).await;
        assert_eq!(lease.source, Selection::Bundled);
        assert!(path.is_file());
        assert!(!m.root().join(LOCK_FILE).exists(), "no lock file");
    }

    #[tokio::test]
    async fn a_lock_file_that_cannot_be_used_means_the_bundled_program() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("bundled");
        let m = YtdlpManager::open(dir.path(), UpdateMode::Managed);
        let path = install(&m, "2026.12.20");
        // a directory where the lock file belongs: it cannot be opened
        std::fs::create_dir_all(m.root().join(LOCK_FILE)).unwrap();
        let lease = m.lease(&base).await;
        assert_eq!((lease.source.clone(), lease.path.clone()), (Selection::Bundled, base.clone()), "never an unprotected managed copy");
        drop(lease);
        // and once it can be used, the managed copy runs under it
        std::fs::remove_dir(m.root().join(LOCK_FILE)).unwrap();
        let lease = m.lease(&base).await;
        assert_eq!((lease.source.clone(), lease.path.clone()), (Selection::Managed("2026.12.20".into()), path));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(m.root().join(LOCK_FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // held shared: sole access is refused until the run ends
        assert!(matches!(m.try_exclusive(), Err(NotExclusive::InUse)));
        drop(lease);
        assert!(m.try_exclusive().is_ok());
    }

    #[tokio::test]
    async fn a_state_written_by_another_manager_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("bundled");
        let a = YtdlpManager::open(dir.path(), UpdateMode::Managed);
        let b = YtdlpManager::open(dir.path(), UpdateMode::Managed);
        let first = install(&b, "2026.12.20");
        assert_eq!(a.lease(&base).await.path, first, "a follows b without a restart");
        let second = install(&b, "2027.01.10");
        assert_eq!(a.lease(&base).await.path, second);
        // a copy that fails its check is not run, as at start
        let third = install(&b, "2027.02.01");
        std::fs::write(&third, "changed").unwrap();
        assert_eq!(a.lease(&base).await.source, Selection::Bundled);
        assert!(a.problem().unwrap().contains("changed on disk"), "{:?}", a.problem());
        // and a good one clears the problem
        install(&b, "2027.03.01");
        assert_eq!(a.lease(&base).await.source, Selection::Managed("2027.03.01".into()));
        assert_eq!(a.problem(), None);
        // a state.json of a format this version does not read changes nothing
        std::fs::write(a.root().join("state.json"), r#"{"format":2,"active":"bundled","previous":null}"#).unwrap();
        for _ in 0..2 {
            assert_eq!(a.lease(&base).await.source, Selection::Managed("2027.03.01".into()));
        }
        assert_eq!(a.state().active, Selection::Managed("2027.03.01".into()));
        // its own writes are not read back
        let before = *a.seen.lock().unwrap();
        a.record(|s| s.last_check = None);
        assert_ne!(*a.seen.lock().unwrap(), before);
        assert_eq!(a.state_changed(), None);
        // the directory removed by hand: the bundled program, and nothing is created again
        std::fs::remove_dir_all(a.root()).unwrap();
        assert_eq!(a.lease(&base).await.source, Selection::Bundled);
        assert!(!a.root().exists());
    }

    #[tokio::test]
    async fn a_job_that_panics_still_ends_with_an_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("bundled");
        let m = Arc::new(YtdlpManager::open(dir.path(), UpdateMode::Managed));
        let job = JobGuard::start(m.clone(), m.try_begin().unwrap(), Some("alex".into()));
        m.step(|r| r.version = Some("2026.12.20".into()));
        let v = m.status(Some(&base)).await;
        assert_eq!((v["job"]["state"].as_str(), v["can_update"].as_bool()), (Some("running"), Some(false)), "{v}");
        let r = tokio::spawn(async move {
            let _job = job;
            panic!("a bug in the update");
        })
        .await;
        assert!(r.unwrap_err().is_panic());
        let v = m.status(Some(&base)).await;
        assert_eq!((v["job"]["state"].as_str(), v["can_update"].as_bool()), (Some("idle"), Some(true)), "{v}");
        let a = &v["last_action"];
        assert_eq!((a["action"].as_str(), a["ok"].as_bool(), a["version"].as_str(), a["by"].as_str()), (Some("update"), Some(false), Some("2026.12.20"), Some("alex")), "{v}");
        assert_eq!(a["message"], "The update stopped unexpectedly, and the yt-dlp in use was not changed.");
        assert!(m.try_begin().is_ok(), "the ticket is released");
    }

    #[test]
    fn a_job_dropped_by_a_runtime_shutting_down_ends_too() {
        let dir = tempfile::tempdir().unwrap();
        let m = Arc::new(YtdlpManager::open(dir.path(), UpdateMode::Managed));
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let job = JobGuard::start(m.clone(), m.try_begin().unwrap(), None);
        rt.spawn(async move {
            let _job = job;
            std::future::pending::<()>().await;
        });
        drop(rt);
        assert!(m.job.lock().unwrap().running.is_none());
        assert_eq!(m.state().last_action.map(|a| a.ok), Some(false));
        assert!(m.try_begin().is_ok());
    }

    #[tokio::test]
    async fn a_job_that_finishes_records_what_it_did() {
        let dir = tempfile::tempdir().unwrap();
        let m = Arc::new(YtdlpManager::open(dir.path(), UpdateMode::Managed));
        type Outcome = AppResult<(String, bool)>;
        let cases: [(Outcome, bool, String); 3] = [
            (Ok(("2026.12.20".into(), true)), true, "yt-dlp 2026.12.20 is installed and used from now on.".into()),
            (Ok(("2026.12.20".into(), false)), true, "yt-dlp 2026.12.20 is already the latest release; nothing was changed.".into()),
            (Err(AppError::BadGateway("GitHub did not answer".into())), false, format!("The update failed, and the yt-dlp in use was not changed: {}", AppError::BadGateway("GitHub did not answer".into()))),
        ];
        for (r, ok, message) in cases {
            let job = JobGuard::start(m.clone(), m.try_begin().unwrap(), Some("alex".into()));
            m.step(|r| r.version = Some("2027.01.10".into()));
            assert!(m.try_begin().is_err(), "one at a time");
            job.finish(r);
            let a = m.state().last_action.unwrap();
            assert_eq!((a.action.as_str(), a.ok, a.message.as_str(), a.by.as_deref()), ("update", ok, message.as_str(), Some("alex")));
            assert_eq!(a.version.as_deref(), Some(if ok { "2026.12.20" } else { "2027.01.10" }));
            assert!(m.job.lock().unwrap().running.is_none());
            assert!(m.try_begin().is_ok());
        }
    }

    /// A shell script at `dir/name`, runnable.
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// Is the process gone (or a zombie nobody reaped)? Looked at up to 50 times, 50 ms apart.
    async fn gone(pid: &str) -> bool {
        for _ in 0..50 {
            match std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())) {
                Err(_) => return true,
                Ok(stat) if stat.rsplit(')').next().unwrap_or("").trim_start().starts_with(['Z', 'X']) => return true,
                Ok(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        false
    }

    #[tokio::test]
    async fn a_version_run_that_is_given_up_leaves_no_process_behind() {
        // the program starts a child and both hang; the caller gives up the run (as a request
        // that is abandoned does) before the time limit
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("child.pid");
        let prog = script(dir.path(), "hangs", &format!("sleep 300 &\necho $! > '{}'\nsleep 300", pid.display()));
        // boxed, so that dropping it drops the run itself
        let mut run = Box::pin(program_version(&prog, &["--version"], Duration::from_secs(300)));
        for _ in 0..200 {
            if std::fs::read_to_string(&pid).is_ok_and(|p| !p.trim().is_empty()) {
                break;
            }
            let _ = tokio::time::timeout(Duration::from_millis(20), &mut run).await;
        }
        let child = std::fs::read_to_string(&pid).expect("the program started its child");
        drop(run);
        assert!(gone(&child).await, "the child {child} of an abandoned version run is still running");

        // and on the time limit
        let pid2 = dir.path().join("child2.pid");
        let prog = script(dir.path(), "hangs2", &format!("sleep 300 &\necho $! > '{}'\nsleep 300", pid2.display()));
        let e = program_version(&prog, &["--version"], Duration::from_secs(1)).await.unwrap_err();
        assert_eq!(e, "it did not answer within 1 seconds");
        assert!(gone(&std::fs::read_to_string(&pid2).unwrap()).await);
    }

    #[tokio::test]
    async fn a_version_run_keeps_at_most_the_cap_of_its_output() {
        let dir = tempfile::tempdir().unwrap();
        // 4 MiB on stdout, more than any version line
        let prog = script(dir.path(), "talks", "head -c 4194304 /dev/zero | tr '\\0' x");
        let out = program_version(&prog, &["--version"], Duration::from_secs(60)).await.unwrap();
        assert_eq!(out.len(), VERSION_OUTPUT_MAX);
        let prog = script(dir.path(), "fails", "head -c 4194304 /dev/zero | tr '\\0' y >&2\nexit 3");
        let e = program_version(&prog, &["--version"], Duration::from_secs(60)).await.unwrap_err();
        assert!(e.starts_with("it ended with exit status: 3: ") && e.len() < 300, "{e}");
        let prog = script(dir.path(), "ok", "echo 2026.12.20");
        assert_eq!(program_version(&prog, &["--version"], Duration::from_secs(60)).await.unwrap(), "2026.12.20\n");
    }

    #[test]
    fn versions() {
        for ok in ["2026.12.06", "2026.12.06.1", "2025.01.15.232913"] {
            assert!(valid_version(ok), "{ok}");
        }
        for bad in ["", "v2026.12.06", "2026.12", "2026.1.06", "2026.12.06.1234567", "2026.12.06-1", "../2026.12.06", "2026.12.06/x", "2026.12.06.", "２０２６.12.06", "bundled"] {
            assert!(!valid_version(bad), "{bad}");
        }
        use std::cmp::Ordering::*;
        assert_eq!(compare_versions("2026.12.06", "2026.12.20"), Some(Less));
        assert_eq!(compare_versions("2026.12.06.1", "2026.12.06"), Some(Greater));
        assert_eq!(compare_versions("2026.12.06", "2026.12.06.0"), Some(Equal));
        assert_eq!(compare_versions("2027.01.01", "2026.12.31.5"), Some(Greater));
        assert_eq!(compare_versions("x", "2026.12.06"), None);
    }

    #[test]
    fn selection_round_trip() {
        assert_eq!(serde_json::to_value(Selection::Bundled).unwrap(), json!("bundled"));
        assert_eq!(serde_json::from_value::<Selection>(json!("2026.12.06")).unwrap(), Selection::Managed("2026.12.06".into()));
        assert!(serde_json::from_value::<Selection>(json!("../../bin/sh")).is_err());
    }

    #[test]
    fn a_scheduled_check_is_due_one_interval_after_the_last_one() {
        let t = |s: &str| DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc);
        let start = t("2026-12-10T08:00:00Z");
        let not_before = t("2026-12-10T08:20:00Z");
        // off: never
        assert_eq!(next_check_at(CheckEvery::Off, None, start, not_before), None);
        assert!(!check_due(CheckEvery::Off, Some("2020-01-01T00:00:00Z"), start, not_before));
        // never checked: after the start delay, not before
        assert_eq!(next_check_at(CheckEvery::Daily, None, start, not_before), Some(not_before));
        assert!(!check_due(CheckEvery::Daily, None, start, not_before));
        assert!(check_due(CheckEvery::Daily, None, not_before, not_before));
        // a check (pressed or scheduled, failed or not) counts from its time
        let last = Some("2026-12-10T07:00:00Z");
        let now = t("2026-12-10T09:00:00Z");
        assert_eq!(next_check_at(CheckEvery::Daily, last, now, not_before), Some(t("2026-12-11T07:00:00Z")));
        assert_eq!(next_check_at(CheckEvery::Weekly, last, now, not_before), Some(t("2026-12-17T07:00:00Z")));
        assert!(!check_due(CheckEvery::Daily, last, t("2026-12-11T06:59:59Z"), not_before));
        assert!(check_due(CheckEvery::Daily, last, t("2026-12-11T07:00:00Z"), not_before));
        // a restart right after a long pause: due, but only after the start delay of this process
        assert_eq!(next_check_at(CheckEvery::Daily, Some("2026-11-01T00:00:00Z"), start, not_before), Some(not_before));
        // a time that cannot be read is no check; one in the future counts as now
        assert_eq!(next_check_at(CheckEvery::Daily, Some("yesterday"), now, not_before), Some(not_before));
        assert_eq!(next_check_at(CheckEvery::Daily, Some("2030-01-01T00:00:00Z"), now, not_before), Some(now + chrono::Duration::days(1)));
    }

    #[test]
    fn the_setting_takes_three_words() {
        for (s, e) in [("off", CheckEvery::Off), ("daily", CheckEvery::Daily), (" weekly ", CheckEvery::Weekly)] {
            assert_eq!(CheckEvery::parse(s), Some(e));
            assert_eq!(CheckEvery::parse(e.as_str()), Some(e));
        }
        assert_eq!(CheckEvery::parse("hourly"), None);
        assert_eq!(CheckEvery::default(), CheckEvery::Off);
    }

    #[test]
    fn who_started_a_check_is_kept_and_older_state_files_still_load() {
        // a state.json of the version before: no `by`, so the check was pressed
        let old = r#"{"format":1,"active":"bundled","previous":null,"last_check":{"at":"2026-12-09T10:00:00Z","latest":null,"error":"GitHub did not answer"}}"#;
        let s: State = serde_json::from_str(old).unwrap();
        assert_eq!(s.last_check.as_ref().unwrap().by, CheckBy::Admin);
        // written with `by`, in the same format
        let mut s2 = s.clone();
        s2.last_check.as_mut().unwrap().by = CheckBy::Schedule;
        let text = serde_json::to_string(&s2).unwrap();
        assert!(text.contains(r#""by":"schedule""#) && text.contains(r#""format":1"#), "{text}");
        assert_eq!(serde_json::from_str::<State>(&text).unwrap(), s2);
        // a field this version does not know (as the version before reads ours) is no error
        let newer = old.replace(r#""error":"GitHub did not answer""#, r#""error":null,"by":"schedule","origin":"later""#);
        assert!(serde_json::from_str::<State>(&newer).is_ok());
    }

    #[test]
    fn checksum_lines() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let sums = format!("{a}  yt-dlp.exe\n{b}  yt-dlp\n{a}  yt-dlp_linux\n");
        assert_eq!(sha_for(&sums, "yt-dlp"), Some("b".repeat(64)));
        assert_eq!(sha_for(&format!("{a} *yt-dlp\n"), "yt-dlp"), Some(a.clone()));
        assert_eq!(sha_for(&format!("{}  yt-dlp\n", "a".repeat(63)), "yt-dlp"), None);
        assert_eq!(sha_for(&format!("{a}  yt-dlp extra\n"), "yt-dlp"), None);
        assert_eq!(sha_for("", "yt-dlp"), None);
    }

    #[test]
    fn upstream_hosts() {
        let up = Upstream::official();
        assert!(up.allowed(&url::Url::parse("https://objects.githubusercontent.com/x").unwrap()));
        assert!(up.allowed(&url::Url::parse("https://GitHub.com/yt-dlp").unwrap()));
        assert!(!up.allowed(&url::Url::parse("http://github.com/yt-dlp").unwrap()), "plain http");
        assert!(!up.allowed(&url::Url::parse("https://github.com.example.org/").unwrap()));
        assert!(!up.allowed(&url::Url::parse("https://user@github.com/").unwrap()));
        assert!(!up.allowed(&url::Url::parse("https://example.org/").unwrap()));
    }

    #[test]
    fn release_answer() {
        let up = Upstream::official();
        let r = up.release_from(&json!({"tag_name": "2026.12.20", "body": "Fixes\r\n- one\u{7}", "published_at": "2026-12-20T10:00:00Z", "html_url": "https://evil.example.org/"})).unwrap();
        assert_eq!(r.version, "2026.12.20");
        assert_eq!(r.notes, "Fixes\n- one");
        assert_eq!(r.url, "https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.20", "the page address is built here, never taken from the answer");
        assert!(up.release_from(&json!({"tag_name": "../../x"})).is_err());
        assert!(up.release_from(&json!({"tag_name": "2026.12.20", "prerelease": true})).is_err());
        let long = up.release_from(&json!({"tag_name": "2026.12.20", "body": "x".repeat(NOTES_MAX_CHARS + 10)})).unwrap();
        assert_eq!(long.notes.chars().count(), NOTES_MAX_CHARS + 2);
    }
}
