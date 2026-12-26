//! A small wrapper around the `git` CLI for the application-owned clone.
//!
//! # Coordination
//!
//! All access to the clone goes through [`GitRepo::lock`]. The returned
//! [`LockedRepo`] holds two locks for its whole lifetime:
//!
//! * an in-process tokio mutex, so tasks in one process queue fairly, and
//! * an OS-level exclusive `flock` on a lock file *beside* the clone
//!   (`<repo_dir>.lock`, see [`GitRepo::lock_path`]), so every process that
//!   opens the same clone (`serve`, `mcp-stdio`, `import-dir`, `sync`) and every
//!   other [`GitRepo`] value for the same directory excludes this one.
//!
//! Both are released when the [`LockedRepo`] is dropped. The lock file lives
//! outside the work tree so `git add -A` and `git clean` never see it, and it
//! exists before the first clone so cloning is covered too.
//!
//! The exceptions are readers of immutable objects named by sha, which need no
//! lock: [`HistoryReader`] (a recipe's history) here, and the readers in
//! `service.rs`, `service/blobs.rs` and `taxonomy.rs`.
//!
//! # Mutation flow
//!
//! Writes are split into separate, individually classifiable steps; nothing in
//! this module rebases or retries a push on its own:
//!
//! 1. [`LockedRepo::fetch`] and inspect state at the fetched revision with the
//!    `*_at` helpers ([`LockedRepo::blob_sha_at`], [`LockedRepo::read_file_at`],
//!    [`LockedRepo::path_exists_at`]), which read Git objects, not the work tree.
//! 2. Edit the work tree ([`LockedRepo::write_file`], [`LockedRepo::remove_file`]).
//! 3. [`LockedRepo::commit`] creates a local commit carrying a message and
//!    optional [`OpTrailers`]; it does not push.
//! 4. [`LockedRepo::push`] attempts a fast-forward push and returns a
//!    [`PushOutcome`]. On `Rejected`/`Declined` the local commit is still there,
//!    unpushed. On `Unknown` use [`LockedRepo::remote_presence`] (same commit)
//!    or [`LockedRepo::find_operation_recent`] (by operation id) to classify it.
//! 5. Only after classifying, call [`LockedRepo::discard_to_remote`] to drop the
//!    unpushed commit and return to the fetched remote state.
//!
//! [`LockedRepo::commit_and_push`] bundles these for the existing callers: it
//! never rebases; a rejected push becomes [`AppError::Conflict`].
//!
//! # Startup
//!
//! [`LockedRepo::inspect`] reports leftover state (unpushed commits, dirty
//! tree, in-progress rebase/merge) as a [`CloneState`] without changing
//! anything. Every operation that resets the clone first runs
//! [`LockedRepo::verify_ownership`], which refuses unless the clone's `origin`
//! URL is exactly the configured `REPO_URL`.

pub mod remote;
pub mod version;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::{Mutex, MutexGuard};

use crate::config::Config;
use crate::error::{AppError, AppResult};

/// Test builds only: how many git processes were started per repository directory, so tests
/// can assert how many an operation costs (docs/ARCHITECTURE.md, write path). Counted where the
/// write and sync paths start git: [`LockedRepo`]'s one runner and the lock-free readers in
/// `service.rs`, `service/ids.rs` and `taxonomy.rs`, and [`HistoryReader`]. A normal build has
/// no counter at all.
#[cfg(any(test, feature = "testing"))]
pub mod spawn_counter {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static SPAWNS: Mutex<Option<HashMap<PathBuf, Vec<String>>>> = Mutex::new(None);

    pub fn note(dir: &Path, what: &str) {
        let mut g = SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(HashMap::new).entry(dir.to_path_buf()).or_default().push(what.to_string());
    }

    /// Git processes started with `dir` as their repository since the process started.
    pub fn count(dir: &Path) -> usize {
        log(dir).len()
    }

    /// The git subcommand of every process started for `dir`, oldest first.
    pub fn log(dir: &Path) -> Vec<String> {
        let g = SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref().and_then(|m| m.get(dir).cloned()).unwrap_or_default()
    }
}

/// Record that a git process (`what`: its subcommand) is being started for the repository at
/// `dir` (a no-op outside test builds; see [`spawn_counter`]).
#[inline(always)]
pub(crate) fn note_git_spawn(_dir: &Path, _what: &str) {
    #[cfg(any(test, feature = "testing"))]
    spawn_counter::note(_dir, _what);
}

/// Timeout for any single git invocation (clone, fetch and push included).
const GIT_TIMEOUT: Duration = Duration::from_secs(90);

/// Trailer carrying the operation (idempotency) id.
pub const TRAILER_OP_ID: &str = "Recipe-Server-Op-Id";
/// Trailer carrying the caller the operation id is bound to.
pub const TRAILER_CALLER: &str = "Recipe-Server-Caller";
/// Trailer carrying the operation type (e.g. `create`, `update`, `import`).
pub const TRAILER_OP_TYPE: &str = "Recipe-Server-Op-Type";
/// Trailer carrying the hash of the canonical request.
pub const TRAILER_REQUEST_HASH: &str = "Recipe-Server-Request-Hash";
/// Human attribution trailer (pre-existing format, kept as is).
pub const TRAILER_CREATED_BY: &str = "Created-by";

/// Ref namespace where [`LockedRepo::sync_to_remote`] parks unpushed commits it
/// had to discard without the caller having classified them.
pub const ORPHAN_REF_PREFIX: &str = "refs/simmer/orphaned/";

/// The default committer name before the program was renamed to Simmer. Commits made under it
/// (with the configured e-mail address) still count as the application's own while the
/// configured name is the current default: see [`GitRepo::app_trailers`].
pub const LEGACY_AUTHOR_NAME: &str = "recipe-server";
/// The default committer name (`GIT_AUTHOR_NAME` unset).
pub const DEFAULT_AUTHOR_NAME: &str = "Simmer";

/// How many commits this process pushed are remembered ([`GitRepo::pushed_by_us`]).
const PUSHED_MEMORY: usize = 256;

/// Handle to the application-owned clone. Cheap to keep in an `Arc`.
pub struct GitRepo {
    cfg: Config,
    lock: Mutex<()>,
    /// Commits this process pushed (newest last, bounded), so the push webhook can tell our
    /// own pushes from foreign ones by commit id rather than by the (forgeable) author email.
    pushed: Arc<std::sync::Mutex<VecDeque<String>>>,
    /// The bytes of `.git/config` as they were when [`LockedRepo::verify_ownership`] last read
    /// an `origin` equal to `REPO_URL` with git, so later holds of the lock compare the file
    /// (one read, no process) instead of starting `git config` again. Any change to the
    /// file (another `origin`, a new setting) makes the next check ask git again.
    origin_verified: Arc<std::sync::Mutex<Option<Vec<u8>>>>,
}

/// Exclusive access to the clone (in-process and cross-process). Dropping it
/// releases both locks.
pub struct LockedRepo<'a> {
    cfg: &'a Config,
    pushed: &'a std::sync::Mutex<VecDeque<String>>,
    origin_verified: &'a std::sync::Mutex<Option<Vec<u8>>>,
    _guard: MutexGuard<'a, ()>,
    // The flock is tied to this open file description; closing it releases it.
    // Rust opens files with O_CLOEXEC, so git child processes never inherit it.
    _file: File,
    /// [`LockedRepo::verify_ownership`] has passed its `origin` check during this hold.
    owner_ok: std::sync::atomic::AtomicBool,
    /// Full shas proven to name commits during this hold (by `rev-parse <x>^{commit}`).
    /// Objects never change, so [`LockedRepo::resolve_commit`] returns these without asking
    /// git again; anything else (refs, abbreviations, other spellings) is still resolved.
    commits: std::sync::Mutex<std::collections::HashSet<String>>,
    /// Committer time (unix seconds) of the commits [`LockedRepo::commit`] made during this
    /// hold, read with the commit's sha ([`LockedRepo::known_commit_time`]).
    commit_times: std::sync::Mutex<HashMap<String, i64>>,
}

/// Files and directories in `.git` that mean a rebase, merge, cherry-pick, revert or other
/// sequencer operation was left behind (or its leftovers, which `checkout`/`reset` remove).
/// While any exists the clone never takes the fast path of [`LockedRepo::at_remote_and_clean`].
const OPERATION_MARKERS: &[&str] = &[
    "rebase-merge",
    "rebase-apply",
    "MERGE_HEAD",
    "MERGE_MSG",
    "MERGE_MODE",
    "MERGE_RR",
    "AUTO_MERGE",
    "SQUASH_MSG",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "sequencer",
    "index.lock",
    "HEAD.lock",
];

/// A full object name as `git rev-parse` prints it (SHA-1 or SHA-256, lower case).
pub(crate) fn is_full_sha(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Added(String),
    Modified(String),
    Deleted(String),
}

impl Change {
    pub fn path(&self) -> &str {
        match self {
            Change::Added(p) | Change::Modified(p) | Change::Deleted(p) => p,
        }
    }
}

/// One entry of `git ls-tree --long` (see [`LockedRepo::ls_tree_entries`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    /// Git file mode as listed: `100644`, `100755` (regular files), `120000` (symbolic
    /// link), `160000` (submodule), `040000` (tree).
    pub mode: String,
    /// Object type: `blob`, `commit` (submodule) or `tree`.
    pub kind: String,
    /// Object id.
    pub sha: String,
    /// Blob size in bytes (`None` for non-blobs).
    pub size: Option<u64>,
}

impl TreeEntry {
    /// A regular file (mode 100644 or 100755): the only kind of entry indexed or served.
    pub fn is_regular_file(&self) -> bool {
        self.kind == "blob" && (self.mode == "100644" || self.mode == "100755")
    }

    /// Human description of the entry kind, for diagnostics.
    pub fn describe(&self) -> String {
        match self.mode.as_str() {
            "120000" => "a symbolic link (mode 120000)".into(),
            "160000" => "a submodule (mode 160000)".into(),
            "100644" | "100755" => "a regular file".into(),
            m => format!("a {} entry with mode {m}", self.kind),
        }
    }
}

/// The changes in the output of `git diff --name-status -z` (or `diff-tree`), without renames.
fn parse_name_status(out: &str) -> Vec<Change> {
    let mut parts = out.split('\0').filter(|s| !s.is_empty());
    let mut changes = vec![];
    while let (Some(status), Some(path)) = (parts.next(), parts.next()) {
        let path = path.to_string();
        changes.push(match status.chars().next() {
            Some('A') => Change::Added(path),
            Some('D') => Change::Deleted(path),
            _ => Change::Modified(path),
        });
    }
    changes
}

/// The entries in the output of `git ls-tree -z --long`.
fn ls_tree_records(out: &str) -> impl Iterator<Item = (String, TreeEntry)> + '_ {
    out.split('\0').filter(|s| !s.is_empty()).filter_map(parse_ls_tree_long)
}

/// Parse one `-z` record of `git ls-tree --long`: `<mode> <type> <sha> <size>\t<path>`.
pub fn parse_ls_tree_long(entry: &str) -> Option<(String, TreeEntry)> {
    let (meta, path) = entry.split_once('\t')?;
    let mut it = meta.split_whitespace();
    let (mode, kind, sha, size) = (it.next()?, it.next()?, it.next()?, it.next());
    Some((
        path.to_string(),
        TreeEntry { mode: mode.into(), kind: kind.into(), sha: sha.into(), size: size.and_then(|s| s.parse().ok()) },
    ))
}

/// What a path holds at a revision ([`LockedRepo::path_state_at`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathState {
    /// Nothing, or a directory.
    Absent,
    /// A regular file (mode 100644/100755) with this blob sha.
    File(String),
    /// Exists but is not a regular file: a symbolic link (120000) or submodule (160000).
    NotRegular(TreeEntry),
}

/// A file at a revision as [`LockedRepo::file_at`] found it.
#[derive(Debug)]
pub struct FileAt {
    /// What [`LockedRepo::blob_sha_at`] returns: the blob sha of the regular file, `None`
    /// when nothing (or a directory) is there.
    pub sha: Option<String>,
    rev: String,
    path: String,
    /// The tree entry listed for `path` (`None` inside: absent); `None` when it was not
    /// listed and [`FileAt::read`] reads the file itself.
    entry: Option<Option<TreeEntry>>,
    /// The blob of `entry`, already read by whoever listed it (for example the id lookup of
    /// the write path); [`FileAt::read`] then starts no `git cat-file`.
    bytes: Option<Vec<u8>>,
}

impl FileAt {
    /// The content, exactly as [`LockedRepo::read_file_at`] at the same revision and path
    /// returns it (same refusals: not a regular file, larger than `INDEX_MAX_FILE_BYTES`,
    /// not UTF-8), without listing the tree again.
    pub async fn read(&self, repo: &LockedRepo<'_>) -> AppResult<Option<String>> {
        let Some(entry) = &self.entry else {
            return repo.read_file_at(&self.rev, &self.path).await;
        };
        let max = Some(repo.cfg.security.index_max_file_bytes);
        match repo.blob_of_entry_with(&self.path, entry.clone(), max, self.bytes.as_deref()).await? {
            Some(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| not_utf8_error(&self.path)),
            None => Ok(None),
        }
    }
}

/// The error for a write that targets a symbolic link or submodule.
pub fn not_regular_error(path: &str, e: &TreeEntry) -> AppError {
    AppError::BadRequest(format!(
        "{} is {} in the repository, not a regular recipe file; it cannot be changed through the application (fix it in the repository)",
        path.trim_start_matches('/'),
        e.describe()
    ))
}

/// Result of a fast-forward push attempt ([`LockedRepo::push`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    /// The remote branch now points at this commit (also returned when the
    /// remote already had exactly this commit).
    Pushed(String),
    /// The remote branch advanced and our commit is not a fast-forward of it.
    /// Nothing was published; the local commit is still present and unpushed.
    Rejected,
    /// The remote definitely refused the update for another reason (hook,
    /// permissions, protected branch). Nothing was published; the local commit
    /// is still present. The string is git's reason.
    Declined(String),
    /// The result cannot be determined (network failure, timeout, remote hung
    /// up, unexpected output). The commit may or may not be on the remote:
    /// classify with [`LockedRepo::remote_presence`] or
    /// [`LockedRepo::find_operation_recent`] before discarding or retrying.
    Unknown(String),
}

/// Whether a given commit is reachable from the remote branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemotePresence {
    Present,
    Absent,
    /// The remote could not be fetched; the string is the error.
    Unreachable(String),
}

/// The application's structured operation trailers.
///
/// Rendered into commit messages by [`render_commit_message`] as
/// `Recipe-Server-Op-Id`, `Recipe-Server-Caller`, `Recipe-Server-Op-Type` and
/// `Recipe-Server-Request-Hash`. Values are single-line; see
/// [`OpTrailers::validate`] for the rules.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OpTrailers {
    /// Operation / idempotency id. Required, non-empty, no whitespace or
    /// control characters, at most 200 bytes.
    pub op_id: String,
    /// Caller the id is bound to (e.g. `ldap:alice`, `mcp`). Any single line;
    /// control characters and newlines are replaced by spaces when rendering.
    pub caller: String,
    /// Operation type (e.g. `create`, `update`, `delete`, `import`). Same
    /// rules as `op_id` but may be empty.
    pub op_type: String,
    /// Hash of the canonical request (path, payload, precondition revision).
    /// Same rules as `op_id` but may be empty.
    pub request_hash: String,
}

/// A commit carrying [`OpTrailers`], as found in history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationRecord {
    /// Full commit sha.
    pub commit: String,
    /// Committer timestamp (unix seconds), useful for retention policies.
    pub committed_at: i64,
    pub trailers: OpTrailers,
}

/// A local commit that is not on the remote branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalCommit {
    pub commit: String,
    pub subject: String,
    /// Operation trailers, when the commit carries them.
    pub op: Option<OpTrailers>,
}

/// Snapshot of leftover state in the clone, as reported by
/// [`LockedRepo::inspect`]. Nothing is changed by producing it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CloneState {
    /// Local HEAD, `None` if it cannot be resolved.
    pub head: Option<String>,
    /// `origin/<branch>` as of the last fetch, `None` if unknown.
    pub remote_head: Option<String>,
    /// Current branch name; `None` when HEAD is detached (e.g. mid-rebase) or on
    /// a branch other than the configured one.
    pub branch: Option<String>,
    /// Local `refs/heads/<branch>`, which can differ from `head` mid-rebase.
    pub branch_head: Option<String>,
    /// Commits reachable from HEAD or the local branch but not from
    /// `origin/<branch>`, newest first.
    pub unpushed: Vec<LocalCommit>,
    /// Number of commits on `origin/<branch>` that HEAD does not contain.
    pub behind: usize,
    /// Paths with uncommitted changes, including untracked files.
    pub dirty_paths: Vec<String>,
    pub rebase_in_progress: bool,
    pub merge_in_progress: bool,
}

impl CloneState {
    /// True when the clone holds nothing of its own: no unpushed commits, a
    /// clean tree, no rebase or merge in progress, and on the configured branch.
    /// (Being behind the remote is not leftover state.)
    pub fn is_clean(&self) -> bool {
        self.unpushed.is_empty()
            && self.dirty_paths.is_empty()
            && !self.rebase_in_progress
            && !self.merge_in_progress
            && self.branch.is_some()
    }
}

/// Message of the commit a new local repository starts with ([`LockedRepo::bootstrap_local_remote`]).
pub const FIRST_COMMIT_MESSAGE: &str = "Start the recipe collection";

/// What [`LockedRepo::bootstrap_local_remote`] found or did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalRemote {
    /// Nothing was looked at: `REPO_URL` is not a `file://` URL, or the application clone
    /// already exists (this is not a first start).
    NotApplicable,
    /// The path holds a repository that needs nothing; it was not changed.
    Unchanged,
    /// A bare repository with its first commit was created at the path.
    Created,
    /// A bare repository without any commit got its first commit.
    FirstCommit,
}

/// The local path a `file://` URL names, read the way git reads it (percent escapes decoded):
/// `file:///data/recipes.git` and `file://localhost/data/recipes.git` give `/data/recipes.git`.
/// `None` for every other kind of address (other schemes, another host, plain paths, scp-like
/// syntax): those are never bootstrapped.
pub fn local_remote_path(repo_url: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = repo_url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").filter(|r| r.starts_with('/')).unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let raw = rest.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        match (raw[i], raw.get(i + 1).copied().and_then(hex), raw.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                out.push(h * 16 + l);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    // a NUL cannot be part of a path
    (!out.contains(&0)).then(|| PathBuf::from(std::ffi::OsString::from_vec(out)))
}

impl GitRepo {
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            lock: Mutex::new(()),
            pushed: Arc::new(std::sync::Mutex::new(VecDeque::new())),
            origin_verified: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Whether this process pushed `commit` (one of the last few hundred pushes).
    pub fn pushed_by_us(&self, commit: &str) -> bool {
        let c = commit.trim().to_ascii_lowercase();
        !c.is_empty() && self.pushed.lock().map(|v| v.iter().any(|p| *p == c)).unwrap_or(false)
    }

    /// The cross-process lock file for `repo_dir`: a sibling of the clone named
    /// `<clone dir>.lock` (e.g. `/var/lib/simmer/repo.lock`), derived from the
    /// **canonical** clone directory, so every process that reaches the same clone (through a
    /// symlink, a relative path or a trailing slash) takes the same lock. When the clone does not
    /// exist yet, its parent is canonicalised instead (the nearest existing ancestor). For a
    /// `REPO_DIR` that is already canonical (the deployed `/var/lib/simmer/repo`) the
    /// location is unchanged.
    pub fn lock_path(repo_dir: &Path) -> PathBuf {
        let canon = canonical_dir(repo_dir);
        let name = canon.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "repo".into());
        let parent = canon.parent().unwrap_or_else(|| Path::new("/"));
        parent.join(format!("{name}.lock"))
    }

    fn open_lock_file(repo_dir: &Path) -> std::io::Result<File> {
        let path = Self::lock_path(repo_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        OpenOptions::new().create(true).truncate(false).read(true).write(true).open(&path)
    }

    /// Wait for exclusive access to the clone: first the in-process mutex, then
    /// the OS file lock (waited for on a blocking thread, so the async runtime
    /// is never blocked). Fails only if the lock file cannot be opened or locked.
    pub async fn lock(&self) -> AppResult<LockedRepo<'_>> {
        let guard = self.lock.lock().await;
        let dir = self.cfg.repo_dir.clone();
        let file = tokio::task::spawn_blocking(move || -> std::io::Result<File> {
            let f = Self::open_lock_file(&dir)?;
            f.lock()?;
            clear_stale_git_locks(&dir);
            Ok(f)
        })
        .await
        .map_err(|e| AppError::Internal(format!("lock task failed: {e}")))?
        .map_err(|e| AppError::Git(format!("cannot lock {}: {e}", Self::lock_path(&self.cfg.repo_dir).display())))?;
        Ok(LockedRepo::new(&self.cfg, &self.pushed, &self.origin_verified, guard, file))
    }

    /// Like [`GitRepo::lock`] but returns `Ok(None)` immediately when another
    /// task or process holds the lock.
    pub async fn try_lock(&self) -> AppResult<Option<LockedRepo<'_>>> {
        let Ok(guard) = self.lock.try_lock() else {
            return Ok(None);
        };
        let f = Self::open_lock_file(&self.cfg.repo_dir)
            .map_err(|e| AppError::Git(format!("cannot open lock file: {e}")))?;
        match f.try_lock() {
            Ok(()) => {
                clear_stale_git_locks(&self.cfg.repo_dir);
                Ok(Some(LockedRepo::new(&self.cfg, &self.pushed, &self.origin_verified, guard, f)))
            }
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(e)) => Err(AppError::Git(format!("cannot lock: {e}"))),
        }
    }
}

/// `p` made absolute and canonical; a path that does not exist (yet) is its canonical nearest
/// existing ancestor joined with the remaining components.
fn canonical_dir(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(p) };
    if let Ok(c) = std::fs::canonicalize(&abs) {
        return c;
    }
    let mut rest: Vec<std::ffi::OsString> = vec![];
    let mut cur = abs.as_path();
    loop {
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                if let Ok(c) = std::fs::canonicalize(parent) {
                    let mut out = c;
                    for n in rest.iter().rev() {
                        out.push(n);
                    }
                    return out;
                }
                cur = parent;
            }
            _ => return abs.components().collect(),
        }
    }
}

/// Lock files git creates at fixed names in `.git` (plus `*.lock` below `.git/refs/`).
const GIT_LOCK_FILES: [&str; 7] = ["index.lock", "HEAD.lock", "ORIG_HEAD.lock", "FETCH_HEAD.lock", "config.lock", "packed-refs.lock", "shallow.lock"];

/// Remove git lock files left behind by a git process that was killed (timeout, crash,
/// OOM) inside the application-owned clone; otherwise every later write fails with
/// "Unable to create '.../index.lock': File exists" until someone deletes it by hand.
///
/// Called right after the cross-process repository lock is acquired: every application
/// process runs git in the clone only while holding that lock, so no application git
/// process can be running and any lock file present is stale. Only regular files with the
/// known names are removed (`.git/<name>` from [`GIT_LOCK_FILES`] and `*.lock` anywhere
/// below `.git/refs/`), only when `.git` is a real directory (not a symlink or a `gitdir:`
/// file), and each removal is logged. Running git by hand in the clone while the service
/// is up is not supported (see docs/OPERATIONS.md). Returns the removed paths.
pub fn clear_stale_git_locks(repo_dir: &Path) -> Vec<PathBuf> {
    let git_dir = repo_dir.join(".git");
    let mut removed = vec![];
    match std::fs::symlink_metadata(&git_dir) {
        Ok(m) if m.is_dir() => {}
        _ => return removed,
    }
    let mut candidates: Vec<PathBuf> = GIT_LOCK_FILES.iter().map(|n| git_dir.join(n)).collect();
    let mut stack = vec![git_dir.join("refs")];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() && e.file_name().to_string_lossy().ends_with(".lock") {
                candidates.push(e.path());
            }
        }
    }
    for p in candidates {
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.is_file() => {}
            _ => continue,
        }
        let age = std::fs::metadata(&p).ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok());
        match std::fs::remove_file(&p) {
            Ok(()) => {
                tracing::warn!(path = %p.display(), age_secs = age.map(|a| a.as_secs()), "removed a stale git lock file left by an interrupted git process");
                removed.push(p);
            }
            Err(e) => tracing::error!(path = %p.display(), error = %e, "cannot remove a stale git lock file; git commands in the clone will fail until it is removed"),
        }
    }
    removed
}

/// Reject anything that could escape the clone or touch `.git`.
pub fn safe_rel_path(p: &str) -> AppResult<PathBuf> {
    let p = p.trim().trim_start_matches('/');
    if p.is_empty() {
        return Err(AppError::BadRequest("empty path".into()));
    }
    let mut out = PathBuf::new();
    for comp in p.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." || comp.starts_with('.') || comp.contains('\\') || comp.contains('\0') {
            return Err(AppError::BadRequest(format!("invalid path component in {p:?}")));
        }
        out.push(comp);
    }
    if out.extension().and_then(|e| e.to_str()) != Some("cook") {
        return Err(AppError::BadRequest("recipe files must end in .cook".into()));
    }
    Ok(out)
}

/// A picture path (see [`crate::images::PicturePath`]) as a relative path; nothing else.
fn picture_rel_path(p: &str) -> AppResult<PathBuf> {
    match crate::images::PicturePath::parse(p) {
        Some(pp) => Ok(PathBuf::from(pp.repo_path())),
        None => Err(AppError::BadRequest(format!("{p:?} is not a picture path"))),
    }
}

// ----- trailers -------------------------------------------------------------------

fn single_line(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn check_token(name: &str, v: &str, required: bool) -> AppResult<()> {
    if v.is_empty() {
        return if required { Err(AppError::BadRequest(format!("{name} must not be empty"))) } else { Ok(()) };
    }
    if v.len() > 200 || v.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(AppError::BadRequest(format!("{name} must be at most 200 bytes with no whitespace or control characters")));
    }
    Ok(())
}

impl OpTrailers {
    /// Check the values can be rendered losslessly: `op_id` non-empty and, like
    /// `op_type` and `request_hash`, free of whitespace/control characters and at
    /// most 200 bytes. `caller` is not checked (it is normalised to one line).
    pub fn validate(&self) -> AppResult<()> {
        check_token("operation id", &self.op_id, true)?;
        check_token("operation type", &self.op_type, false)?;
        check_token("request hash", &self.request_hash, false)?;
        Ok(())
    }

    fn lines(&self) -> Vec<String> {
        let mut v = vec![format!("{TRAILER_OP_ID}: {}", self.op_id)];
        let caller = single_line(&self.caller);
        if !caller.is_empty() {
            v.push(format!("{TRAILER_CALLER}: {caller}"));
        }
        if !self.op_type.is_empty() {
            v.push(format!("{TRAILER_OP_TYPE}: {}", self.op_type));
        }
        if !self.request_hash.is_empty() {
            v.push(format!("{TRAILER_REQUEST_HASH}: {}", self.request_hash));
        }
        v
    }
}

/// Build a commit message: `message` (trimmed) followed by one trailer block.
///
/// * `created_by`: when non-blank, adds `Created-by: <uid>` exactly as before.
/// * `op`: when given, adds the `Recipe-Server-*` trailers after it.
///
/// With neither, the trimmed message is returned unchanged. Fails only when
/// `op` does not pass [`OpTrailers::validate`].
pub fn render_commit_message(message: &str, created_by: Option<&str>, op: Option<&OpTrailers>) -> AppResult<String> {
    let mut trailers = vec![];
    if let Some(uid) = created_by.map(single_line).filter(|s| !s.is_empty()) {
        trailers.push(format!("{TRAILER_CREATED_BY}: {uid}"));
    }
    if let Some(op) = op {
        op.validate()?;
        trailers.extend(op.lines());
    }
    let body = neutralize_message(message);
    Ok(if trailers.is_empty() { body } else { format!("{body}\n\n{}", trailers.join("\n")) })
}

/// Does `line` look like a Git trailer (`Token: value` or `Token #value`, where the token is
/// letters, digits and hyphens)? Git and [`parse_op_trailers_strict`] would read such a line in the
/// final paragraph as a trailer.
fn looks_like_trailer(line: &str) -> bool {
    let t = line.trim_start();
    let tok_len = t.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').count();
    if tok_len == 0 {
        return false;
    }
    let rest = t[tok_len..].trim_start_matches([' ', '\t']);
    rest.starts_with(':') || rest.starts_with('#')
}

/// The message part of a commit (subject and optional body), made safe to precede the
/// application's trailer block, whatever user text was interpolated into it:
///
/// * every control character except the line feed (CR, NUL, tab, ESC, ...) and the Unicode
///   line/paragraph separators become a space, and each line is trimmed;
/// * a line that looks like a trailer (`Token: ...`) is prefixed with `> `, so no paragraph
///   the caller wrote can be read as a trailer block (by Git or by this module);
/// * runs of blank lines collapse to one, leading/trailing blank lines are dropped.
///
/// The application's own trailers are appended after this by code, always as the last
/// paragraph. (Callers still pass user text through `commit_text`, which also keeps it on one
/// line; this is the defence at the point where the message is assembled.)
pub fn neutralize_message(message: &str) -> String {
    let cleaned: String = message
        .chars()
        .map(|c| if c != '\n' && (c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{85}')) { ' ' } else { c })
        .collect();
    let mut out: Vec<String> = vec![];
    for line in cleaned.split('\n') {
        let line = line.trim();
        if line.is_empty() {
            if out.last().is_some_and(|l| !l.is_empty()) {
                out.push(String::new());
            }
            continue;
        }
        out.push(if looks_like_trailer(line) { format!("> {line}") } else { line.to_string() });
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// Trailer names the application writes (compared case-insensitively).
const APP_TRAILER_NAMES: [&str; 5] = [TRAILER_CREATED_BY, TRAILER_OP_ID, TRAILER_CALLER, TRAILER_OP_TYPE, TRAILER_REQUEST_HASH];

/// Like [`parse_op_trailers_strict`], but trusts a message only when its final paragraph is
/// exactly an application trailer block: every line is `Name: value` with one of the
/// application's names (`Created-by`, `Recipe-Server-*`), no name appears twice, and
/// the operation id is a valid token. Anything else (an unknown key, a free-text line, a
/// duplicated name, a subject-only message) yields `None`, so text from a recipe title
/// or any other paragraph can never be mistaken for operation evidence.
pub fn parse_op_trailers_strict(message: &str) -> Option<OpTrailers> {
    let normalized = message.replace("\r\n", "\n");
    let paragraphs: Vec<&str> = normalized.trim().split("\n\n").map(str::trim).filter(|p| !p.is_empty()).collect();
    if paragraphs.len() < 2 {
        return None;
    }
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for line in paragraphs.last()?.lines() {
        if line.starts_with(char::is_whitespace) {
            return None; // continuation lines are not part of the application format
        }
        let (k, v) = line.split_once(':')?;
        let k = k.trim();
        if !APP_TRAILER_NAMES.iter().any(|n| n.eq_ignore_ascii_case(k)) {
            return None;
        }
        if map.insert(k.to_ascii_lowercase(), v.trim().to_string()).is_some() {
            return None;
        }
    }
    let get = |k: &str| map.get(&k.to_ascii_lowercase()).cloned().unwrap_or_default();
    let t = OpTrailers { op_id: get(TRAILER_OP_ID), caller: get(TRAILER_CALLER), op_type: get(TRAILER_OP_TYPE), request_hash: get(TRAILER_REQUEST_HASH) };
    t.validate().ok()?;
    Some(t)
}

/// `git log` format for [`parse_log_records`]: sha, committer time, committer identity, body.
const LOG_FORMAT: &str = "--format=%H%x00%ct%x00%cn <%ce>%x00%B";

/// One commit from [`LOG_FORMAT`] output.
struct LogRecord {
    commit: String,
    committed_at: i64,
    /// `Name <email>` of the committer.
    committer: String,
    message: String,
}

/// Parse `git log -z` output in [`LOG_FORMAT`].
fn parse_log_records(out: &str) -> Vec<LogRecord> {
    let out = out.strip_suffix('\0').unwrap_or(out);
    if out.is_empty() {
        return vec![];
    }
    let parts: Vec<&str> = out.split('\0').collect();
    parts
        .chunks(4)
        .filter(|c| c.len() == 4)
        .map(|c| LogRecord {
            commit: c[0].trim().to_string(),
            committed_at: c[1].trim().parse().unwrap_or(0),
            committer: c[2].trim().to_string(),
            message: c[3].to_string(),
        })
        .collect()
}

/// One commit that changed a file, from [`LockedRepo::file_history`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileVersion {
    pub commit: String,
    /// Committer time, seconds since the epoch.
    pub committed_at: i64,
    /// `Name <email>` of the committer.
    pub committer: String,
    /// The whole commit message (subject, body, trailers).
    pub message: String,
    /// The file's path in this commit.
    pub path: String,
    /// The file's path before this commit when the commit renamed or copied it.
    pub old_path: Option<String>,
    /// Blob sha of the file in this commit.
    pub blob: String,
    /// Blob sha of the file before this commit (`None` when the commit added it).
    pub old_blob: Option<String>,
}

impl FileVersion {
    /// The first line of the message.
    pub fn subject(&self) -> &str {
        self.message.lines().next().unwrap_or("").trim()
    }

    /// `(created_by, op_type)` from the application's trailer block, read with
    /// [`parse_op_trailers_strict`]; both `None` for a commit without one (made by hand, on the
    /// git server, or by an older version that wrote only `Created-by`).
    pub fn trailers(&self) -> (Option<String>, Option<String>) {
        history_trailers(&self.message)
    }
}

/// `(created_by, op_type)` of a commit message for display in a recipe's history.
///
/// Both come from the last paragraph when every line of it is an application trailer
/// (`Created-by`, `Recipe-Server-*`; the names of [`APP_TRAILER_NAMES`]). `op_type` is only
/// trusted when the whole block passes [`parse_op_trailers_strict`]; `created_by` is read even
/// from a block that is just `Created-by: <uid>`, which older versions of the server wrote.
/// User text cannot forge either: [`neutralize_message`] prefixes any user line that looks like
/// a trailer with `> `. `(None, None)` for any other message; an empty value is `None`.
pub fn history_trailers(message: &str) -> (Option<String>, Option<String>) {
    let normalized = message.replace("\r\n", "\n");
    let paragraphs: Vec<&str> = normalized.trim().split("\n\n").map(str::trim).filter(|p| !p.is_empty()).collect();
    if paragraphs.len() < 2 {
        return (None, None);
    }
    let mut created_by = None;
    for line in paragraphs.last().unwrap_or(&"").lines() {
        if line.starts_with(char::is_whitespace) {
            return (None, None);
        }
        let Some((k, v)) = line.split_once(':') else { return (None, None) };
        let k = k.trim();
        if !APP_TRAILER_NAMES.iter().any(|n| n.eq_ignore_ascii_case(k)) {
            return (None, None);
        }
        if k.eq_ignore_ascii_case(TRAILER_CREATED_BY) && created_by.is_none() {
            created_by = Some(v.trim().to_string()).filter(|s| !s.is_empty());
        }
    }
    let op_type = parse_op_trailers_strict(message).map(|t| t.op_type).filter(|s| !s.is_empty());
    (created_by, op_type)
}

const NULL_SHA: [&str; 2] = ["0000000000000000000000000000000000000000", "0000000000000000000000000000000000000000000000000000000000000000"];

/// Parse `git log -z --raw --no-abbrev` output in [`LOG_FORMAT`] for one followed file: each
/// record is the four format fields, then zero or more raw entries
/// (`:<mode> <mode> <old> <new> <status>`, then one path, or two for a rename or copy). The
/// file's entry is the last one of a record; a record without one (a merge) and a deletion are
/// left out.
#[cfg(any(test, feature = "testing"))]
fn parse_file_log(out: &str) -> Vec<FileVersion> {
    let toks: Vec<&str> = out.split('\0').collect();
    let is_sha = |s: &str| (s.len() == 40 || s.len() == 64) && s.bytes().all(|c| c.is_ascii_hexdigit());
    let mut v = vec![];
    let mut i = 0;
    while i + 3 < toks.len() {
        let commit = toks[i].trim();
        if !is_sha(commit) {
            i += 1;
            continue;
        }
        let committed_at = toks[i + 1].trim().parse().unwrap_or(0);
        let committer = toks[i + 2].trim().to_string();
        let message = toks[i + 3].to_string();
        i += 4;
        let mut entry: Option<(FileVersion, char)> = None;
        while i < toks.len() {
            let raw = toks[i].trim_start_matches('\n');
            if !raw.starts_with(':') {
                break;
            }
            let f: Vec<&str> = raw.trim_start_matches(':').split(' ').collect();
            let status = f.get(4).and_then(|s| s.chars().next()).unwrap_or('M');
            let two = matches!(status, 'R' | 'C');
            let (old_path, path) = if two {
                (toks.get(i + 1).map(|s| s.to_string()), toks.get(i + 2).map(|s| s.to_string()).unwrap_or_default())
            } else {
                (None, toks.get(i + 1).map(|s| s.to_string()).unwrap_or_default())
            };
            let old_blob = f.get(2).map(|s| s.to_string()).filter(|s| !NULL_SHA.contains(&s.as_str()));
            let blob = f.get(3).map(|s| s.to_string()).unwrap_or_default();
            let fv = FileVersion { commit: commit.to_string(), committed_at, committer: committer.clone(), message: message.clone(), path, old_path, blob, old_blob };
            entry = Some((fv, status));
            i += if two { 3 } else { 2 };
        }
        if let Some((fv, status)) = entry
            && status != 'D'
            && !fv.path.is_empty()
        {
            v.push(fv);
        }
    }
    v
}

/// The environment variable that carries the SSH key's path to the `GIT_SSH_COMMAND` shell.
pub const SSH_KEY_ENV: &str = "SIMMER_SSH_KEY";
/// The environment variable that carries the known-hosts file's path to the `GIT_SSH_COMMAND` shell.
pub const KNOWN_HOSTS_ENV: &str = "SIMMER_KNOWN_HOSTS";

/// Every git process of the server starts here, so that none can leave a rule out:
/// `git [-C <dir>]` with
/// * `GIT_CONFIG_GLOBAL=/dev/null`: the service account's own git configuration
///   (`~/.gitconfig`, `~/.config/git/config`) never applies. In the container image the
///   account's home is the data directory, and a configuration file there could name programs
///   for git to run. The system's configuration (`/etc/gitconfig`) still applies;
/// * no prompt on a terminal, no standard input, and the process is killed when its future
///   is dropped (a timeout).
///
/// The caller adds its `-c` settings and then the subcommand. A test reads the source and
/// fails when git is started anywhere else.
pub fn command(dir: Option<&Path>) -> Command {
    let mut c = Command::new("git");
    if let Some(d) = dir {
        c.arg("-C").arg(d);
    }
    c.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).kill_on_drop(true);
    c
}

/// The environment variables that carry the user name and token of [`HttpsToken`] to its
/// credential helper.
const HTTPS_USER_ENV: &str = "SIMMER_GIT_HTTPS_USERNAME";
const HTTPS_TOKEN_ENV: &str = "SIMMER_GIT_HTTPS_TOKEN";

/// The user name `storage.https_username` stands for when neither it nor the address names one.
pub const DEFAULT_HTTPS_USERNAME: &str = "git";

/// The token for a recipe store reached over https (`storage.https_token_file`), and the one
/// server it is for. git asks for it through a credential helper that exists only on the
/// command line of the server's own git processes and reads the values from their
/// environment, so the token is never in an address, an argument or a file git writes. The
/// helper is tied to the scheme, host and port of `storage.repo_url`: another host (a
/// redirect, an address typed into the store test) never gets it.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpsToken {
    /// `https://host[:port]`, as git matches `credential.<url>.helper`.
    scope: String,
    username: String,
    token: String,
}

impl std::fmt::Debug for HttpsToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpsToken").field("scope", &self.scope).field("username", &self.username).field("token", &"***").finish()
    }
}

impl HttpsToken {
    /// The token for `repo_url`, or why it cannot be used there (a sentence for a warning at
    /// start). `username`: the setting, when set; else the user name of the address, else
    /// [`DEFAULT_HTTPS_USERNAME`]. The token is sent over https only, or over http to this
    /// machine itself.
    pub fn for_store(repo_url: &str, username: Option<&str>, token: &str) -> Result<Self, String> {
        let token = token.trim();
        if token.is_empty() {
            return Err("the token is empty".into());
        }
        if token.chars().any(|c| c.is_control()) {
            return Err("the token contains a line break or another control character".into());
        }
        let Ok(remote::Remote::Http { scheme, url }) = remote::parse(repo_url) else {
            return Err("storage.repo_url is not an https:// address, so the token is not used".into());
        };
        let host = url.host_str().unwrap_or_default();
        let this_machine = host == "localhost" || host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
        if scheme != "https" && !this_machine {
            return Err("storage.repo_url is an http:// address: the token would cross the network unencrypted, so it is not used. Use https://".into());
        }
        let username = match username.map(str::trim).filter(|u| !u.is_empty()) {
            Some(u) => u,
            None if !url.username().is_empty() => url.username(),
            None => DEFAULT_HTTPS_USERNAME,
        };
        if username.chars().any(|c| c.is_control()) {
            return Err("storage.https_username contains a control character".into());
        }
        let scope = match url.port() {
            Some(port) => format!("{scheme}://{host}:{port}"),
            None => format!("{scheme}://{host}"),
        };
        Ok(HttpsToken { scope, username: username.to_string(), token: token.to_string() })
    }

    /// Give `cmd` (from [`command`], before its subcommand) the helper. Every other helper,
    /// such as one of the system's configuration, is switched off for it, so that it is this
    /// token that is used.
    pub fn apply(&self, cmd: &mut Command) {
        // a constant text: the values are only in the environment of this one process
        let helper = format!(r#"!f() {{ test "$1" = get || exit 0; printf 'username=%s\npassword=%s\n' "${HTTPS_USER_ENV}" "${HTTPS_TOKEN_ENV}"; }}; f"#);
        cmd.args(["-c", "credential.helper=", "-c"]).arg(format!("credential.{}.helper={helper}", self.scope));
        cmd.env(HTTPS_USER_ENV, &self.username).env(HTTPS_TOKEN_ENV, &self.token);
    }
}

/// How one caller runs ssh, beyond what every caller shares (see [`apply_ssh`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct SshOptions {
    /// `-o ConnectTimeout=<seconds>` for ssh.
    pub connect_timeout_secs: Option<u32>,
}

/// The `GIT_SSH_COMMAND` value. git runs it through `sh -c`, so it is a constant text: the
/// key and known-hosts paths are never part of it, only the names of the variables that
/// [`apply_ssh`] sets, each in double quotes so that the shell does not split or evaluate
/// what they hold. `-F /dev/null`: no ssh configuration file applies (neither the service
/// account's `~/.ssh/config` nor the system's); ssh's default key and known-hosts files
/// still do when no path is given.
pub fn ssh_command_line(key: bool, known_hosts: bool, opts: SshOptions) -> String {
    let mut ssh = String::from("ssh -F /dev/null -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes");
    if let Some(secs) = opts.connect_timeout_secs {
        ssh.push_str(&format!(" -o ConnectTimeout={secs}"));
    }
    if key {
        ssh.push_str(&format!(" -i \"${SSH_KEY_ENV}\""));
    }
    if known_hosts {
        ssh.push_str(&format!(" -o UserKnownHostsFile=\"${KNOWN_HOSTS_ENV}\""));
    }
    ssh
}

/// Set up `cmd` (a git command) to reach a git server over ssh: no prompts, this key and
/// known-hosts file when given (else ssh's defaults), host keys checked strictly. The paths
/// travel in the environment of git ([`SSH_KEY_ENV`], [`KNOWN_HOSTS_ENV`]), never in the
/// command text, so a file name cannot run anything. The one builder of the ssh command for
/// the server's git, Import from a git repository and the store test of the settings.
pub fn apply_ssh(cmd: &mut Command, key: Option<&Path>, known_hosts: Option<&Path>, opts: SshOptions) {
    cmd.env("GIT_SSH_COMMAND", ssh_command_line(key.is_some(), known_hosts.is_some(), opts));
    for (name, path) in [(SSH_KEY_ENV, key), (KNOWN_HOSTS_ENV, known_hosts)] {
        match path {
            Some(p) => cmd.env(name, p),
            None => cmd.env_remove(name),
        };
    }
}

/// Can `path` be given to ssh as a key or known-hosts file? ssh reads its option values
/// itself: it splits `UserKnownHostsFile` at white space, takes quotes and backslashes as
/// quoting, and expands `%` tokens, `${VAR}` and a leading `~`. A leading `-` would read as an option.
/// So such a path is refused, rather than passed on to mean something else. `Err` says why,
/// for a message that names the setting.
pub fn check_ssh_path(path: &Path) -> Result<(), String> {
    let Some(text) = path.to_str() else {
        return Err("the path is not valid UTF-8 text".into());
    };
    if text.is_empty() {
        return Err("the path is empty".into());
    }
    if text.starts_with('-') {
        return Err("the path must not start with -".into());
    }
    if text.starts_with('~') {
        return Err("the path must not start with ~; write the full path (ssh would read ~ as a home directory)".into());
    }
    if text.contains("${") {
        return Err("the path must not contain ${ (ssh expands environment variables in file names)".into());
    }
    if let Some(c) = text.chars().find(|c| c.is_whitespace() || c.is_control() || matches!(c, '%' | '"' | '\'' | '\\')) {
        let what = match c {
            '%' => "%".to_string(),
            '"' | '\'' | '\\' => c.to_string(),
            _ if c.is_whitespace() => "white space".to_string(),
            _ => "a control character".to_string(),
        };
        return Err(format!("the path must not contain {what} (ssh reads white space, %, quotes and backslashes in a file name itself); move or link the file to a plain path"));
    }
    Ok(())
}

// ----- the locked repository -------------------------------------------------------

impl<'a> LockedRepo<'a> {
    fn new(
        cfg: &'a Config,
        pushed: &'a std::sync::Mutex<VecDeque<String>>,
        origin_verified: &'a std::sync::Mutex<Option<Vec<u8>>>,
        guard: MutexGuard<'a, ()>,
        file: File,
    ) -> Self {
        LockedRepo {
            cfg,
            pushed,
            origin_verified,
            _guard: guard,
            _file: file,
            owner_ok: Default::default(),
            commits: Default::default(),
            commit_times: Default::default(),
        }
    }
}

impl LockedRepo<'_> {
    pub fn dir(&self) -> &Path {
        &self.cfg.repo_dir
    }

    /// The configured branch.
    pub fn branch(&self) -> &str {
        &self.cfg.repo_branch
    }

    fn remote_ref(&self) -> String {
        format!("origin/{}", self.cfg.repo_branch)
    }

    fn cmd(&self, args: &[&str], in_dir: bool) -> Command {
        let mut c = command(in_dir.then_some(self.cfg.repo_dir.as_path()));
        // the token of an https store, for the one server the store is on
        if let Some(t) = &self.cfg.git_https {
            t.apply(&mut c);
        }
        // Paths are emitted raw (we also use -z everywhere) and commits are never
        // signed. (Hooks are skipped with --no-verify on commit/push; overriding
        // core.hooksPath here would leak into a local receive-pack via
        // GIT_CONFIG_PARAMETERS.)
        c.args(["-c", "core.quotepath=off", "-c", "commit.gpgsign=false"]);
        c.args(args);
        apply_ssh(&mut c, self.cfg.git_ssh_key.as_deref(), self.cfg.git_known_hosts.as_deref(), SshOptions::default());
        c.env("GIT_AUTHOR_NAME", &self.cfg.author_name)
            .env("GIT_AUTHOR_EMAIL", &self.cfg.author_email)
            .env("GIT_COMMITTER_NAME", &self.cfg.author_name)
            .env("GIT_COMMITTER_EMAIL", &self.cfg.author_email);
        c
    }

    /// Run git; `Err(message)` for timeout or spawn failure.
    async fn output(&self, args: &[&str], in_dir: bool, stdin: Option<&str>) -> Result<Output, String> {
        note_git_spawn(&self.cfg.repo_dir, args.iter().find(|a| !a.starts_with('-')).copied().unwrap_or(""));
        let mut cmd = self.cmd(args, in_dir);
        let what = args.first().copied().unwrap_or("");
        let fut = async {
            if let Some(input) = stdin {
                cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
                let mut child = cmd.spawn().map_err(|e| format!("cannot run git: {e}"))?;
                if let Some(mut si) = child.stdin.take() {
                    si.write_all(input.as_bytes()).await.map_err(|e| format!("git {what}: stdin: {e}"))?;
                }
                child.wait_with_output().await.map_err(|e| format!("cannot run git: {e}"))
            } else {
                cmd.output().await.map_err(|e| format!("cannot run git: {e}"))
            }
        };
        tokio::time::timeout(GIT_TIMEOUT, fut).await.map_err(|_| format!("git {what} timed out"))?
    }

    async fn run_raw_in(&self, args: &[&str], in_dir: bool, stdin: Option<&str>) -> AppResult<(bool, String, String)> {
        let out = self.output(args, in_dir, stdin).await.map_err(AppError::Git)?;
        Ok((
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        ))
    }

    async fn run_raw(&self, args: &[&str]) -> AppResult<(bool, String, String)> {
        self.run_raw_in(args, true, None).await
    }

    async fn run(&self, args: &[&str]) -> AppResult<String> {
        let (ok, stdout, stderr) = self.run_raw(args).await?;
        if ok {
            Ok(stdout)
        } else {
            Err(AppError::Git(format!("git {}: {}", args.join(" "), stderr.trim())))
        }
    }

    /// Clone if needed and set the local identity. Safe to call repeatedly.
    /// Refuses to use an existing clone whose `origin` is not the configured URL.
    /// Before the first clone a local (`file://`) repository that does not exist yet is
    /// created ([`LockedRepo::bootstrap_local_remote`]).
    pub async fn ensure_clone(&self) -> AppResult<()> {
        self.bootstrap_local_remote().await?;
        if !self.cfg.repo_dir.join(".git").exists() {
            if let Some(parent) = self.cfg.repo_dir.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let dir = self.cfg.repo_dir.to_string_lossy().to_string();
            let (ok, _, err) = self
                .run_raw_in(&["clone", "--branch", &self.cfg.repo_branch, &self.cfg.repo_url, &dir], false, None)
                .await?;
            if !ok {
                return Err(AppError::Git(format!("clone failed: {}", err.trim())));
            }
        }
        self.verify_ownership().await?;
        self.run(&["config", "user.name", &self.cfg.author_name]).await?;
        self.run(&["config", "user.email", &self.cfg.author_email]).await?;
        Ok(())
    }

    /// First start with a local repository (`REPO_URL=file:///path/recipes.git`): make sure the
    /// path holds a repository the normal clone works on. Runs under the repository lock, so
    /// two processes starting together cannot both create it. Only when `REPO_URL` is a
    /// `file://` URL ([`local_remote_path`]) and the application clone does not exist yet:
    ///
    /// * nothing at the path (or an empty directory): a bare repository is created there,
    ///   parent directories included, with `HEAD` on `REPO_BRANCH` and one empty commit;
    /// * a bare repository without any ref (e.g. `git init --bare`): it gets that commit;
    /// * a repository that has refs, bare or not: nothing is changed (if `REPO_BRANCH` is not
    ///   among them the clone fails as it always did, which points at the wrong setting
    ///   instead of hiding it behind a new, empty branch);
    /// * a file, a dangling symbolic link or a directory that is not a git repository: an
    ///   error naming the path. Nothing is ever deleted or overwritten.
    ///
    /// Once a clone exists nothing is created any more: a repository that disappears later
    /// (a volume that is not mounted) is an unreachable remote, not a reason to start a new,
    /// empty collection that the next sync would index in place of the recipes.
    ///
    /// The first commit has the empty tree, so it can be neither a recipe nor an index
    /// diagnostic, and is made by the configured commit identity.
    pub async fn bootstrap_local_remote(&self) -> AppResult<LocalRemote> {
        let Some(path) = local_remote_path(&self.cfg.repo_url) else {
            return Ok(LocalRemote::NotApplicable);
        };
        if self.cfg.repo_dir.join(".git").exists() {
            return Ok(LocalRemote::NotApplicable);
        }
        let refuse = |what: &str| {
            AppError::Git(format!(
                "REPO_URL names the local path {}, but {what}. The server creates a recipe repository only where nothing exists \
                 yet and never deletes or overwrites: point REPO_URL at a bare git repository, at an empty directory or at a path \
                 that does not exist",
                path.display()
            ))
        };
        let Some(git_dir) = path.to_str() else {
            return Err(refuse("that path is not valid UTF-8"));
        };
        let mut created = false;
        match tokio::fs::metadata(&path).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if tokio::fs::symlink_metadata(&path).await.is_ok() {
                    return Err(refuse("it is a symbolic link to something that does not exist"));
                }
                created = true;
            }
            Err(e) => return Err(AppError::Git(format!("cannot look at the local repository path {}: {e}", path.display()))),
            Ok(m) if !m.is_dir() => return Err(refuse("it is a file, not a git repository")),
            Ok(_) => {
                if path.join(".git").exists() {
                    // a repository with a work tree: cloned from as before, never initialised here
                    return Ok(LocalRemote::Unchanged);
                }
                let mut entries = tokio::fs::read_dir(&path)
                    .await
                    .map_err(|e| AppError::Git(format!("cannot read the local repository path {}: {e}", path.display())))?;
                if entries.next_entry().await?.is_none() {
                    created = true;
                } else if !self.run_raw_in(&["--git-dir", git_dir, "rev-parse", "--git-dir"], false, None).await?.0 {
                    return Err(refuse("it is a directory that is not a git repository"));
                }
            }
        }
        let head_ref = format!("refs/heads/{}", self.cfg.repo_branch);
        if created {
            tokio::fs::create_dir_all(&path).await.map_err(|e| AppError::Git(format!("cannot create the local repository {}: {e}", path.display())))?;
            // the initial branch is set below, in a way every git version understands
            let (ok, _, err) = self.run_raw_in(&["init", "--quiet", "--bare", git_dir], false, None).await?;
            if !ok {
                return Err(AppError::Git(format!("cannot create the local repository {}: {}", path.display(), err.trim())));
            }
        } else if !self.git_dir_run(git_dir, &["for-each-ref", "--count=1", "--format=%(refname)"], None).await?.trim().is_empty() {
            return Ok(LocalRemote::Unchanged);
        }
        let tree = self.git_dir_run(git_dir, &["mktree"], Some("")).await?;
        let commit = self.git_dir_run(git_dir, &["commit-tree", tree.trim(), "-m", FIRST_COMMIT_MESSAGE], None).await?;
        let commit = commit.trim();
        // the empty old value means "only if the branch does not exist"
        self.git_dir_run(git_dir, &["update-ref", &head_ref, commit, ""], None).await?;
        self.git_dir_run(git_dir, &["symbolic-ref", "HEAD", &head_ref], None).await?;
        tracing::info!(
            path = %path.display(),
            branch = %self.cfg.repo_branch,
            commit,
            created,
            "started the local recipe repository; this directory is the only copy of the recipes, back it up"
        );
        Ok(if created { LocalRemote::Created } else { LocalRemote::FirstCommit })
    }

    /// Run git on the repository at `git_dir` (not the clone); `Err` unless it succeeds.
    async fn git_dir_run(&self, git_dir: &str, args: &[&str], stdin: Option<&str>) -> AppResult<String> {
        let mut all = vec!["--git-dir", git_dir];
        all.extend_from_slice(args);
        let (ok, stdout, stderr) = self.run_raw_in(&all, false, stdin).await?;
        if ok {
            Ok(stdout)
        } else {
            Err(AppError::Git(format!("git {} in {git_dir}: {}", args.join(" "), stderr.trim())))
        }
    }

    /// Cheap check that `repo_dir` is the application-owned clone: it must have
    /// its own `.git` directory and its `origin` URL must equal the configured
    /// `REPO_URL` exactly. Every destructive operation calls this first. The `origin` is
    /// read with git once per [`LockedRepo`], and not again while `.git/config` stays
    /// byte for byte what it was when git last confirmed it (the file is read and compared on
    /// each first check of a hold); the `.git` directory is checked every time.
    pub async fn verify_ownership(&self) -> AppResult<()> {
        use std::sync::atomic::Ordering;
        if !self.cfg.repo_dir.join(".git").is_dir() {
            return Err(AppError::Git(format!("{} is not a git clone", self.cfg.repo_dir.display())));
        }
        // the origin is read once per hold of the lock: nothing in the application changes
        // it, and nobody else may touch the clone while the lock is held
        if self.owner_ok.load(Ordering::Acquire) {
            return Ok(());
        }
        // read before git is asked, so a change made in between is seen by the next check
        let config = tokio::fs::read(self.cfg.repo_dir.join(".git").join("config")).await.ok();
        if let Some(c) = &config
            && self.origin_verified.lock().is_ok_and(|v| v.as_deref() == Some(c.as_slice()))
        {
            self.owner_ok.store(true, Ordering::Release);
            return Ok(());
        }
        let (ok, url, _) = self.run_raw(&["config", "--get", "remote.origin.url"]).await?;
        let url = url.trim();
        if !ok || url != self.cfg.repo_url {
            if let Ok(mut v) = self.origin_verified.lock() {
                *v = None;
            }
            // the origin of an old clone may carry a user name and password; this message is logged
            let shown = match url::Url::parse(url) {
                Ok(u) if !u.username().is_empty() || u.password().is_some() => crate::draft::fetch::loggable(&u),
                _ => url.to_string(),
            };
            return Err(AppError::Git(format!(
                "refusing to touch {}: its origin is {shown:?}, not the configured repository",
                self.cfg.repo_dir.display()
            )));
        }
        if let Ok(mut v) = self.origin_verified.lock() {
            *v = config;
        }
        self.owner_ok.store(true, Ordering::Release);
        Ok(())
    }

    pub async fn head(&self) -> AppResult<String> {
        Ok(self.run(&["rev-parse", "HEAD"]).await?.trim().to_string())
    }

    /// `origin/<branch>` as of the last fetch.
    pub async fn remote_head(&self) -> AppResult<String> {
        Ok(self.run(&["rev-parse", &self.remote_ref()]).await?.trim().to_string())
    }

    /// Fetch the configured branch from origin (updates `origin/<branch>` only;
    /// the work tree and HEAD are untouched).
    pub async fn fetch(&self) -> AppResult<()> {
        self.run(&["fetch", "--prune", "origin", &self.cfg.repo_branch]).await?;
        Ok(())
    }

    /// Resolve `rev` to a full commit sha, failing if it is not a commit.
    pub async fn resolve_commit(&self, rev: &str) -> AppResult<String> {
        if rev.starts_with('-') {
            return Err(AppError::Git(format!("invalid revision {rev:?}")));
        }
        if is_full_sha(rev) && self.commits.lock().is_ok_and(|c| c.contains(rev)) {
            return Ok(rev.to_string());
        }
        let spec = format!("{rev}^{{commit}}");
        let (ok, out, _) = self.run_raw(&["rev-parse", "--verify", "--quiet", &spec]).await?;
        if ok {
            let sha = out.trim().to_string();
            self.note_commit(&sha);
            Ok(sha)
        } else {
            Err(AppError::Git(format!("unknown revision {rev:?}")))
        }
    }

    /// Remember that `sha` names a commit (see [`LockedRepo::resolve_commit`]).
    fn note_commit(&self, sha: &str) {
        if is_full_sha(sha)
            && let Ok(mut c) = self.commits.lock()
        {
            c.insert(sha.to_string());
        }
    }

    /// The fast path of [`LockedRepo::reset_to_fetched_remote`] and of the write path's
    /// preparation: `Some(commit)` when the clone already is exactly what the full recovery
    /// would make of it, so there is nothing to inspect, preserve or reset. All of these must
    /// hold (anything else is `None`, and the caller recovers as always):
    ///
    /// * `HEAD` is attached to the configured branch (`.git/HEAD` is exactly
    ///   `ref: refs/heads/<branch>`; read without git), so a detached `HEAD` or another
    ///   branch at the same commit still goes through `checkout -B`;
    /// * no rebase, merge, cherry-pick, revert or sequencer state and no index or `HEAD` lock
    ///   file is left in `.git` ([`OPERATION_MARKERS`]);
    /// * `HEAD`, `origin/<branch>` and `refs/heads/<branch>` name the same commit (one
    ///   `git rev-parse`), so there is no unpushed commit and nothing to fetch into the tree;
    ///   the commit returned is also what [`LockedRepo::remote_head`] would return;
    /// * `git status` reports nothing: no change to a tracked file, no untracked file.
    ///
    /// The caller must have run [`LockedRepo::verify_ownership`]; this does not change the
    /// clone.
    pub async fn at_remote_and_clean(&self) -> AppResult<Option<String>> {
        let branch = self.cfg.repo_branch.as_str();
        if branch.is_empty() || branch.starts_with('-') {
            return Ok(None);
        }
        let git_dir = self.cfg.repo_dir.join(".git");
        match tokio::fs::read_to_string(git_dir.join("HEAD")).await {
            Ok(h) if h == format!("ref: refs/heads/{branch}\n") => {}
            _ => return Ok(None),
        }
        for m in OPERATION_MARKERS {
            if tokio::fs::symlink_metadata(git_dir.join(m)).await.is_ok() {
                return Ok(None);
            }
        }
        if tokio::fs::symlink_metadata(git_dir.join(format!("refs/heads/{branch}.lock"))).await.is_ok() {
            return Ok(None);
        }
        // the same names the full path resolves; `--` makes each of them a revision.
        // `origin/<branch>` is not peeled, so equality also means it names the commit itself
        // (as [`LockedRepo::remote_head`] reads it).
        let specs = ["HEAD^{commit}".to_string(), self.remote_ref(), format!("refs/heads/{branch}^{{commit}}")];
        let (ok, out, _) = self.run_raw(&["rev-parse", &specs[0], &specs[1], &specs[2], "--"]).await?;
        if !ok {
            return Ok(None);
        }
        let shas: Vec<&str> = out.lines().map(str::trim).filter(|l| *l != "--").collect();
        if shas.len() != 3 || !shas.iter().all(|s| is_full_sha(s)) || shas[0] != shas[1] || shas[1] != shas[2] {
            return Ok(None);
        }
        let head = shas[0].to_string();
        match self.run_raw(&["status", "--porcelain=v1", "-z", "--untracked-files=all"]).await? {
            (true, status, _) if status.is_empty() => {}
            _ => return Ok(None),
        }
        self.note_commit(&head);
        Ok(Some(head))
    }

    /// Remove untracked directories (`git clean -fdq`), the last step of
    /// [`LockedRepo::discard_to_remote`]. On a clone [`LockedRepo::at_remote_and_clean`]
    /// accepted it can only remove empty directories (`git status` lists every untracked
    /// file, and ignored files are kept either way).
    pub async fn clean_untracked(&self) -> AppResult<()> {
        self.verify_ownership().await?;
        self.run(&["clean", "-fdq"]).await?;
        Ok(())
    }

    /// True when `ancestor` is reachable from `descendant` (or equal to it).
    pub async fn is_ancestor(&self, ancestor: &str, descendant: &str) -> AppResult<bool> {
        let (ok, _, err) = self.run_raw(&["merge-base", "--is-ancestor", ancestor, descendant]).await?;
        if ok {
            return Ok(true);
        }
        // exit 1 = not an ancestor; anything else is an error (reported on stderr)
        if err.trim().is_empty() { Ok(false) } else { Err(AppError::Git(format!("merge-base: {}", err.trim()))) }
    }

    // ----- startup safety ----------------------------------------------------------

    /// Report leftover state without changing anything (no fetch either; call
    /// [`LockedRepo::fetch`] first if `origin/<branch>` should be current).
    pub async fn inspect(&self) -> AppResult<CloneState> {
        let git_dir = self.cfg.repo_dir.join(".git");
        let mut st = CloneState {
            rebase_in_progress: git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists(),
            merge_in_progress: git_dir.join("MERGE_HEAD").exists() || git_dir.join("CHERRY_PICK_HEAD").exists(),
            ..Default::default()
        };
        st.head = self.resolve_commit("HEAD").await.ok();
        st.remote_head = self.resolve_commit(&self.remote_ref()).await.ok();
        let (ok, b, _) = self.run_raw(&["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
        st.branch = if ok { Some(b.trim().to_string()) } else { None };
        if st.branch.as_deref().is_some_and(|b| b != self.cfg.repo_branch) {
            // on some other branch: treat as leftover
            st.branch = None;
        }

        st.branch_head = self.resolve_commit(&format!("refs/heads/{}", self.cfg.repo_branch)).await.ok();

        if let (Some(head), Some(remote)) = (&st.head, &st.remote_head) {
            let not_remote = format!("^{remote}");
            let mut args = vec!["log", "-z", LOG_FORMAT, not_remote.as_str(), head.as_str()];
            if let Some(b) = &st.branch_head {
                args.push(b.as_str());
            }
            let out = self.run(&args).await?;
            st.unpushed = parse_log_records(&out)
                .into_iter()
                .map(|r| LocalCommit {
                    subject: r.message.lines().next().unwrap_or("").to_string(),
                    op: self.app_trailers(&r),
                    commit: r.commit,
                })
                .collect();
            let behind = format!("{head}..{remote}");
            st.behind = self.run(&["rev-list", "--count", &behind]).await?.trim().parse().unwrap_or(0);
        }

        let status = self.run(&["status", "--porcelain=v1", "-z", "--untracked-files=all"]).await?;
        let mut entries = status.split('\0').filter(|s| !s.is_empty());
        while let Some(e) = entries.next() {
            if e.len() > 3 {
                st.dirty_paths.push(e[3..].to_string());
            }
            if e.starts_with('R') || e.starts_with('C') {
                entries.next(); // original path of a rename/copy
            }
        }
        Ok(st)
    }

    /// Drop every local commit, uncommitted change and in-progress rebase/merge
    /// and make HEAD, index and work tree match `origin/<branch>` as of the last
    /// fetch (this does NOT fetch). Call it only after the attempt has been
    /// classified (pushed / absent / reported unknown); the unpushed commit is
    /// the only local evidence of what was attempted. Refuses unless
    /// [`LockedRepo::verify_ownership`] passes. Returns the new HEAD.
    pub async fn discard_to_remote(&self) -> AppResult<String> {
        self.verify_ownership().await?;
        let git_dir = self.cfg.repo_dir.join(".git");
        let rebasing = || git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists();
        if rebasing() {
            let _ = self.run_raw(&["rebase", "--abort"]).await;
        }
        if rebasing() {
            // abort failed (e.g. damaged state): forget the rebase, HEAD is reset below
            let _ = self.run_raw(&["rebase", "--quit"]).await;
        }
        for d in ["rebase-merge", "rebase-apply"] {
            if git_dir.join(d).exists() {
                tokio::fs::remove_dir_all(git_dir.join(d)).await?;
            }
        }
        if git_dir.join("MERGE_HEAD").exists() {
            let _ = self.run_raw(&["merge", "--abort"]).await;
        }
        if git_dir.join("CHERRY_PICK_HEAD").exists() {
            let _ = self.run_raw(&["cherry-pick", "--abort"]).await;
        }
        let remote = self.remote_ref();
        // -B: recreate/attach the configured branch at the remote commit even if
        // HEAD was detached or on another branch.
        self.run(&["checkout", "-q", "-f", "-B", &self.cfg.repo_branch, &remote]).await?;
        self.run(&["reset", "-q", "--hard", &remote]).await?;
        self.run(&["clean", "-fdq"]).await?;
        self.head().await
    }

    /// Fetch, then make the clone match the remote. Unlike
    /// [`LockedRepo::discard_to_remote`] this is meant for callers that have NOT
    /// classified leftovers (sync, legacy mutation path): any unpushed commits are
    /// first preserved under [`ORPHAN_REF_PREFIX`]`<sha>` and logged with their
    /// operation ids, so the evidence survives the reset. Returns the new HEAD.
    pub async fn sync_to_remote(&self) -> AppResult<String> {
        self.verify_ownership().await?;
        self.fetch().await?;
        self.reset_to_fetched_remote().await
    }

    /// The second half of [`LockedRepo::sync_to_remote`], without the fetch: preserve any
    /// unpushed commits under [`ORPHAN_REF_PREFIX`], then make the clone match
    /// `origin/<branch>` as of the last successful fetch. Used on its own when the remote is
    /// unreachable at startup, to serve the last known remote state. Returns the new HEAD.
    ///
    /// When the clone already matches the remote ([`LockedRepo::at_remote_and_clean`]) nothing
    /// is run beyond that check. Empty directories a full reset would remove are then left
    /// in place; nothing reads the work tree outside a write, and the write path removes them.
    pub async fn reset_to_fetched_remote(&self) -> AppResult<String> {
        self.verify_ownership().await?;
        if let Some(head) = self.at_remote_and_clean().await? {
            return Ok(head);
        }
        self.resolve_commit(&self.remote_ref()).await.map_err(|_| {
            AppError::Git(format!("the clone has no {} (it was never fetched)", self.remote_ref()))
        })?;
        let st = self.inspect().await?;
        if !st.is_clean() {
            self.preserve_unpushed(&st).await?;
            tracing::warn!(
                unpushed = st.unpushed.len(),
                dirty = st.dirty_paths.len(),
                rebase = st.rebase_in_progress,
                merge = st.merge_in_progress,
                "discarding leftover clone state"
            );
        }
        self.discard_to_remote().await
    }

    /// Keep the unpushed commits of `st` reachable: each unpushed tip (HEAD
    /// and/or the local branch) gets a ref `ORPHAN_REF_PREFIX<sha>`.
    pub async fn preserve_unpushed(&self, st: &CloneState) -> AppResult<()> {
        let mut tips: Vec<&String> = [&st.head, &st.branch_head].into_iter().flatten().collect();
        tips.dedup();
        for tip in tips {
            if st.unpushed.iter().any(|c| &c.commit == tip) {
                let name = format!("{ORPHAN_REF_PREFIX}{tip}");
                self.run(&["update-ref", &name, tip]).await?;
                tracing::warn!(tip = %tip, preserved_as = %name, "preserved unpushed commits");
            }
        }
        for c in &st.unpushed {
            tracing::warn!(commit = %c.commit, op_id = c.op.as_ref().map(|o| o.op_id.as_str()), subject = %c.subject, "unpushed commit left in clone");
        }
        Ok(())
    }

    // ----- reading Git objects -------------------------------------------------------

    pub async fn diff_names(&self, old: &str, new: &str) -> AppResult<Vec<Change>> {
        let out = self.run(&["diff", "--name-status", "--no-renames", "--no-ext-diff", "-z", old, new, "--"]).await?;
        Ok(parse_name_status(&out))
    }

    /// path -> blob sha for every `.cook` entry at `rev` that is a **regular file** (mode
    /// 100644 or 100755). Symbolic links (120000), submodules (160000) and anything else are
    /// never returned; use [`LockedRepo::ls_tree_entries`] to see them.
    pub async fn ls_tree_cook(&self, rev: &str) -> AppResult<HashMap<String, String>> {
        Ok(self
            .ls_tree_entries(rev)
            .await?
            .into_iter()
            .filter(|(_, e)| e.is_regular_file())
            .map(|(p, e)| (p, e.sha))
            .collect())
    }

    /// Every non-directory entry at `rev` whose name ends in `.cook`, with its mode, object
    /// type and (for blobs) size, read from `git ls-tree --long`. This includes symbolic links
    /// and submodules, so callers can report them instead of silently skipping them.
    pub async fn ls_tree_entries(&self, rev: &str) -> AppResult<HashMap<String, TreeEntry>> {
        let out = self.run(&["ls-tree", "-r", "-z", "--long", "--full-tree", rev]).await?;
        Ok(ls_tree_records(&out)
            .filter(|(p, e)| p.ends_with(".cook") && e.kind != "tree")
            .collect())
    }

    /// [`Self::ls_tree_entries`] and [`Self::ls_tree_pictures`] from one `git ls-tree`: the
    /// `.cook` entries and the entries under `images/` at `rev` (what the indexer needs).
    pub async fn ls_tree_index(&self, rev: &str) -> AppResult<(HashMap<String, TreeEntry>, HashMap<String, TreeEntry>)> {
        let out = self.run(&["ls-tree", "-r", "-z", "--long", "--full-tree", rev]).await?;
        let (mut cook, mut pictures) = (HashMap::new(), HashMap::new());
        for (p, e) in ls_tree_records(&out).filter(|(_, e)| e.kind != "tree") {
            if p.ends_with(".cook") {
                cook.insert(p, e);
            } else if crate::images::is_under_images_dir(&p) {
                pictures.insert(p, e);
            }
        }
        Ok((cook, pictures))
    }

    /// Every non-directory entry under `images/` at `rev` (picture files, docs/IMAGES.md),
    /// whatever its mode; callers keep regular files whose path matches the pattern.
    pub async fn ls_tree_pictures(&self, rev: &str) -> AppResult<HashMap<String, TreeEntry>> {
        let out = self.run(&["ls-tree", "-r", "-z", "--long", "--full-tree", rev, "--", crate::images::IMAGES_DIR]).await?;
        Ok(ls_tree_records(&out).filter(|(_, e)| e.kind != "tree").collect())
    }

    /// The tree entry at `path` in `rev` (Git objects only), `None` when absent. Fails if
    /// `rev` is unknown.
    pub(crate) async fn entry_at(&self, rev: &str, path: &str) -> AppResult<Option<TreeEntry>> {
        let commit = self.resolve_commit(rev).await?;
        let path = path.trim_start_matches('/');
        if path.is_empty() {
            return Ok(None);
        }
        let out = self.run(&["--literal-pathspecs", "ls-tree", "-z", "--long", "--full-tree", &commit, "--", path]).await?;
        Ok(ls_tree_records(&out).find(|(p, _)| p == path).map(|(_, e)| e))
    }

    /// What is at `path` in `rev` (Git objects only; the work tree is ignored): nothing (or a
    /// directory), a regular file with its blob sha, or some other entry (symbolic link,
    /// submodule). Fails if `rev` itself is unknown.
    pub async fn path_state_at(&self, rev: &str, path: &str) -> AppResult<PathState> {
        let p = path.trim_start_matches('/');
        if p.is_empty() || p.contains('\n') {
            // still validate the revision, as the other helpers do
            self.resolve_commit(rev).await?;
            return Ok(PathState::Absent);
        }
        Ok(match self.entry_at(rev, p).await? {
            None => PathState::Absent,
            Some(e) if e.kind == "tree" => PathState::Absent,
            Some(e) if e.is_regular_file() => PathState::File(e.sha),
            Some(e) => PathState::NotRegular(e),
        })
    }

    /// Blob sha of the regular file at `path` (repo-relative, `/`-separated) in `rev`, or
    /// `None` when nothing (or a directory) is there. Mode-aware: a symbolic link or a
    /// submodule at `path` is an error (`BadRequest`, naming what it is), never reported as
    /// if it were a file, so update/delete/tag preconditions cannot act on one. Reads Git
    /// objects only; fails if `rev` itself is unknown.
    pub async fn blob_sha_at(&self, rev: &str, path: &str) -> AppResult<Option<String>> {
        match self.path_state_at(rev, path).await? {
            PathState::Absent => Ok(None),
            PathState::File(sha) => Ok(Some(sha)),
            PathState::NotRegular(e) => Err(not_regular_error(path, &e)),
        }
    }

    /// [`LockedRepo::blob_sha_at`] followed by [`LockedRepo::read_file_at`] at the same
    /// revision, with the tree listed once: `entry` gives the blob sha (the same result and
    /// errors as `blob_sha_at`), and [`FileAt::read`] the content later (the same result and
    /// errors as `read_file_at`), so checks that must come between the two (an expected
    /// revision) still do.
    pub async fn file_at(&self, rev: &str, path: &str) -> AppResult<FileAt> {
        let p = path.trim_start_matches('/');
        if p.is_empty() || p.contains('\n') {
            // `blob_sha_at` and `read_file_at` treat these differently: keep both as they are
            let sha = self.blob_sha_at(rev, path).await?;
            return Ok(FileAt { sha, rev: rev.to_string(), path: path.to_string(), entry: None, bytes: None });
        }
        let entry = self.entry_at(rev, p).await?;
        Self::file_of_entry(rev, path, entry, None)
    }

    /// [`LockedRepo::file_at`] when the tree entry at `path` in `rev` is already known
    /// (`entry`, `None` when absent; listed at exactly that revision), so the tree is not
    /// listed again; `bytes`, when given, is the content of that entry's blob, which
    /// [`FileAt::read`] then uses instead of reading it (the same refusals still apply).
    /// Paths `file_at` treats specially (empty, or with a newline) go through `file_at`.
    pub async fn file_from_entry(&self, rev: &str, path: &str, entry: Option<TreeEntry>, bytes: Option<Vec<u8>>) -> AppResult<FileAt> {
        let p = path.trim_start_matches('/');
        if p.is_empty() || p.contains('\n') {
            return self.file_at(rev, path).await;
        }
        let bytes = bytes.filter(|_| entry.as_ref().is_some_and(|e| e.is_regular_file()));
        Self::file_of_entry(rev, path, entry, bytes)
    }

    fn file_of_entry(rev: &str, path: &str, entry: Option<TreeEntry>, bytes: Option<Vec<u8>>) -> AppResult<FileAt> {
        let sha = match &entry {
            None => None,
            Some(e) if e.kind == "tree" => None,
            Some(e) if e.is_regular_file() => Some(e.sha.clone()),
            Some(e) => return Err(not_regular_error(path, e)),
        };
        Ok(FileAt { sha, rev: rev.to_string(), path: path.to_string(), entry: Some(entry), bytes })
    }

    /// Whether anything other than a directory exists at `path` in `rev` (Git objects only):
    /// a regular file, and also a symbolic link or submodule ("exists, not a regular file";
    /// use [`Self::path_state_at`] to tell them apart).
    pub async fn path_exists_at(&self, rev: &str, path: &str) -> AppResult<bool> {
        Ok(!matches!(self.path_state_at(rev, path).await?, PathState::Absent))
    }

    /// Content of `path` at `rev`, `None` when absent. Reads Git objects only, by blob sha;
    /// the work tree is never consulted, so a symlink in the work tree cannot redirect it.
    /// Fails (`BadRequest`) when the entry is not a regular file (symbolic link, submodule)
    /// or is larger than `INDEX_MAX_FILE_BYTES`, and fails on non-UTF-8 content or an
    /// unknown `rev`.
    pub async fn read_file_at(&self, rev: &str, path: &str) -> AppResult<Option<String>> {
        match self.blob_at(rev, path, Some(self.cfg.security.index_max_file_bytes)).await? {
            Some(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| not_utf8_error(path)),
            None => Ok(None),
        }
    }

    /// Raw content of the regular file `path` at `rev` (`None` when absent), with the same
    /// refusals as [`LockedRepo::read_file_at`] except that the content need not be UTF-8
    /// and its size is not limited.
    pub async fn read_bytes_at(&self, rev: &str, path: &str) -> AppResult<Option<Vec<u8>>> {
        self.blob_at(rev, path, None).await
    }

    /// The blob of the regular file `path` at `rev`, `None` when nothing or a directory is
    /// there. Refuses other entries, and a blob larger than `max` bytes before reading it.
    async fn blob_at(&self, rev: &str, path: &str, max: Option<u64>) -> AppResult<Option<Vec<u8>>> {
        let entry = self.entry_at(rev, path).await?;
        self.blob_of_entry(path, entry, max).await
    }

    /// The rest of [`LockedRepo::blob_at`] once the tree entry at `path` is known.
    async fn blob_of_entry(&self, path: &str, entry: Option<TreeEntry>, max: Option<u64>) -> AppResult<Option<Vec<u8>>> {
        self.blob_of_entry_with(path, entry, max, None).await
    }

    /// [`LockedRepo::blob_of_entry`]; `known` is the blob's content when the caller already
    /// read it (the same checks run first, and no git process is started).
    async fn blob_of_entry_with(&self, path: &str, entry: Option<TreeEntry>, max: Option<u64>, known: Option<&[u8]>) -> AppResult<Option<Vec<u8>>> {
        let Some(entry) = entry else {
            return Ok(None);
        };
        if entry.kind == "tree" {
            return Ok(None);
        }
        if !entry.is_regular_file() {
            return Err(AppError::BadRequest(format!(
                "{path} is {} in the repository, not a regular file; refusing to read it",
                entry.describe()
            )));
        }
        if let Some(max) = max
            && entry.size.is_some_and(|n| n > max)
        {
            return Err(AppError::BadRequest(format!(
                "{path} is {} bytes; the limit is {max} (INDEX_MAX_FILE_BYTES)",
                entry.size.unwrap_or_default()
            )));
        }
        if let Some(b) = known {
            return Ok(Some(b.to_vec()));
        }
        let out = self.output(&["cat-file", "blob", &entry.sha], true, None).await.map_err(AppError::Git)?;
        if !out.status.success() {
            return Err(AppError::Git(format!("cat-file blob {}: {}", entry.sha, String::from_utf8_lossy(&out.stderr).trim())));
        }
        Ok(Some(out.stdout))
    }

    /// Paths at `rev` of every entry that is neither a regular file nor a directory (symbolic
    /// links, submodules), whatever their name. Nothing can be read or written at or below
    /// such a path.
    pub async fn special_entries_at(&self, rev: &str) -> AppResult<HashMap<String, TreeEntry>> {
        let out = self.run(&["ls-tree", "-r", "-z", "--long", "--full-tree", rev]).await?;
        Ok(ls_tree_records(&out)
            .filter(|(_, e)| e.kind != "tree" && !e.is_regular_file())
            .collect())
    }

    /// [`Self::ls_tree_entries`] and [`Self::special_entries_at`] from one `git ls-tree`.
    pub async fn ls_tree_entries_and_special(&self, rev: &str) -> AppResult<(HashMap<String, TreeEntry>, HashMap<String, TreeEntry>)> {
        let out = self.run(&["ls-tree", "-r", "-z", "--long", "--full-tree", rev]).await?;
        let (mut cook, mut special) = (HashMap::new(), HashMap::new());
        for (p, e) in ls_tree_records(&out).filter(|(_, e)| e.kind != "tree") {
            if !e.is_regular_file() {
                special.insert(p.clone(), e.clone());
            }
            if p.ends_with(".cook") {
                cook.insert(p, e);
            }
        }
        Ok((cook, special))
    }

    /// Blob sha of `path` at HEAD (see [`LockedRepo::blob_sha_at`]).
    pub async fn blob_sha(&self, path: &str) -> AppResult<Option<String>> {
        self.blob_sha_at("HEAD", path).await
    }

    // ----- operation trailers in history ---------------------------------------------

    /// The committer identity this application writes with (`GIT_AUTHOR_NAME <GIT_AUTHOR_EMAIL>`).
    pub fn committer_identity(&self) -> String {
        format!("{} <{}>", self.cfg.author_name, self.cfg.author_email)
    }

    /// The operation trailers of a commit, if it counts as an application operation record:
    /// the committer must be the application's own identity ([`Self::committer_identity`]) and
    /// the message's last paragraph must be an application trailer block
    /// ([`parse_op_trailers_strict`]). A commit made by anyone else is never replay evidence,
    /// whatever its message says. (The committer identity is not authenticated by Git: anyone
    /// who can push can set it. It filters out commits made through Forgejo's editor or by
    /// people with their own identity, not a deliberate forger; see docs/MCP.md.)
    fn app_trailers(&self, r: &LogRecord) -> Option<OpTrailers> {
        // Commits written before the rename carry the old default name. They stay valid replay
        // evidence, but only where the name was never configured (it is the default today).
        let legacy = self.cfg.author_name == DEFAULT_AUTHOR_NAME && r.committer == format!("{LEGACY_AUTHOR_NAME} <{}>", self.cfg.author_email);
        if r.committer != self.committer_identity() && !legacy {
            return None;
        }
        parse_op_trailers_strict(&r.message)
    }

    /// Find the commit reachable from `rev` that carries operation id `op_id`, looking
    /// only at commits from the last `max_age_days` days (the replay window). Only
    /// messages whose final paragraph passes [`parse_op_trailers_strict`] count. If
    /// several commits carry the id, the oldest is returned.
    pub async fn find_operation_recent(&self, rev: &str, max_age_days: u32, op_id: &str) -> AppResult<Option<OperationRecord>> {
        if op_id.is_empty() || op_id.contains('\n') {
            return Ok(None);
        }
        let rev = self.resolve_commit(rev).await?;
        let grep = format!("--grep={TRAILER_OP_ID}: {op_id}");
        let since = format!("--since={max_age_days}.days.ago");
        let out = self.run(&["log", "-z", "--reverse", "-F", &grep, &since, LOG_FORMAT, &rev]).await?;
        Ok(parse_log_records(&out).into_iter().find_map(|r| {
            self.app_trailers(&r).filter(|t| t.op_id == op_id).map(|trailers| OperationRecord { commit: r.commit, committed_at: r.committed_at, trailers })
        }))
    }

    /// Files changed by one commit relative to its first parent (or everything it adds
    /// when it is a root commit).
    pub async fn commit_changes(&self, commit: &str) -> AppResult<Vec<Change>> {
        let commit = self.resolve_commit(commit).await?;
        let out = self.run(&["diff-tree", "-r", "--root", "--no-commit-id", "--name-status", "--no-renames", "--no-ext-diff", "-z", &commit]).await?;
        Ok(parse_name_status(&out))
    }

    // ----- the history of one file ---------------------------------------------------
    //
    // The service reads history through the lock-free [`HistoryReader`]. These three are the
    // implementation it replaced (the whole log read under the lock), kept for test builds so
    // the tests can compare the two.

    /// Every commit reachable from `rev` that changed the file that is at `path` in `rev`,
    /// newest first, following renames (`git log --follow`), with the file's path and blob in
    /// each. Commits that deleted the file are left out. Git objects only.
    #[cfg(any(test, feature = "testing"))]
    pub async fn file_history(&self, rev: &str, path: &str) -> AppResult<Vec<FileVersion>> {
        let rev = self.resolve_commit(rev).await?;
        let path = path.trim_start_matches('/');
        if path.is_empty() || path.contains('\n') {
            return Ok(vec![]);
        }
        let out = self.run(&["--literal-pathspecs", "log", "--follow", "-z", "--raw", "--no-abbrev", "--no-color", LOG_FORMAT, &rev, "--", path]).await?;
        Ok(parse_file_log(&out))
    }

    /// A user-supplied commit name (full or abbreviated hex, at least 4 digits) resolved to a
    /// full sha that is an ancestor of (or equal to) `tip`. Anything else, including names
    /// that are not hex (`HEAD~1`, a branch), is `NotFound`.
    #[cfg(any(test, feature = "testing"))]
    pub async fn resolve_history_commit(&self, name: &str, tip: &str) -> AppResult<String> {
        let n = name.trim().to_ascii_lowercase();
        let not_found = || AppError::NotFound(format!("commit {name:?} is not in this recipe's history"));
        if n.len() < 4 || n.len() > 64 || !n.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(not_found());
        }
        let full = self.resolve_commit(&n).await.map_err(|_| not_found())?;
        if !self.is_ancestor(&full, tip).await.unwrap_or(false) {
            return Err(not_found());
        }
        Ok(full)
    }

    /// Unified diff of one file between the first parent of `commit` (at `old_path`) and
    /// `commit` (at `new_path`); against nothing when `commit` has no parent.
    #[cfg(any(test, feature = "testing"))]
    pub async fn file_diff(&self, commit: &str, old_path: &str, new_path: &str) -> AppResult<String> {
        let commit = self.resolve_commit(commit).await?;
        let parent_spec = format!("{commit}^1^{{commit}}");
        let (has_parent, parent, _) = self.run_raw(&["rev-parse", "--verify", "--quiet", &parent_spec]).await?;
        let parent = parent.trim().to_string();
        let mut paths = vec![new_path];
        if old_path != new_path {
            paths.push(old_path);
        }
        let mut args: Vec<&str> = if has_parent && !parent.is_empty() {
            vec!["--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv", "--no-color", "-M", parent.as_str(), commit.as_str(), "--"]
        } else {
            vec!["--literal-pathspecs", "diff-tree", "-p", "--root", "--no-commit-id", "--no-ext-diff", "--no-textconv", "--no-color", "-M", commit.as_str(), "--"]
        };
        args.extend(paths);
        self.run(&args).await
    }

    // ----- work tree -----------------------------------------------------------------

    /// Content of `rel` at HEAD, read from Git objects (see [`LockedRepo::read_file_at`]),
    /// never through the work tree. `None` when absent. Uncommitted work-tree edits are not
    /// visible here.
    pub async fn read_file(&self, rel: &str) -> AppResult<Option<String>> {
        let rel_path = safe_rel_path(rel)?;
        let rel = rel_path.to_string_lossy().to_string();
        self.read_file_at("HEAD", &rel).await
    }

    /// Resolve `rel` (already checked by [`safe_rel_path`]) to a path in the work tree that is
    /// safe to write or remove: no component (directory or the file itself) may be a symbolic
    /// link, every directory on the way must be a real directory, the file itself (if it
    /// exists) a regular file, and the resolved parent must stay inside the clone. With
    /// `create_dirs` missing directories are created one at a time; without it `Ok(None)` is
    /// returned when a directory on the way does not exist.
    async fn checked_work_path(&self, rel: &Path, create_dirs: bool) -> AppResult<Option<PathBuf>> {
        let root = tokio::fs::canonicalize(&self.cfg.repo_dir).await?;
        let comps: Vec<_> = rel.components().collect();
        let refuse = |p: &Path, what: &str| {
            AppError::BadRequest(format!(
                "refusing to write {}: {} {what} in the repository work tree",
                rel.display(),
                p.strip_prefix(&root).unwrap_or(p).display()
            ))
        };
        let mut p = root.clone();
        for (i, c) in comps.iter().enumerate() {
            p.push(c);
            let last = i + 1 == comps.len();
            match tokio::fs::symlink_metadata(&p).await {
                Ok(m) if m.file_type().is_symlink() => return Err(refuse(&p, "is a symbolic link")),
                Ok(m) if !last && !m.is_dir() => return Err(refuse(&p, "is not a directory")),
                Ok(m) if last && !m.is_file() => return Err(refuse(&p, "is not a regular file")),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if last {
                        break;
                    }
                    if !create_dirs {
                        return Ok(None);
                    }
                    match tokio::fs::create_dir(&p).await {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                            if !tokio::fs::symlink_metadata(&p).await?.is_dir() {
                                return Err(refuse(&p, "is not a directory"));
                            }
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        let parent = p.parent().map(Path::to_path_buf).unwrap_or_else(|| root.clone());
        let canon_parent = tokio::fs::canonicalize(&parent).await?;
        if !canon_parent.starts_with(&root) || p.file_name().is_none() {
            return Err(refuse(&p, "resolves outside the clone"));
        }
        Ok(Some(canon_parent.join(p.file_name().unwrap_or_default())))
    }

    /// Write `content` to `rel` in the work tree. Refuses (`BadRequest`) when `rel` fails
    /// [`safe_rel_path`], when any directory on the way or the file itself is a symbolic link
    /// (so a committed symlink cannot redirect a write outside the clone), or when the
    /// resolved location is outside the clone.
    pub async fn write_file(&self, rel: &str, content: &str) -> AppResult<()> {
        self.write_at(safe_rel_path(rel)?, content.as_bytes()).await
    }

    /// Remove `rel` from the work tree (a no-op when it does not exist). Same refusals as
    /// [`LockedRepo::write_file`]: a symlinked path component or a symlink target is never
    /// followed or removed.
    pub async fn remove_file(&self, rel: &str) -> AppResult<()> {
        self.remove_at(safe_rel_path(rel)?).await
    }

    /// Write a picture file (`images/<hh>/<sha256>[.thumb].<ext>`, checked against the
    /// pattern) to the work tree, with the same symlink refusals as [`LockedRepo::write_file`].
    pub async fn write_picture(&self, rel: &str, bytes: &[u8]) -> AppResult<()> {
        self.write_at(picture_rel_path(rel)?, bytes).await
    }

    /// Remove a picture file from the work tree (a no-op when absent); see [`LockedRepo::remove_file`].
    pub async fn remove_picture(&self, rel: &str) -> AppResult<()> {
        self.remove_at(picture_rel_path(rel)?).await
    }

    async fn write_at(&self, rel: PathBuf, bytes: &[u8]) -> AppResult<()> {
        let p = self
            .checked_work_path(&rel, true)
            .await?
            .ok_or_else(|| AppError::Internal(format!("cannot create the directories for {}", rel.display())))?;
        tokio::fs::write(&p, bytes).await?;
        Ok(())
    }

    async fn remove_at(&self, rel: PathBuf) -> AppResult<()> {
        let Some(p) = self.checked_work_path(&rel, false).await? else {
            return Ok(());
        };
        match tokio::fs::remove_file(&p).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    // ----- commit and push ------------------------------------------------------------

    /// Stage everything in the work tree and create one local commit with the
    /// message from [`render_commit_message`]`(message, created_by, op)`. Does not
    /// push. Returns the new commit sha, or `None` when there was nothing to
    /// commit. Client hooks are skipped and signing is disabled; `#` lines in `message` are kept.
    pub async fn commit(&self, message: &str, created_by: Option<&str>, op: Option<&OpTrailers>) -> AppResult<Option<String>> {
        let full = render_commit_message(message, created_by, op)?;
        if full.trim().is_empty() {
            return Err(AppError::BadRequest("empty commit message".into()));
        }
        self.run(&["add", "-A"]).await?;
        let (clean, _, err) = self.run_raw(&["diff", "--cached", "--quiet"]).await?;
        if clean {
            return Ok(None);
        }
        if !err.trim().is_empty() {
            return Err(AppError::Git(format!("diff --cached: {}", err.trim())));
        }
        let (ok, _, err) = self.run_raw_in(&["commit", "-q", "--no-verify", "--cleanup=whitespace", "-F", "-"], true, Some(&full)).await?;
        if !ok {
            return Err(AppError::Git(format!("commit failed: {}", err.trim())));
        }
        // the sha (`rev-parse HEAD`) and the committer time in one process; the sha is
        // remembered as a commit for the reads after the push, the time for the operation record
        let out = self.run(&["show", "-s", "--no-show-signature", "--format=%H%n%ct", "HEAD"]).await?;
        let mut lines = out.lines().map(str::trim);
        let sha = lines.next().unwrap_or_default().to_string();
        if !is_full_sha(&sha) {
            return Ok(Some(self.resolve_commit("HEAD").await?));
        }
        self.note_commit(&sha);
        if let Some(t) = lines.next().and_then(|t| t.parse::<i64>().ok())
            && let Ok(mut m) = self.commit_times.lock()
        {
            m.insert(sha.clone(), t);
        }
        Ok(Some(sha))
    }

    /// Committer time (unix seconds) of `commit` when [`LockedRepo::commit`] made it during
    /// this hold, without asking git.
    pub fn known_commit_time(&self, commit: &str) -> Option<i64> {
        self.commit_times.lock().ok()?.get(commit).copied()
    }

    /// Attempt a fast-forward push of HEAD to `origin/<branch>`. Never forces and
    /// never rebases. See [`PushOutcome`] for the meaning of each result; the
    /// local commit is left in place in every case.
    pub async fn push(&self) -> PushOutcome {
        let head = match self.head().await {
            Ok(h) => h,
            Err(e) => return PushOutcome::Unknown(format!("cannot resolve HEAD: {e}")),
        };
        self.push_commit(&head).await
    }

    /// [`LockedRepo::push`] when HEAD is already known: `head` must be the full sha HEAD names
    /// (what [`LockedRepo::commit`] just returned), so `git rev-parse HEAD` is not run again.
    pub async fn push_commit(&self, head: &str) -> PushOutcome {
        let head = head.to_string();
        let dst = format!("refs/heads/{}", self.cfg.repo_branch);
        let refspec = format!("{head}:{dst}");
        let out = match self.output(&["push", "--porcelain", "--no-verify", "origin", &refspec], true, None).await {
            Ok(o) => o,
            Err(e) => return PushOutcome::Unknown(e),
        };
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let outcome = classify_push(out.status.success(), &stdout, &stderr, &dst, &head);
        if let PushOutcome::Pushed(c) = &outcome
            && let Ok(mut v) = self.pushed.lock()
        {
            v.push_back(c.to_ascii_lowercase());
            while v.len() > PUSHED_MEMORY {
                v.pop_front();
            }
        }
        outcome
    }

    /// Fetch and report whether `commit` is now reachable from `origin/<branch>`.
    /// Use after [`PushOutcome::Unknown`] when the commit sha is still known.
    pub async fn remote_presence(&self, commit: &str) -> AppResult<RemotePresence> {
        if let Err(e) = self.fetch().await {
            return Ok(RemotePresence::Unreachable(e.to_string()));
        }
        Ok(if self.is_ancestor(commit, &self.remote_ref()).await? { RemotePresence::Present } else { RemotePresence::Absent })
    }

    /// Convenience path for the existing mutation code: [`LockedRepo::commit`],
    /// then [`LockedRepo::push`], and classify. Never rebases or retries.
    ///
    /// * `Ok(None)`: nothing to commit.
    /// * `Ok(Some(sha))`: pushed (including an `Unknown` push later confirmed
    ///   present on the remote).
    /// * `Err(AppError::Conflict)`: the remote advanced; nothing was published and
    ///   the local commit was discarded (the clone is at the fetched remote).
    /// * `Err(AppError::Git)` saying "not saved": declined, or unknown and then
    ///   confirmed absent; the local commit was discarded.
    /// * `Err(AppError::Git)` saying "outcome unknown": the remote could not be
    ///   checked; the commit is left in the clone as evidence.
    pub async fn commit_and_push(&self, message: &str, created_by: Option<&str>, op: Option<&OpTrailers>) -> AppResult<Option<String>> {
        let Some(commit) = self.commit(message, created_by, op).await? else {
            return Ok(None);
        };
        match self.push_commit(&commit).await {
            PushOutcome::Pushed(c) => Ok(Some(c)),
            PushOutcome::Rejected => {
                tracing::warn!(%commit, "push rejected: remote advanced; discarding local commit");
                let _ = self.fetch().await;
                self.discard_to_remote().await?;
                Err(AppError::Conflict(
                    "the recipe repository changed while saving; nothing was saved, reload and try again".into(),
                ))
            }
            PushOutcome::Declined(why) => {
                tracing::warn!(%commit, reason = %why, "push declined by remote; discarding local commit");
                self.discard_to_remote().await?;
                Err(AppError::Git(format!("not saved: the remote refused the push: {why}")))
            }
            PushOutcome::Unknown(why) => match self.remote_presence(&commit).await? {
                RemotePresence::Present => Ok(Some(commit)),
                RemotePresence::Absent => {
                    tracing::warn!(%commit, error = %why, "push failed and commit is absent from remote; discarding");
                    self.discard_to_remote().await?;
                    Err(AppError::Git(format!("not saved: push failed: {why}")))
                }
                RemotePresence::Unreachable(e) => {
                    tracing::error!(%commit, error = %why, check = %e, "push outcome unknown; keeping local commit");
                    Err(AppError::Git(format!("push outcome unknown (commit {commit}): {why}")))
                }
            },
        }
    }
}

/// A `[remote rejected]` push that lost a race for the branch ref on the remote (another push
/// held the ref lock or moved the ref between the remote's check and its update). These are the
/// messages `git receive-pack` produces for that case (the porcelain summary differs between
/// git versions; the `cannot lock ref` line comes on stderr as `remote: error: ...`).
fn lost_ref_race(summary: &str, stderr: &str) -> bool {
    const SUMMARY: [&str; 4] = ["(failed to update ref)", "(failed to lock)", "(reference already exists)", "(incorrect old value provided)"];
    SUMMARY.iter().any(|p| summary.contains(p)) || stderr.contains("cannot lock ref")
}

/// The error for a file whose content is not UTF-8 text (422 `invalid_utf8`).
pub fn not_utf8_error(path: &str) -> AppError {
    let path = path.trim_start_matches('/');
    AppError::Unprocessable {
        message: format!(
            "{path} is not UTF-8 text in the repository, so it cannot be read or edited as a recipe; replace its whole text \
             (an update with `cook` and the file's current revision), delete it, or fix it in the repository"
        ),
        reason: "invalid_utf8",
        path: Some(path.to_string()),
    }
}

/// Classify `git push --porcelain` output for destination ref `dst`.
fn classify_push(success: bool, stdout: &str, stderr: &str, dst: &str, head: &str) -> PushOutcome {
    // porcelain ref lines: "<flag>\t<src>:<dst>\t<summary>"
    let line = stdout.lines().find_map(|l| {
        let mut f = l.splitn(3, '\t');
        let (flag, refs, summary) = (f.next()?, f.next()?, f.next().unwrap_or(""));
        (refs.rsplit_once(':').map(|(_, d)| d) == Some(dst)).then(|| (flag.to_string(), summary.to_string()))
    });
    match line {
        Some((flag, _)) if success && matches!(flag.as_str(), " " | "*" | "=" | "+") => PushOutcome::Pushed(head.to_string()),
        Some((flag, summary)) if flag == "!" => {
            if summary.starts_with("[remote rejected]") && lost_ref_race(&summary, stderr) {
                // the remote could not update the branch because another push held or moved the
                // ref at that moment: nothing was published, like a non-fast-forward rejection
                PushOutcome::Rejected
            } else if summary.starts_with("[remote rejected]") {
                PushOutcome::Declined(summary)
            } else if summary.starts_with("[rejected]") {
                PushOutcome::Rejected
            } else {
                PushOutcome::Unknown(format!("{summary} {stderr}").trim().to_string())
            }
        }
        None if success => PushOutcome::Pushed(head.to_string()),
        _ => PushOutcome::Unknown(if stderr.is_empty() { stdout.trim().to_string() } else { stderr.to_string() }),
    }
}

// ----- lock-free reads of one file's history ----------------------------------------------

/// The incremental form of the `git log --follow -z --raw` parser: bytes go in as they arrive
/// ([`FileLogStream::feed`], then [`FileLogStream::finish`] at the end of the output) and
/// [`FileLogStream::next_version`] hands out each record once every token it depends on has
/// arrived. Records, their order and their fields are exactly what parsing the whole output
/// at once gives (the test-only `parse_file_log`, which the tests compare it with): a record
/// is only decided when the token after its last raw entry (or the end) is known, and the
/// output is split into tokens at NUL bytes, which UTF-8 decoding never merges.
#[derive(Default)]
struct FileLogStream {
    /// Complete tokens not yet consumed (`toks[pos..]`).
    toks: Vec<String>,
    pos: usize,
    /// Bytes of the token still being received.
    partial: Vec<u8>,
    eof: bool,
    /// Deletions of a record already parsed and not yet handed out (the deletion log only).
    ready: VecDeque<FileDeletion>,
}

/// What [`FileLogStream::record_at`] found at the current position.
enum LogStep {
    /// Not enough tokens yet to decide.
    NeedMore,
    /// Nothing left (only at the end of the output).
    Done,
    /// Tokens consumed; `Some` when they made a version of the file.
    Record(usize, Option<FileVersion>),
}

impl FileLogStream {
    fn feed(&mut self, mut bytes: &[u8]) {
        while let Some(n) = bytes.iter().position(|b| *b == 0) {
            self.partial.extend_from_slice(&bytes[..n]);
            let tok = String::from_utf8_lossy(&self.partial).into_owned();
            self.toks.push(tok);
            self.partial.clear();
            bytes = &bytes[n + 1..];
        }
        self.partial.extend_from_slice(bytes);
    }

    /// The end of the output: what follows the last NUL is the final token (as `split` makes it).
    fn finish(&mut self) {
        if !self.eof {
            let tok = String::from_utf8_lossy(&self.partial).into_owned();
            self.toks.push(tok);
            self.partial.clear();
            self.eof = true;
        }
    }

    /// The next version of the file, `None` when more output is needed (or, after
    /// [`Self::finish`], when there is none). Records that are not versions (a merge, a
    /// deletion) are skipped.
    fn next_version(&mut self) -> Option<FileVersion> {
        loop {
            match self.record_at() {
                LogStep::NeedMore | LogStep::Done => {
                    if self.pos > 256 {
                        self.toks.drain(..self.pos);
                        self.pos = 0;
                    }
                    return None;
                }
                LogStep::Record(next, v) => {
                    self.pos = next;
                    if v.is_some() {
                        return v;
                    }
                }
            }
        }
    }

    /// One step of `parse_file_log` at `pos`, or `NeedMore` when any token it looks at has
    /// not arrived yet.
    fn record_at(&self) -> LogStep {
        let toks = &self.toks;
        let len = toks.len();
        let is_sha = |s: &str| (s.len() == 40 || s.len() == 64) && s.bytes().all(|c| c.is_ascii_hexdigit());
        let mut i = self.pos;
        if i + 3 >= len {
            return if self.eof { LogStep::Done } else { LogStep::NeedMore };
        }
        let commit = toks[i].trim();
        if !is_sha(commit) {
            return LogStep::Record(i + 1, None);
        }
        let committed_at = toks[i + 1].trim().parse().unwrap_or(0);
        let committer = toks[i + 2].trim().to_string();
        let message = toks[i + 3].to_string();
        i += 4;
        let mut entry: Option<(FileVersion, char)> = None;
        loop {
            if i >= len {
                if !self.eof {
                    return LogStep::NeedMore;
                }
                break;
            }
            let raw = toks[i].trim_start_matches('\n');
            if !raw.starts_with(':') {
                break;
            }
            let f: Vec<&str> = raw.trim_start_matches(':').split(' ').collect();
            let status = f.get(4).and_then(|s| s.chars().next()).unwrap_or('M');
            let two = matches!(status, 'R' | 'C');
            let need = if two { i + 2 } else { i + 1 };
            if need >= len && !self.eof {
                return LogStep::NeedMore;
            }
            let (old_path, path) = if two {
                (toks.get(i + 1).map(|s| s.to_string()), toks.get(i + 2).map(|s| s.to_string()).unwrap_or_default())
            } else {
                (None, toks.get(i + 1).map(|s| s.to_string()).unwrap_or_default())
            };
            let old_blob = f.get(2).map(|s| s.to_string()).filter(|s| !NULL_SHA.contains(&s.as_str()));
            let blob = f.get(3).map(|s| s.to_string()).unwrap_or_default();
            let fv = FileVersion { commit: commit.to_string(), committed_at, committer: committer.clone(), message: message.clone(), path, old_path, blob, old_blob };
            entry = Some((fv, status));
            i += if two { 3 } else { 2 };
        }
        let v = entry.filter(|(fv, status)| *status != 'D' && !fv.path.is_empty()).map(|(fv, _)| fv);
        LogStep::Record(i, v)
    }
}

// ----- the log of deleted recipe files (service/deleted.rs) ------------------------------

/// One `.cook` file that one commit deleted, from [`HistoryReader::deletion_log`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDeletion {
    pub commit: String,
    /// Committer time, seconds since the epoch.
    pub committed_at: i64,
    /// `Name <email>` of the committer.
    pub committer: String,
    /// The whole commit message (subject, body, trailers).
    pub message: String,
    /// The deleted file's path.
    pub path: String,
    /// Blob sha of the file before the commit (in its first parent).
    pub blob: String,
}

impl FileDeletion {
    /// `(created_by, op_type)`: [`history_trailers`].
    pub fn trailers(&self) -> (Option<String>, Option<String>) {
        history_trailers(&self.message)
    }
}

/// The `git log` arguments of [`HistoryReader::deletion_log`] after the starting commit:
/// renames are detected (`-M`), so a moved file is a rename and not a deletion, and only
/// deletions are shown. Merges show no raw entries without `-m`, so a deletion made only
/// in a merge's conflict resolution is not listed.
const DELETION_LOG_ARGS: [&str; 7] = ["log", "-M", "--diff-filter=D", "-z", "--raw", "--no-abbrev", "--no-color"];

/// Parse `git log -z --raw --no-abbrev --diff-filter=D` output in [`LOG_FORMAT`] all at once:
/// every deleted `.cook` file of every commit, in log order and, within one commit, in the
/// order git lists them. Raw entries that are not deletions, of other files, or without an old
/// blob are left out. The streaming parser ([`FileLogStream::next_deletion`]) gives the same.
pub fn parse_deletion_log(out: &str) -> Vec<FileDeletion> {
    let mut p = FileLogStream::default();
    p.feed(out.as_bytes());
    p.finish();
    let mut v = vec![];
    while let Some(d) = p.next_deletion() {
        v.push(d);
    }
    v
}

impl FileLogStream {
    /// The next deleted `.cook` file of the deletion log (see [`parse_deletion_log`]), `None`
    /// when more output is needed (or, after [`Self::finish`], when there is none).
    fn next_deletion(&mut self) -> Option<FileDeletion> {
        loop {
            if let Some(d) = self.ready.pop_front() {
                return Some(d);
            }
            match self.deletions_at() {
                LogStep::NeedMore | LogStep::Done => {
                    if self.pos > 256 {
                        self.toks.drain(..self.pos);
                        self.pos = 0;
                    }
                    return None;
                }
                LogStep::Record(next, _) => self.pos = next,
            }
        }
    }

    /// One record of the deletion log at `pos`: its deletions go to `ready`.
    fn deletions_at(&mut self) -> LogStep {
        let len = self.toks.len();
        let is_sha = |s: &str| (s.len() == 40 || s.len() == 64) && s.bytes().all(|c| c.is_ascii_hexdigit());
        let mut i = self.pos;
        if i + 3 >= len {
            return if self.eof { LogStep::Done } else { LogStep::NeedMore };
        }
        let toks = &self.toks;
        let commit = toks[i].trim();
        if !is_sha(commit) {
            return LogStep::Record(i + 1, None);
        }
        let committed_at = toks[i + 1].trim().parse().unwrap_or(0);
        let committer = toks[i + 2].trim().to_string();
        let message = toks[i + 3].to_string();
        i += 4;
        let mut found: Vec<FileDeletion> = vec![];
        loop {
            if i >= len {
                if !self.eof {
                    return LogStep::NeedMore;
                }
                break;
            }
            let raw = toks[i].trim_start_matches('\n');
            if !raw.starts_with(':') {
                break;
            }
            let f: Vec<&str> = raw.trim_start_matches(':').split(' ').collect();
            let status = f.get(4).and_then(|s| s.chars().next()).unwrap_or('M');
            let two = matches!(status, 'R' | 'C');
            let need = if two { i + 2 } else { i + 1 };
            if need >= len && !self.eof {
                return LogStep::NeedMore;
            }
            let path = toks.get(if two { i + 2 } else { i + 1 }).cloned().unwrap_or_default();
            let old_blob = f.get(2).map(|s| s.to_string()).filter(|s| is_sha(s) && !NULL_SHA.contains(&s.as_str()));
            if status == 'D'
                && path.ends_with(".cook")
                && !path.contains('\n')
                && let Some(blob) = old_blob
            {
                found.push(FileDeletion { commit: commit.to_string(), committed_at, committer: committer.clone(), message: message.clone(), path, blob });
            }
            i += if two { 3 } else { 2 };
        }
        self.ready.extend(found);
        LogStep::Record(i, None)
    }
}

/// A running deletion log ([`HistoryReader::deletion_log`]): deletions are read as git
/// writes them, and git is stopped (killed and reaped) by [`DeletionLog::stop`] as soon as the
/// caller has enough. Dropping it kills git too.
pub struct DeletionLog {
    child: tokio::process::Child,
    stdout: Option<tokio::process::ChildStdout>,
    err_task: Option<tokio::task::JoinHandle<String>>,
    parser: FileLogStream,
    buf: Vec<u8>,
    eof: bool,
}

impl DeletionLog {
    /// The next deleted `.cook` file, newest first; `None` at the end of the log. A git
    /// failure is an error ([`deletion_log_lost_object`] tells whether to try again).
    pub async fn next(&mut self) -> AppResult<Option<FileDeletion>> {
        use tokio::io::AsyncReadExt;
        loop {
            if let Some(d) = self.parser.next_deletion() {
                return Ok(Some(d));
            }
            if self.eof {
                return Ok(None);
            }
            let Some(stdout) = self.stdout.as_mut() else { return Ok(None) };
            let n = stdout.read(&mut self.buf).await?;
            if n == 0 {
                self.parser.finish();
                self.eof = true;
                self.stdout = None;
                let status = self.child.wait().await?;
                let err = match self.err_task.take() {
                    Some(t) => t.await.unwrap_or_default(),
                    None => String::new(),
                };
                if !status.success() {
                    return Err(AppError::Git(format!("git log (deleted recipes): {}", err.trim())));
                }
            } else {
                let chunk = self.buf[..n].to_vec();
                self.parser.feed(&chunk);
            }
        }
    }

    /// Stop git without reading the rest: our end of its stdout is closed first, so it
    /// cannot stay blocked writing to a full pipe.
    pub async fn stop(mut self) {
        self.stdout = None;
        if !self.eof {
            let _ = self.child.start_kill();
            let _ = self.child.wait().await;
        }
        if let Some(t) = self.err_task.take() {
            t.abort();
        }
    }
}

/// Whether a deletion-log error says an object could not be read (a repack beside the
/// lock-free reader); such a read is tried once more.
pub fn deletion_log_lost_object(e: &AppError) -> bool {
    matches!(e, AppError::Git(m) if object_went_missing(m))
}

/// Whether git's error output says an object could not be read: what a repack running beside
/// a lock-free reader can cause (the pack it was reading is deleted after the new one is
/// written). Such a read is tried once more.
fn object_went_missing(stderr: &str) -> bool {
    let e = stderr.to_ascii_lowercase();
    ["unable to read", "bad object", "missing blob", "missing tree", "missing commit", "could not read", "packfile", "loose object", "corrupt"]
        .iter()
        .any(|p| e.contains(p))
}

/// How much of a file's history [`HistoryReader::file_history_until`] reads.
#[derive(Debug, Clone, Copy)]
pub enum HistoryStop<'s> {
    /// All of it.
    All,
    /// The first `n` versions.
    Count(usize),
    /// Up to the version made by `commit` (a full sha) and `then` more after it; all of it
    /// when `commit` is not among them.
    After { commit: &'s str, then: usize },
}

/// Read-only access to one file's history (the history endpoints and the restore write),
/// without the repository lock: [`GitRepo::history_reader`]. Every command reads Git objects
/// named by full sha (a tip resolved once, then commits and blobs found from it) and never
/// the work tree or the index, and runs with `--no-optional-locks`, so it takes no lock file
/// in `.git` either (the writer removes lock files it finds as stale when it takes the
/// repository lock: [`clear_stale_git_locks`]). Objects never change, so what a write, fetch
/// or reset does meanwhile cannot change the answer; a read whose object vanished (a repack
/// deleting the pack it had open) is tried once more. The one read that is not of an object,
/// `HEAD` (the tip when the index has none), stays under the lock: see `history_tip` in
/// `service/history.rs`.
pub struct HistoryReader<'a> {
    dir: &'a Path,
    /// Full shas proven to name commits (as [`LockedRepo`] keeps them).
    commits: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl GitRepo {
    /// A [`HistoryReader`] for the clone; takes no lock.
    pub fn history_reader(&self) -> HistoryReader<'_> {
        HistoryReader { dir: &self.cfg.repo_dir, commits: Default::default() }
    }
}

impl LockedRepo<'_> {
    /// A [`HistoryReader`] for the clone while this lock is held (the restore write), knowing
    /// the commits this hold has resolved.
    pub fn history_reader(&self) -> HistoryReader<'_> {
        let known = self.commits.lock().map(|c| c.clone()).unwrap_or_default();
        HistoryReader { dir: &self.cfg.repo_dir, commits: std::sync::Mutex::new(known) }
    }
}

impl HistoryReader<'_> {
    fn cmd(&self, args: &[&str]) -> Command {
        note_git_spawn(self.dir, args.iter().find(|a| !a.starts_with('-')).copied().unwrap_or(""));
        let mut c = command(Some(self.dir));
        c.arg("--no-optional-locks").args(["-c", "core.quotepath=off"]).args(args);
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    /// Run git once: `(success, stdout, stderr)`.
    async fn output_once(&self, args: &[&str]) -> AppResult<(bool, Vec<u8>, String)> {
        let what = args.iter().find(|a| !a.starts_with('-')).copied().unwrap_or("");
        let out = tokio::time::timeout(GIT_TIMEOUT, self.cmd(args).output())
            .await
            .map_err(|_| AppError::Git(format!("git {what} timed out")))?
            .map_err(|e| AppError::Git(format!("cannot run git: {e}")))?;
        Ok((out.status.success(), out.stdout, String::from_utf8_lossy(&out.stderr).into_owned()))
    }

    /// [`Self::output_once`], tried once more when an object went missing.
    async fn output(&self, args: &[&str]) -> AppResult<(bool, Vec<u8>, String)> {
        let first = self.output_once(args).await?;
        if !first.0 && object_went_missing(&first.2) {
            tracing::debug!(args = ?args, error = %first.2.trim(), "a lock-free git read lost an object; trying once more");
            return self.output_once(args).await;
        }
        Ok(first)
    }

    /// stdout of a command that must succeed (the error text of [`LockedRepo::run`]).
    async fn run(&self, args: &[&str]) -> AppResult<String> {
        let (ok, out, err) = self.output(args).await?;
        if ok {
            Ok(String::from_utf8_lossy(&out).into_owned())
        } else {
            Err(AppError::Git(format!("git {}: {}", args.join(" "), err.trim())))
        }
    }

    pub(crate) fn note_commit(&self, sha: &str) {
        if is_full_sha(sha)
            && let Ok(mut c) = self.commits.lock()
        {
            c.insert(sha.to_string());
        }
    }

    /// [`LockedRepo::resolve_commit`].
    pub async fn resolve_commit(&self, rev: &str) -> AppResult<String> {
        if rev.starts_with('-') {
            return Err(AppError::Git(format!("invalid revision {rev:?}")));
        }
        if is_full_sha(rev) && self.commits.lock().is_ok_and(|c| c.contains(rev)) {
            return Ok(rev.to_string());
        }
        let spec = format!("{rev}^{{commit}}");
        let (ok, out, _) = self.output(&["rev-parse", "--verify", "--quiet", &spec]).await?;
        if ok {
            let sha = String::from_utf8_lossy(&out).trim().to_string();
            self.note_commit(&sha);
            Ok(sha)
        } else {
            Err(AppError::Git(format!("unknown revision {rev:?}")))
        }
    }

    /// [`LockedRepo::is_ancestor`].
    async fn is_ancestor(&self, ancestor: &str, descendant: &str) -> AppResult<bool> {
        let (ok, _, err) = self.output(&["merge-base", "--is-ancestor", ancestor, descendant]).await?;
        if ok {
            return Ok(true);
        }
        if err.trim().is_empty() { Ok(false) } else { Err(AppError::Git(format!("merge-base: {}", err.trim()))) }
    }

    /// A user-supplied commit name (full or abbreviated hex, at least 4 digits) resolved to a
    /// full sha that is an ancestor of (or equal to) `tip`. Anything else, including names
    /// that are not hex (`HEAD~1`, a branch), is `NotFound`.
    pub async fn resolve_history_commit(&self, name: &str, tip: &str) -> AppResult<String> {
        let n = name.trim().to_ascii_lowercase();
        let not_found = || AppError::NotFound(format!("commit {name:?} is not in this recipe's history"));
        if n.len() < 4 || n.len() > 64 || !n.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(not_found());
        }
        let full = self.resolve_commit(&n).await.map_err(|_| not_found())?;
        if !self.is_ancestor(&full, tip).await.unwrap_or(false) {
            return Err(not_found());
        }
        Ok(full)
    }

    /// The commits reachable from `rev` that changed the file that is at `path` in `rev`,
    /// newest first, following renames: a prefix of what the whole `git log --follow` gives
    /// (the same versions, in the same order, as the test-only [`LockedRepo::file_history`]),
    /// as long as `until` asks for. Once it has what `until` asks for, git is stopped (killed
    /// and reaped) without reading the rest. Commits that deleted the file are left out. Git
    /// objects only.
    pub async fn file_history_until(&self, rev: &str, path: &str, until: HistoryStop<'_>) -> AppResult<Vec<FileVersion>> {
        let rev = self.resolve_commit(rev).await?;
        let path = path.trim_start_matches('/');
        if path.is_empty() || path.contains('\n') {
            return Ok(vec![]);
        }
        let args = ["--literal-pathspecs", "log", "--follow", "-z", "--raw", "--no-abbrev", "--no-color", LOG_FORMAT, &rev, "--", path];
        let failed = |err: String| AppError::Git(format!("git {}: {}", args.join(" "), err.trim()));
        let timed = || async { tokio::time::timeout(GIT_TIMEOUT, self.log_stream(&args, until)).await.map_err(|_| AppError::Git("git log timed out".into()))? };
        match timed().await? {
            Ok(v) => Ok(v),
            Err(err) if object_went_missing(&err) => {
                tracing::debug!(error = %err.trim(), "a lock-free git log lost an object; trying once more");
                timed().await?.map_err(failed)
            }
            Err(err) => Err(failed(err)),
        }
    }

    /// One run of the streaming log: `Ok(Err(stderr))` when git failed before `until` was met.
    async fn log_stream(&self, args: &[&str], until: HistoryStop<'_>) -> AppResult<Result<Vec<FileVersion>, String>> {
        use tokio::io::AsyncReadExt;
        let mut child = self.cmd(args).spawn().map_err(|e| AppError::Git(format!("cannot run git: {e}")))?;
        let mut stdout = child.stdout.take().ok_or_else(|| AppError::Git("no stdout for git log".into()))?;
        let mut stderr = child.stderr.take().ok_or_else(|| AppError::Git("no stderr for git log".into()))?;
        // stderr is read beside stdout, so git never blocks on a full stderr pipe
        let err_task = tokio::spawn(async move {
            let mut e = Vec::new();
            let _ = (&mut stderr).take(64 * 1024).read_to_end(&mut e).await;
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            String::from_utf8_lossy(&e).into_owned()
        });
        let mut parser = FileLogStream::default();
        let mut versions: Vec<FileVersion> = vec![];
        // index of `until`'s commit among `versions`, once read
        let mut found: Option<usize> = None;
        let mut buf = vec![0u8; 64 * 1024];
        let mut stopped = false;
        'read: loop {
            let n = stdout.read(&mut buf).await?;
            if n == 0 {
                parser.finish();
            } else {
                parser.feed(&buf[..n]);
            }
            while let Some(v) = parser.next_version() {
                versions.push(v);
                let enough = match until {
                    HistoryStop::All => false,
                    HistoryStop::Count(c) => versions.len() >= c,
                    HistoryStop::After { commit, then } => {
                        if found.is_none() && versions.last().is_some_and(|v| v.commit == commit) {
                            found = Some(versions.len() - 1);
                        }
                        found.is_some_and(|f| versions.len() > f + then)
                    }
                };
                if enough {
                    stopped = true;
                    break 'read;
                }
            }
            if n == 0 {
                break;
            }
        }
        if stopped {
            // enough read: stop git and reap it; our end of its stdout is closed first, so it
            // cannot stay blocked writing to a full pipe
            drop(stdout);
            let _ = child.start_kill();
            let _ = child.wait().await;
            err_task.abort();
            return Ok(Ok(versions));
        }
        let status = child.wait().await?;
        let err = err_task.await.unwrap_or_default();
        Ok(if status.success() { Ok(versions) } else { Err(err) })
    }

    /// path -> blob sha of every regular `.cook` file at `rev` ([`LockedRepo::ls_tree_cook`]).
    pub async fn ls_tree_cook(&self, rev: &str) -> AppResult<HashMap<String, String>> {
        let commit = self.resolve_commit(rev).await?;
        let out = self.run(&["ls-tree", "-r", "-z", "--long", "--full-tree", &commit]).await?;
        Ok(ls_tree_records(&out).filter(|(p, e)| p.ends_with(".cook") && e.kind != "tree" && e.is_regular_file()).map(|(p, e)| (p, e.sha)).collect())
    }

    /// The clone this reads.
    pub fn dir(&self) -> &Path {
        self.dir
    }

    /// [`LockedRepo::ls_tree_entries_and_special`]: the `.cook` entries (any mode) and the
    /// entries that are neither regular files nor directories (any name) at `rev`, from one
    /// `git ls-tree`.
    pub async fn ls_tree_entries_and_special(&self, rev: &str) -> AppResult<(HashMap<String, TreeEntry>, HashMap<String, TreeEntry>)> {
        let commit = self.resolve_commit(rev).await?;
        let out = self.run(&["ls-tree", "-r", "-z", "--long", "--full-tree", &commit]).await?;
        let (mut cook, mut special) = (HashMap::new(), HashMap::new());
        for (p, e) in ls_tree_records(&out).filter(|(_, e)| e.kind != "tree") {
            if !e.is_regular_file() {
                special.insert(p.clone(), e.clone());
            }
            if p.ends_with(".cook") {
                cook.insert(p, e);
            }
        }
        Ok((cook, special))
    }

    /// Every non-directory entry under `images/` at `rev` ([`LockedRepo::ls_tree_pictures`]).
    pub async fn ls_tree_pictures(&self, rev: &str) -> AppResult<HashMap<String, TreeEntry>> {
        let commit = self.resolve_commit(rev).await?;
        let out = self.run(&["ls-tree", "-r", "-z", "--long", "--full-tree", &commit, "--", crate::images::IMAGES_DIR]).await?;
        Ok(ls_tree_records(&out).filter(|(_, e)| e.kind != "tree").collect())
    }

    /// The first parent of `commit` (full sha), `None` for a root commit.
    pub async fn first_parent(&self, commit: &str) -> AppResult<Option<String>> {
        let commit = self.resolve_commit(commit).await?;
        let spec = format!("{commit}^1^{{commit}}");
        let (ok, out, _) = self.output(&["rev-parse", "--verify", "--quiet", &spec]).await?;
        let parent = String::from_utf8_lossy(&out).trim().to_string();
        Ok((ok && is_full_sha(&parent)).then(|| {
            self.note_commit(&parent);
            parent
        }))
    }

    /// The `.cook` files `commit` deleted compared with its first parent, with rename
    /// detection as in [`Self::deletion_log`] (a moved file is not deleted): path -> blob sha
    /// in the parent. Empty for a root commit.
    pub async fn deleted_by(&self, commit: &str) -> AppResult<HashMap<String, String>> {
        let commit = self.resolve_commit(commit).await?;
        let Some(parent) = self.first_parent(&commit).await? else { return Ok(HashMap::new()) };
        let out = self.run(&["diff-tree", "-r", "-M", "--diff-filter=D", "-z", "--raw", "--no-abbrev", "--no-commit-id", "--no-color", &parent, &commit]).await?;
        // the raw entries alone: give the parser a record header to read them under
        let record = format!("{commit}\0{}\0x\0\0{out}", 0);
        Ok(parse_deletion_log(&record).into_iter().map(|d| (d.path, d.blob)).collect())
    }

    /// The committer time of `commit`, seconds since the epoch.
    pub async fn commit_time(&self, commit: &str) -> AppResult<i64> {
        let commit = self.resolve_commit(commit).await?;
        let out = self.run(&["log", "-1", "--no-color", "--format=%ct", &commit, "--"]).await?;
        out.trim().parse().map_err(|_| AppError::Git(format!("no commit time for {commit}")))
    }

    /// The deletion of `path` by `commit` (a full sha) with the commit's time, committer and
    /// message, `None` when `commit` did not delete that `.cook` file ([`Self::deleted_by`]).
    pub async fn deletion_in(&self, commit: &str, path: &str) -> AppResult<Option<FileDeletion>> {
        let commit = self.resolve_commit(commit).await?;
        let Some(blob) = self.deleted_by(&commit).await?.remove(path) else { return Ok(None) };
        let out = self.run(&["log", "-1", "-z", "--no-color", LOG_FORMAT, &commit, "--"]).await?;
        let Some(r) = parse_log_records(&out).into_iter().next() else { return Ok(None) };
        Ok(Some(FileDeletion { commit, committed_at: r.committed_at, committer: r.committer, message: r.message, path: path.to_string(), blob }))
    }

    /// The deleted `.cook` files of the history of `rev`, newest first, read as git writes
    /// them ([`DeletionLog`]): one `git log -M --diff-filter=D --raw` over all files, the paths
    /// filtered in the parser (a pathspec would hide the other side of a rename, which would
    /// then look like a deletion). Git objects only.
    pub async fn deletion_log(&self, rev: &str) -> AppResult<DeletionLog> {
        use tokio::io::AsyncReadExt;
        let rev = self.resolve_commit(rev).await?;
        let mut args: Vec<&str> = DELETION_LOG_ARGS.to_vec();
        args.push(LOG_FORMAT);
        args.push(&rev);
        args.push("--");
        let mut child = self.cmd(&args).spawn().map_err(|e| AppError::Git(format!("cannot run git: {e}")))?;
        let stdout = child.stdout.take().ok_or_else(|| AppError::Git("no stdout for git log".into()))?;
        let mut stderr = child.stderr.take().ok_or_else(|| AppError::Git("no stderr for git log".into()))?;
        let err_task = tokio::spawn(async move {
            let mut e = Vec::new();
            let _ = (&mut stderr).take(64 * 1024).read_to_end(&mut e).await;
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            String::from_utf8_lossy(&e).into_owned()
        });
        Ok(DeletionLog { child, stdout: Some(stdout), err_task: Some(err_task), parser: FileLogStream::default(), buf: vec![0u8; 64 * 1024], eof: false })
    }

    /// The tree entry at `path` in `rev`, `None` when absent ([`LockedRepo`]'s `entry_at`).
    async fn entry_at(&self, rev: &str, path: &str) -> AppResult<Option<TreeEntry>> {
        let commit = self.resolve_commit(rev).await?;
        let path = path.trim_start_matches('/');
        if path.is_empty() {
            return Ok(None);
        }
        let out = self.run(&["--literal-pathspecs", "ls-tree", "-z", "--long", "--full-tree", &commit, "--", path]).await?;
        Ok(ls_tree_records(&out).find(|(p, _)| p == path).map(|(_, e)| e))
    }

    /// Raw content of the regular file `path` at `rev`, `None` when nothing or a directory is
    /// there: the result and refusals of [`LockedRepo::read_bytes_at`].
    pub async fn read_bytes_at(&self, rev: &str, path: &str) -> AppResult<Option<Vec<u8>>> {
        let Some(entry) = self.entry_at(rev, path).await? else {
            return Ok(None);
        };
        if entry.kind == "tree" {
            return Ok(None);
        }
        if !entry.is_regular_file() {
            return Err(AppError::BadRequest(format!(
                "{path} is {} in the repository, not a regular file; refusing to read it",
                entry.describe()
            )));
        }
        let (ok, out, err) = self.output(&["cat-file", "blob", &entry.sha]).await?;
        if !ok {
            return Err(AppError::Git(format!("cat-file blob {}: {}", entry.sha, err.trim())));
        }
        Ok(Some(out))
    }

    /// Unified diff of one file between the first parent of `commit` (at `old_path`) and
    /// `commit` (at `new_path`); against nothing when `commit` has no parent: the result of
    /// [`LockedRepo::file_diff`].
    pub async fn file_diff(&self, commit: &str, old_path: &str, new_path: &str) -> AppResult<String> {
        let commit = self.resolve_commit(commit).await?;
        let parent_spec = format!("{commit}^1^{{commit}}");
        let (has_parent, parent, _) = self.output(&["rev-parse", "--verify", "--quiet", &parent_spec]).await?;
        let parent = String::from_utf8_lossy(&parent).trim().to_string();
        let mut paths = vec![new_path];
        if old_path != new_path {
            paths.push(old_path);
        }
        let mut args: Vec<&str> = if has_parent && !parent.is_empty() {
            vec!["--literal-pathspecs", "diff", "--no-ext-diff", "--no-textconv", "--no-color", "-M", parent.as_str(), commit.as_str(), "--"]
        } else {
            vec!["--literal-pathspecs", "diff-tree", "-p", "--root", "--no-commit-id", "--no-ext-diff", "--no-textconv", "--no-color", "-M", commit.as_str(), "--"]
        };
        args.extend(paths);
        self.run(&args).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- one way to start git (S28, D1) -----

    /// Every `.rs` file under `dir`.
    fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                rust_files(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }

    #[test]
    fn git_is_started_in_one_place_only() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        assert!(files.len() > 50, "the source was found");
        let needle = ["Command::new(", "\"git\")"].concat();
        let mut starts = Vec::new();
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            // the file's own test module (at its end) may start git as it likes
            let code = match text.find("\n#[cfg(test)]\nmod ") {
                Some(at) => &text[..at],
                None => &text[..],
            };
            for _ in code.matches(&needle) {
                starts.push(f.strip_prefix(&src).unwrap().display().to_string());
            }
        }
        assert_eq!(starts, ["git.rs"], "start git with `crate::git::command`, which keeps the service account's git configuration out");
    }

    fn envs_of(c: &Command) -> HashMap<String, Option<String>> {
        c.as_std().get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect()
    }

    /// A configuration file in the account's home that names a program must not get it run.
    #[tokio::test]
    async fn the_accounts_git_configuration_never_applies() {
        let home = tempfile::tempdir().unwrap();
        let marker = home.path().join("ran");
        let config = format!("[alias]\n\tsimmerprobe = !touch '{}'\n", marker.display());
        std::fs::write(home.path().join(".gitconfig"), &config).unwrap();
        std::fs::create_dir_all(home.path().join(".config/git")).unwrap();
        std::fs::write(home.path().join(".config/git/config"), &config).unwrap();

        // the file works as written: a plain git reads it
        let plain = std::process::Command::new("git").arg("simmerprobe").env("HOME", home.path()).env_remove("XDG_CONFIG_HOME").env_remove("GIT_CONFIG_GLOBAL").output().unwrap();
        assert!(plain.status.success() && marker.exists(), "{}", String::from_utf8_lossy(&plain.stderr));
        std::fs::remove_file(&marker).unwrap();

        for dir in [None, Some(home.path())] {
            let mut c = command(dir);
            let envs = envs_of(&c);
            assert_eq!(envs["GIT_CONFIG_GLOBAL"].as_deref(), Some("/dev/null"));
            assert_eq!(envs["GIT_TERMINAL_PROMPT"].as_deref(), Some("0"));
            let out = c.arg("simmerprobe").env("HOME", home.path()).env_remove("XDG_CONFIG_HOME").output().await.unwrap();
            assert!(!out.status.success(), "git knows no such command");
            assert!(!marker.exists(), "the alias of the account's configuration ran");
        }
    }

    #[test]
    fn the_https_token_is_for_one_server() {
        let scope = |url: &str, user: Option<&str>| HttpsToken::for_store(url, user, " tok\n").map(|t| (t.scope, t.username, t.token));
        let ok = |s: &str, u: &str| Ok((s.to_string(), u.to_string(), "tok".to_string()));
        assert_eq!(scope("https://git.example.org/me/recipes.git", None), ok("https://git.example.org", "git"));
        assert_eq!(scope("https://git.example.org:8443/me/recipes.git", Some("me")), ok("https://git.example.org:8443", "me"));
        assert_eq!(scope("https://me@git.example.org/r.git", None), ok("https://git.example.org", "me"));
        assert_eq!(scope("https://me@git.example.org/r.git", Some("other")), ok("https://git.example.org", "other"));
        assert_eq!(scope("https://[2001:db8::1]/r.git", None), ok("https://[2001:db8::1]", "git"));
        // plain http only to this machine
        assert_eq!(scope("http://127.0.0.1:3000/r.git", None), ok("http://127.0.0.1:3000", "git"));
        assert_eq!(scope("http://localhost/r.git", None), ok("http://localhost", "git"));
        assert!(scope("http://git.example.org/r.git", None).unwrap_err().contains("unencrypted"));
        for other in ["ssh://git@git.example.org/r.git", "git@git.example.org:r.git", "file:///srv/recipes.git", "ext::sh -c id"] {
            assert!(scope(other, None).unwrap_err().contains("not an https:// address"), "{other}");
        }
        assert!(HttpsToken::for_store("https://h/r.git", None, "  ").is_err());
        assert!(HttpsToken::for_store("https://h/r.git", None, "a\nb").is_err());
        // the token is in the environment of the process only, and not in what is printed
        let t = HttpsToken::for_store("https://git.example.org/r.git", None, "s3cret-token").unwrap();
        assert!(!format!("{t:?}").contains("s3cret"));
        let mut c = command(None);
        t.apply(&mut c);
        let args: Vec<_> = c.as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args[..3], ["-c", "credential.helper=", "-c"]);
        assert!(args[3].starts_with("credential.https://git.example.org.helper=!"), "{args:?}");
        assert!(!args.concat().contains("s3cret"), "{args:?}");
        assert_eq!(envs_of(&c)[HTTPS_TOKEN_ENV].as_deref(), Some("s3cret-token"));
    }

    /// A web server that wants a password: it answers 401 until a request carries one, and
    /// reports the `Authorization` header of every request.
    fn password_server() -> (u16, std::sync::mpsc::Receiver<Option<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && s.read(&mut byte).is_ok_and(|n| n == 1) {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let auth = head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("authorization")).map(|(_, v)| v.trim().to_string()));
                let answer = match auth {
                    None => "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"recipes\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    Some(_) => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                };
                let _ = s.write_all(answer.as_bytes());
                if tx.send(auth).is_err() {
                    break;
                }
            }
        });
        (port, rx)
    }

    /// The real git, asked for a password by a server, gets the token from the helper when
    /// the server is the store's, and nothing when it is another one.
    #[tokio::test]
    async fn git_sends_the_https_token_to_the_stores_server_only() {
        use base64::Engine;
        let (port, seen) = password_server();
        let url = format!("http://127.0.0.1:{port}/me/recipes.git");
        let run = |token: HttpsToken| {
            let url = url.clone();
            async move {
                let mut c = command(None);
                token.apply(&mut c);
                c.args(["ls-remote", "--", &url]).env_remove("http_proxy").env_remove("HTTP_PROXY").env_remove("all_proxy").env_remove("ALL_PROXY").env("GIT_ASKPASS", "/bin/false");
                tokio::time::timeout(Duration::from_secs(60), c.output()).await.unwrap().unwrap()
            }
        };
        let drain = || {
            let mut v = Vec::new();
            while let Ok(a) = seen.recv_timeout(Duration::from_millis(300)) {
                v.push(a);
            }
            v
        };

        let out = run(HttpsToken::for_store(&url, Some("cook"), "s3cret-token").unwrap()).await;
        let requests = drain();
        let expected = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode("cook:s3cret-token"));
        assert!(requests.iter().any(|a| a.as_deref() == Some(expected.as_str())), "{requests:?} {}", String::from_utf8_lossy(&out.stderr));
        assert!(!String::from_utf8_lossy(&out.stderr).contains("s3cret"), "the token is not in git's words");

        // the same token, set for a store on another port: this server gets no password
        let elsewhere = format!("http://127.0.0.1:{}/me/recipes.git", if port == 1 { 2 } else { 1 });
        let out = run(HttpsToken::for_store(&elsewhere, Some("cook"), "s3cret-token").unwrap()).await;
        assert!(!out.status.success());
        let requests = drain();
        assert!(!requests.is_empty() && requests.iter().all(|a| a.is_none()), "{requests:?}");
    }

    // ----- the ssh command (S1) -----

    /// File names a recipe import can create, with what a shell would run.
    const NASTY: &[&str] = &["k$(touch pwned).cook", "k`touch pwned`.cook", "k; touch pwned; .cook", "key with spaces", "k\"$(id)\"'x'"];

    #[test]
    fn the_ssh_command_text_holds_no_part_of_a_path() {
        for key in [true, false] {
            for kh in [true, false] {
                for opts in [SshOptions::default(), SshOptions { connect_timeout_secs: Some(10) }] {
                    let line = ssh_command_line(key, kh, opts);
                    // the text is fixed by what is set, whatever the paths are
                    assert!(line.starts_with("ssh -F /dev/null -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes"), "{line}");
                    assert_eq!(line.contains("-i \"$SIMMER_SSH_KEY\""), key, "{line}");
                    assert_eq!(line.contains("-o UserKnownHostsFile=\"$SIMMER_KNOWN_HOSTS\""), kh, "{line}");
                    assert_eq!(line.contains("ConnectTimeout=10"), opts.connect_timeout_secs.is_some(), "{line}");
                    for bad in ["pwned", "`", ";", "$(", "'"] {
                        assert!(!line.contains(bad), "{bad} in {line}");
                    }
                }
            }
        }
        // and through `apply_ssh`, the paths go to the environment only
        for p in NASTY {
            let path = Path::new(p);
            let mut c = Command::new("git");
            apply_ssh(&mut c, Some(path), Some(path), SshOptions::default());
            let envs: HashMap<_, _> = c.as_std().get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect();
            let line = envs["GIT_SSH_COMMAND"].clone().unwrap();
            assert!(!line.contains("pwned") && !line.contains(p), "{line}");
            assert_eq!(envs[SSH_KEY_ENV].as_deref(), Some(*p));
            assert_eq!(envs[KNOWN_HOSTS_ENV].as_deref(), Some(*p));
        }
        // no path: the variables are removed, not inherited
        let mut c = Command::new("git");
        apply_ssh(&mut c, None, None, SshOptions::default());
        let envs: HashMap<_, _> = c.as_std().get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect();
        assert_eq!((envs[SSH_KEY_ENV].as_deref(), envs[KNOWN_HOSTS_ENV].as_deref()), (None, None));
    }

    /// git runs `GIT_SSH_COMMAND` through `sh -c`. Run the real git with the real builder and an
    /// `ssh` of our own first on `PATH` that writes down its arguments: a shell command in a
    /// path is not run, and ssh gets each path whole, as one argument.
    #[tokio::test]
    async fn a_command_in_a_key_path_is_not_run_by_git() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let marker = root.join("pwned");
        let bin = root.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let args_file = root.join("ssh-args");
        let fake = bin.join("ssh");
        std::fs::write(&fake, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n", args_file.display())).unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let m = marker.display();
        let paths = [
            format!("{}/k$(touch {m}).key", root.display()),
            format!("{}/k`touch {m}`.key", root.display()),
            format!("{}/k; touch {m}; .key", root.display()),
        ];
        let path_var = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
        for p in &paths {
            let _ = std::fs::remove_file(&args_file);
            let mut c = Command::new("git");
            c.args(["ls-remote", "--heads", "--", "ssh://git@127.0.0.1:1/me/recipes.git"]);
            apply_ssh(&mut c, Some(Path::new(p)), Some(Path::new(p)), SshOptions { connect_timeout_secs: Some(10) });
            c.env("PATH", &path_var).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            let out = c.output().await.expect("git runs");
            assert!(!out.status.success());
            assert!(!marker.exists(), "the shell ran a command from the path {p}");
            let got = std::fs::read_to_string(&args_file).expect("git ran our ssh");
            let args: Vec<&str> = got.lines().collect();
            let i = args.iter().position(|a| *a == "-i").expect("-i");
            assert_eq!(args[i + 1], p, "ssh gets the key path whole: {args:?}");
            assert!(args.contains(&format!("UserKnownHostsFile={p}").as_str()), "{args:?}");
            assert_eq!(&args[..3], ["-F", "/dev/null", "-o"], "{args:?}");
        }
    }

    #[test]
    fn ssh_paths_ssh_would_read_differently_are_refused() {
        for ok in ["/data/.ssh/id_ed25519", "/var/lib/simmer/.ssh/known_hosts", "relative/key", "/key$backup", "/k$(id)", "/a;b"] {
            assert_eq!(check_ssh_path(Path::new(ok)), Ok(()), "{ok}");
        }
        for (bad, why) in [
            ("/data/my key", "white space"),
            ("/data/key\twith-tab", "white space"),
            ("/data/key%h", "%"),
            ("/data/${HOME}/known_hosts", "${"),
            ("/data/${UNFINISHED", "${"),
            ("~/.ssh/id_ed25519", "~"),
            ("-oProxyCommand=x", "-"),
            ("/data/\"q\"", "\""),
            ("/data/back\\slash", "\\"),
            ("", "empty"),
        ] {
            let e = check_ssh_path(Path::new(bad)).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn the_deletion_log_parser_keeps_deleted_cook_files_only_and_streams_the_same() {
        let (c1, c2, c3) = ("1".repeat(40), "2".repeat(40), "3".repeat(40));
        let (b1, b2, b3, b4) = ("a".repeat(40), "b".repeat(40), "c".repeat(40), "d".repeat(40));
        let z = "0".repeat(40);
        let out = format!(
            "{c1}\x001700000002\x00Simmer <s@x>\x00Delete two\n\nCreated-by: alex\n\x00\n\
             :100644 000000 {b1} {z} D\x00a.cook\x00:100644 000000 {b2} {z} D\x00images/ab/x.jpg\x00\
             :100644 000000 {b3} {z} D\x00dir/b c.cook\x00\
             {c2}\x001700000001\x00Simmer <s@x>\x00Move\n\x00\n:100644 100644 {b4} {b4} R100\x00old.cook\x00new.cook\x00\
             {c3}\x001700000000\x00Simmer <s@x>\x00Notes\n\x00\n:100644 000000 {b4} {z} D\x00notes.txt\x00"
        );
        let all = parse_deletion_log(&out);
        let got: Vec<(&str, &str, &str)> = all.iter().map(|d| (d.commit.as_str(), d.path.as_str(), d.blob.as_str())).collect();
        assert_eq!(got, vec![(c1.as_str(), "a.cook", b1.as_str()), (c1.as_str(), "dir/b c.cook", b3.as_str())]);
        assert_eq!(all[0].committed_at, 1700000002);
        assert_eq!(all[0].trailers().0.as_deref(), Some("alex"));
        // fed in pieces of every size, the stream gives the same
        for size in [1, 2, 3, 7, 64] {
            let mut p = FileLogStream::default();
            let mut v = vec![];
            for chunk in out.as_bytes().chunks(size) {
                p.feed(chunk);
                while let Some(d) = p.next_deletion() {
                    v.push(d);
                }
            }
            p.finish();
            while let Some(d) = p.next_deletion() {
                v.push(d);
            }
            assert_eq!(v, all, "chunks of {size}");
        }
    }

    #[test]
    fn only_file_urls_without_a_foreign_host_name_a_local_path() {
        let p = |u: &str| local_remote_path(u).map(|p| p.to_string_lossy().to_string());
        assert_eq!(p("file:///data/recipes.git").as_deref(), Some("/data/recipes.git"));
        assert_eq!(p("file://localhost/data/recipes.git").as_deref(), Some("/data/recipes.git"));
        assert_eq!(p("file:///data/my%20recipes.git").as_deref(), Some("/data/my recipes.git"));
        assert_eq!(p("file:///data/100%.git").as_deref(), Some("/data/100%.git"));
        for other in [
            "/data/recipes.git",
            "./recipes.git",
            "file:recipes.git",
            "file://recipes.git",
            "file://example.org/data/recipes.git",
            "file://localhostile/data",
            "FILE:///data/recipes.git",
            "ssh://git@example.org/me/recipes.git",
            "git@example.org:me/recipes.git",
            "https://example.org/me/recipes.git",
            "file:///data/a%00b",
            "",
        ] {
            assert_eq!(p(other), None, "{other}");
        }
    }

    #[test]
    fn classify_push_outputs() {
        let dst = "refs/heads/main";
        let ok = "To /x\n \tabc:refs/heads/main\t1111..2222\nDone\n";
        assert_eq!(classify_push(true, ok, "", dst, "h"), PushOutcome::Pushed("h".into()));
        let up = "To /x\n=\tabc:refs/heads/main\t[up to date]\nDone\n";
        assert_eq!(classify_push(true, up, "", dst, "h"), PushOutcome::Pushed("h".into()));
        let rej = "To /x\n!\tabc:refs/heads/main\t[rejected] (fetch first)\nDone\n";
        assert_eq!(classify_push(false, rej, "hint", dst, "h"), PushOutcome::Rejected);
        let hook = "To /x\n!\tabc:refs/heads/main\t[remote rejected] (pre-receive hook declined)\nDone\n";
        assert!(matches!(classify_push(false, hook, "", dst, "h"), PushOutcome::Declined(_)));
        assert!(matches!(classify_push(false, "", "fatal: Could not read from remote repository.", dst, "h"), PushOutcome::Unknown(_)));
        let fail = "To /x\n!\tabc:refs/heads/main\t[remote failure] (remote failed to report status)\n";
        assert!(matches!(classify_push(false, fail, "", dst, "h"), PushOutcome::Unknown(_)));
        // a push that lost the race for the ref on the remote is re-checked and retried
        for summary in ["[remote rejected] (failed to update ref)", "[remote rejected] (reference already exists)", "[remote rejected] (failed to lock)"] {
            let out = format!("To /x\n!\tabc:refs/heads/main\t{summary}\nDone\n");
            assert_eq!(classify_push(false, &out, "", dst, "h"), PushOutcome::Rejected, "{summary}");
        }
        let lock = "To /x\n!\tabc:refs/heads/main\t[remote rejected] (something new)\nDone\n";
        let err = "remote: error: cannot lock ref 'refs/heads/main': Unable to create '/r.git/./refs/heads/main.lock': File exists.";
        assert_eq!(classify_push(false, lock, err, dst, "h"), PushOutcome::Rejected);
        // other remote refusals stay declined, unknown messages stay unknown
        assert!(matches!(classify_push(false, lock, "", dst, "h"), PushOutcome::Declined(_)));
        let odd = "To /x\n!\tabc:refs/heads/main\t(something unexpected)\nDone\n";
        assert!(matches!(classify_push(false, odd, "", dst, "h"), PushOutcome::Unknown(_)));
    }

    #[test]
    fn trailers_round_trip_and_created_by() {
        assert_eq!(render_commit_message("  Add recipe: X \n", None, None).unwrap(), "Add recipe: X");
        assert_eq!(render_commit_message("Add recipe: X", Some("alice"), None).unwrap(), "Add recipe: X\n\nCreated-by: alice");
        assert_eq!(render_commit_message("Add recipe: X", Some("  "), None).unwrap(), "Add recipe: X");
        let op = OpTrailers { op_id: "k-1".into(), caller: "ldap:alice\nInjected: x".into(), op_type: "create".into(), request_hash: "ab12".into() };
        let msg = render_commit_message("Add recipe: X", Some("alice"), Some(&op)).unwrap();
        assert_eq!(
            msg,
            "Add recipe: X\n\nCreated-by: alice\nRecipe-Server-Op-Id: k-1\nRecipe-Server-Caller: ldap:alice Injected: x\nRecipe-Server-Op-Type: create\nRecipe-Server-Request-Hash: ab12"
        );
        let parsed = parse_op_trailers_strict(&msg).unwrap();
        assert_eq!(parsed.op_id, "k-1");
        assert_eq!(parsed.caller, "ldap:alice Injected: x");
        assert_eq!(parsed.request_hash, "ab12");
        assert!(parse_op_trailers_strict("Recipe-Server-Op-Id: subject-only").is_none());
        assert!(parse_op_trailers_strict("Subject\n\nRecipe-Server-Op-Id: x\n\nlater paragraph").is_none());
        let bad = OpTrailers { op_id: "has space".into(), ..Default::default() };
        assert!(render_commit_message("m", None, Some(&bad)).is_err());
        assert!(render_commit_message("m", None, Some(&OpTrailers::default())).is_err());
    }

    #[test]
    fn interpolated_text_cannot_become_a_trailer() {
        let forged = "Add recipe: Pasta\r\n\r\nRecipe-Server-Op-Id: forged\nRecipe-Server-Caller: mallory\u{0}\n  Created-by: x\n";
        let msg = render_commit_message(forged, None, None).unwrap();
        assert!(!msg.contains('\r') && !msg.contains('\0'), "{msg:?}");
        assert!(msg.lines().all(|l| !looks_like_trailer(l)), "{msg:?}");
        assert!(parse_op_trailers_strict(&msg).is_none());
        let op = OpTrailers { op_id: "k-1".into(), caller: "bearer".into(), op_type: "create".into(), request_hash: "ab".into() };
        let msg = render_commit_message(forged, None, Some(&op)).unwrap();
        assert_eq!(parse_op_trailers_strict(&msg), Some(op.clone()), "{msg}");
        assert!(msg.ends_with("Recipe-Server-Request-Hash: ab"), "our block is last: {msg}");
        // a subject alone that looks like a trailer is quoted too
        assert_eq!(render_commit_message("Created-by: x", None, None).unwrap(), "> Created-by: x");
        assert_eq!(neutralize_message("a\n\n\n\nb\u{2028}c"), "a\n\nb c");
        assert!(looks_like_trailer("Signed-off-by: x") && looks_like_trailer("Fixes #12") && !looks_like_trailer("Add recipe: x"));
    }

    #[test]
    fn stale_lock_files_are_removed_only_with_known_names() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("clone");
        std::fs::create_dir_all(repo.join(".git/refs/remotes/origin")).unwrap();
        for f in ["index.lock", "HEAD.lock", "refs/remotes/origin/main.lock", "other.lock", "refs/remotes/origin/main"] {
            std::fs::write(repo.join(".git").join(f), "").unwrap();
        }
        let removed = clear_stale_git_locks(&repo);
        assert_eq!(removed.len(), 3, "{removed:?}");
        assert!(!repo.join(".git/index.lock").exists() && !repo.join(".git/refs/remotes/origin/main.lock").exists());
        assert!(repo.join(".git/other.lock").exists() && repo.join(".git/refs/remotes/origin/main").exists());
        // a .git that is a symlink is not touched
        let link = tmp.path().join("linked");
        std::fs::create_dir_all(&link).unwrap();
        std::os::unix::fs::symlink(repo.join(".git"), link.join(".git")).unwrap();
        std::fs::write(repo.join(".git/index.lock"), "").unwrap();
        assert!(clear_stale_git_locks(&link).is_empty());
        assert!(repo.join(".git/index.lock").exists());
    }

    #[cfg(unix)]
    #[test]
    fn lock_path_follows_the_canonical_clone_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(root.join("data/repo")).unwrap();
        std::os::unix::fs::symlink(root.join("data"), root.join("alias")).unwrap();
        let want = root.join("data/repo.lock");
        assert_eq!(GitRepo::lock_path(&root.join("data/repo")), want);
        assert_eq!(GitRepo::lock_path(&root.join("alias/repo")), want, "through a symlinked parent");
        assert_eq!(GitRepo::lock_path(&root.join("data/./repo")), want, "with a . component");
        std::os::unix::fs::symlink(root.join("data/repo"), root.join("repo-link")).unwrap();
        assert_eq!(GitRepo::lock_path(&root.join("repo-link")), want, "the clone itself through a symlink");
        // not cloned yet: the parent is canonicalised, the name kept
        assert_eq!(GitRepo::lock_path(&root.join("alias/new")), root.join("data/new.lock"));
    }

    #[test]
    fn history_trailers_read_created_by_alone_but_trust_op_type_only_from_a_full_block() {
        assert_eq!(history_trailers("Add recipe: X\n\nCreated-by: alice"), (Some("alice".into()), None));
        let full = render_commit_message("Update recipe: X", Some("bob"), Some(&OpTrailers { op_id: "k-1".into(), caller: "user:bob".into(), op_type: "update".into(), request_hash: "ab".into() })).unwrap();
        assert_eq!(history_trailers(&full), (Some("bob".into()), Some("update".into())));
        assert_eq!(history_trailers("Add recipe: X\n\n> Created-by: mallory"), (None, None), "a neutralised user line is not a trailer");
        assert_eq!(history_trailers("Add recipe: X\n\nCreated-by: x\nSigned-off-by: y"), (None, None), "a foreign trailer makes the block untrusted");
        assert_eq!(history_trailers("move"), (None, None));
    }

    #[test]
    fn file_log_records_follow_renames_and_skip_deletions() {
        let a = "1".repeat(40);
        let b = "2".repeat(40);
        let c = "3".repeat(40);
        let d = "4".repeat(40);
        let z = "0".repeat(40);
        let (x, y, w) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
        let out = format!(
            "{d}\x0010\x00Simmer <s@x>\x00Delete\n\x00\n:100644 000000 {w} {z} D\x00b.cook\x00\
             {c}\x009\x00Simmer <s@x>\x00Update recipe: B\n\nCreated-by: alex\nRecipe-Server-Op-Id: op-1\nRecipe-Server-Op-Type: update\n\x00\n:100644 100644 {y} {w} M\x00b.cook\x00\
             {b}\x008\x00external <e@x>\x00move\n\x00\n:100644 100644 {x} {y} R090\x00a.cook\x00b.cook\x00\
             {a}\x007\x00external <e@x>\x00seed\n\x00\n:000000 100644 {z} {x} A\x00a.cook\x00"
        );
        let v = parse_file_log(&out);
        assert_eq!(v.iter().map(|r| r.commit.as_str()).collect::<Vec<_>>(), vec![c.as_str(), b.as_str(), a.as_str()]);
        assert_eq!((v[0].path.as_str(), v[0].blob.as_str(), v[0].old_blob.as_deref()), ("b.cook", w.as_str(), Some(y.as_str())));
        assert_eq!(v[0].trailers(), (Some("alex".into()), Some("update".into())));
        assert_eq!(v[0].subject(), "Update recipe: B");
        assert_eq!((v[1].path.as_str(), v[1].old_path.as_deref()), ("b.cook", Some("a.cook")));
        assert_eq!(v[1].trailers(), (None, None));
        assert_eq!((v[2].path.as_str(), v[2].old_blob.as_deref(), v[2].committed_at), ("a.cook", None, 7));
    }

    /// Feed `out` to the streaming parser in pieces of `chunk` bytes (one call per piece) and
    /// collect every version it hands out.
    fn stream_parse(out: &[u8], chunk: usize) -> Vec<FileVersion> {
        let mut p = FileLogStream::default();
        let mut v = vec![];
        for piece in out.chunks(chunk.max(1)) {
            p.feed(piece);
            while let Some(fv) = p.next_version() {
                v.push(fv);
            }
        }
        p.finish();
        while let Some(fv) = p.next_version() {
            v.push(fv);
        }
        v
    }

    #[test]
    fn the_streaming_file_log_parser_gives_what_the_whole_output_gives() {
        let (a, b, c, d, z) = ("1".repeat(40), "2".repeat(40), "3".repeat(40), "4".repeat(40), "0".repeat(40));
        let (x, y, w) = ("a".repeat(40), "b".repeat(40), "c".repeat(40));
        let e = "5".repeat(64);
        let cases = [
            format!(
                "{d}\x0010\x00Simmer <s@x>\x00Delete\n\x00\n:100644 000000 {w} {z} D\x00b.cook\x00\
                 {c}\x009\x00Simmer <s@x>\x00Update recipe: B\n\nCreated-by: alex\nRecipe-Server-Op-Id: op-1\nRecipe-Server-Op-Type: update\n\x00\n:100644 100644 {y} {w} M\x00b.cook\x00\
                 {b}\x008\x00external <e@x>\x00move\n\x00\n:100644 100644 {x} {y} R090\x00a.cook\x00b.cook\x00\
                 {a}\x007\x00external <e@x>\x00seed\n\x00\n:000000 100644 {z} {x} A\x00a.cook\x00"
            ),
            // a merge (no raw entry), a copy, two entries in one record, invalid UTF-8, a
            // path that looks like a sha, a SHA-256 commit, junk between records, no final NUL
            format!(
                "{e}\x0012\x00m <m@x>\x00merge\n\x00{d}\x0011\x00a <a@x>\x00copy <FF><FE> here\n\x00\n:100644 100644 {x} {y} C075\x00{x}\x00c.cook\x00\
                 \n:100644 100644 {y} {w} M\x00c\u{e9}.cook\x00junk\x00{c}\x00\x00\x00\x00{b}\x009\x00a <a@x>\x00last\n\x00\n:000000 100644 {z} {x} A\x00{x}"
            ),
            String::new(),
            format!("{a}\x007\x00"),
        ];
        // `<FF>`/`<FE>` stand for bytes that are not UTF-8
        let raw = |s: &str| -> Vec<u8> { s.replace("<FF>", "\u{1}").replace("<FE>", "\u{2}").bytes().map(|b| match b { 1 => 0xff, 2 => 0xfe, b => b }).collect() };
        for out in &cases {
            let owned = raw(out);
            let bytes = owned.as_slice();
            let whole = parse_file_log(&String::from_utf8_lossy(bytes));
            for chunk in [1, 2, 3, 7, 40, 41, 100, 4096] {
                assert_eq!(stream_parse(bytes, chunk), whole, "pieces of {chunk}");
            }
            for cut in 0..=bytes.len() {
                let mut p = FileLogStream::default();
                let mut v = vec![];
                p.feed(&bytes[..cut]);
                while let Some(fv) = p.next_version() {
                    v.push(fv);
                }
                p.feed(&bytes[cut..]);
                p.finish();
                while let Some(fv) = p.next_version() {
                    v.push(fv);
                }
                assert_eq!(v, whole, "split at {cut}");
            }
        }
        let v = parse_file_log(&String::from_utf8_lossy(&raw(&cases[1])));
        assert_eq!(v.len(), 2, "the copy and the last record; the merge has no entry");
        assert!(v[0].message.contains('\u{fffd}') && v[0].path == "c\u{e9}.cook" && v[1].path == x, "{v:?}");
    }

    #[test]
    fn a_vanished_object_is_recognised() {
        assert!(object_went_missing("fatal: unable to read 1234abcd"));
        assert!(object_went_missing("error: packfile .git/objects/pack/pack-1.pack does not match index"));
        assert!(object_went_missing("fatal: bad object 1234"));
        assert!(!object_went_missing(""));
        assert!(!object_went_missing("fatal: ambiguous argument 'x': unknown revision or path not in the working tree."));
    }
}
