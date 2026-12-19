//! Identity work that needs Git or the index; the rules themselves are
//! in [`crate::identity`].
//!
//! * [`recompute_identity`]: after every index run, recompute every file's `id_state` and
//!   the identity diagnostics from the indexed files, deciding conflicts from Git history.
//! * [`decide_winner`]: "the file that carried this id first in history wins".
//! * [`resolve_id_at`] / [`persistent_ids_at`]: Git-derived id lookups for the write path
//!   (never the index, which can lag).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use uuid::Uuid;

use super::blobs::CatFile;
use super::{git_output, read_blobs};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::identity::{self, DeclaredId, IdSource, IdState};
use crate::models::SyncReport;

/// At most this many commits that touched one path are examined when deciding a conflict;
/// beyond that history "cannot decide" for that path (and nobody wins).
pub const WINNER_MAX_COMMITS: usize = 500;
/// A conflict among more files than this is not decided from history (nobody wins).
pub const WINNER_MAX_PATHS: usize = 16;
/// Git processes identity resolution may start in one index run: one `git log` per
/// undecided conflict, one first-parent listing and one `cat-file --batch` session. Beyond
/// it the remaining conflicts get no winner in this run (and are decided again next run).
pub const IDENTITY_MAX_GIT_CALLS: usize = 32;
/// Historical blobs identity resolution may read in one index run (one batch session).
pub const IDENTITY_MAX_BLOB_READS: usize = 4_000;
/// Historical blobs larger than this are skipped (they cannot carry a usable id line
/// within what the indexer reads anyway).
const IDENTITY_MAX_BLOB_BYTES: usize = 8 * 1024 * 1024;

/// Git processes started by identity resolution since the process started (for tests and
/// diagnostics).
pub static IDENTITY_GIT_CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Recompute `id_state` for every indexed file and replace the identity diagnostics.
/// Depends only on the indexed rows (a projection of the files at `head`) and on Git
/// history, never on earlier states, so an incremental run and a rebuild agree.
/// `touched`: paths indexed by this run (`None` for a full run); conflicts involving them are
/// also reported in `rep.errors`.
pub(super) async fn recompute_identity(
    tx: &mut db::Conn,
    dir: &Path,
    head: &str,
    touched: Option<&HashSet<String>>,
    rep: &mut SyncReport,
) -> AppResult<()> {
    let (claims, stored_states) = db::id_claims_and_states(tx).await?;
    let conflicts = identity::conflicts(&claims);
    let blob_of: HashMap<&str, &str> = claims.iter().map(|c| (c.path.as_str(), c.blob_sha.as_str())).collect();
    let mut winners: HashMap<Uuid, Option<String>> = HashMap::new();
    let mut history = History::new(dir, head);
    for (id, paths) in &conflicts {
        let files: Vec<(String, String)> = paths.iter().map(|p| (p.clone(), blob_of.get(p.as_str()).unwrap_or(&"").to_string())).collect();
        winners.insert(*id, decide_winner(&mut history, id, &files).await);
    }
    if history.exhausted {
        tracing::warn!(
            max_git_calls = IDENTITY_MAX_GIT_CALLS,
            max_blob_reads = IDENTITY_MAX_BLOB_READS,
            "identity resolution reached its Git budget for this run; some duplicate-id conflicts have no winner until a later run"
        );
    }
    history.close().await;
    let states = identity::resolve_states(&claims, &winners);
    // only the rows whose state changes are sent (an edit changes few, if any)
    let changed: HashMap<String, IdState> =
        states.iter().filter(|(p, s)| stored_states.get(p.as_str()).map(String::as_str) != Some(s.as_str())).map(|(p, s)| (p.clone(), *s)).collect();
    if !changed.is_empty() {
        db::set_id_states(tx, &changed).await?;
    }

    let mut diags: Vec<db::IdentityDiag> = vec![];
    for (id, paths) in &conflicts {
        let winner = winners.get(id).cloned().flatten();
        let who = match &winner {
            Some(w) => format!("{w} carried it first in history and keeps it for id-addressed reads"),
            None => "history cannot decide which file carried it first, so the id resolves to none of them".to_string(),
        };
        let message = format!(
            "recipe id {id} is carried by {} files ({}); {who}. Every file stays readable and writable by its path; writes \
             addressed by the id are refused until the repair operation gives one of the files a new id",
            paths.len(),
            paths.join(", ")
        );
        if touched.is_none_or(|t| paths.iter().any(|p| t.contains(p))) {
            rep.errors.push(format!("{}: warning: {message}", paths.join(", ")));
        }
        for p in paths {
            diags.push(db::IdentityDiag {
                path: p.clone(),
                class: db::IDDIAG_CONFLICT,
                severity: "error",
                recipe_id: Some(*id),
                paths: paths.clone(),
                winner: winner.clone(),
                message: message.clone(),
            });
        }
    }
    let holders: HashMap<Uuid, Vec<&str>> = claims.iter().filter(|c| c.source == IdSource::Persistent).fold(HashMap::new(), |mut m, c| {
        m.entry(c.id).or_default().push(c.path.as_str());
        m
    });
    for c in claims.iter().filter(|c| states.get(&c.path) == Some(&IdState::Shadowed)) {
        let held_by = holders.get(&c.id).map(|v| v.join(", ")).unwrap_or_default();
        diags.push(db::IdentityDiag {
            path: c.path.clone(),
            class: db::IDDIAG_SHADOWED,
            severity: "warning",
            recipe_id: Some(c.id),
            paths: vec![c.path.clone()],
            winner: None,
            message: format!(
                "this file has no persistent id, and its path-derived id {} is the persistent id of {held_by} (a recipe that \
                 was moved away from this path); it is addressable by its path only. Normalise it to give it its own id",
                c.id
            ),
        });
    }
    for (path, why) in db::id_errors(tx).await? {
        diags.push(db::IdentityDiag {
            path: path.clone(),
            class: db::IDDIAG_INVALID,
            severity: "warning",
            recipe_id: None,
            paths: vec![path],
            winner: None,
            message: format!("the `id` key cannot be used ({why}); the file is addressed by its path-derived id until the key is fixed"),
        });
    }
    db::replace_identity_diagnostics(tx, &diags, head).await
}

/// Which of `files` (path, blob sha) carried `id` first: the earliest commit, in
/// first-parent order from `head`, at which the file at that path carries the id in its
/// metadata; equal positions are broken by byte-wise path order; `None` when history cannot
/// decide for some path (more than [`WINNER_MAX_COMMITS`] commits touched it, more than
/// [`WINNER_MAX_PATHS`] files share the id, a path Git's batch protocols cannot carry, or
/// Git fails). Cached by (repository, id, every (path, blob sha)).
///
/// Cost, bounded so that a large conflict cannot stall an index run: one `git log` for the whole conflict plus blob reads through
/// the run's single `cat-file --batch` session, all counted against the run's budget
/// ([`IDENTITY_MAX_GIT_CALLS`], [`IDENTITY_MAX_BLOB_READS`]). A decision cut short by the
/// budget is not cached.
async fn decide_winner(h: &mut History<'_>, id: &Uuid, files: &[(String, String)]) -> Option<String> {
    let key = identity::winner_cache_key(&h.dir.to_string_lossy(), id, files);
    if let Some(hit) = identity::winner_cache_get(&key) {
        return hit;
    }
    let unbatchable = files.iter().any(|(p, _)| p.contains(['\n', '\r', '\0', '\u{1}']));
    if files.len() > WINNER_MAX_PATHS || unbatchable {
        identity::winner_cache_put(key, None);
        return None;
    }
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    let generations = match h.earliest_generations(&paths, id).await {
        Ok(g) => g,
        Err(Exhausted) => return None,
    };
    let candidates: Vec<(String, Option<u64>)> = paths.iter().map(|p| (p.to_string(), generations.get(*p).copied().flatten())).collect();
    let winner = identity::pick_winner(&candidates);
    identity::winner_cache_put(key, winner.clone());
    winner
}

/// The run's Git budget ran out.
struct Exhausted;

/// Git history access for one index run, within the run's budget.
struct History<'a> {
    dir: &'a Path,
    head: &'a str,
    calls_left: usize,
    reads_left: usize,
    exhausted: bool,
    /// first-parent generation number of every commit on the chain from `head`
    chain: Option<Option<HashMap<String, u64>>>,
    cat: Option<Option<CatFile>>,
}

impl<'a> History<'a> {
    fn new(dir: &'a Path, head: &'a str) -> Self {
        History { dir, head, calls_left: IDENTITY_MAX_GIT_CALLS, reads_left: IDENTITY_MAX_BLOB_READS, exhausted: false, chain: None, cat: None }
    }

    fn take_call(&mut self) -> Result<(), Exhausted> {
        if self.calls_left == 0 {
            self.exhausted = true;
            return Err(Exhausted);
        }
        self.calls_left -= 1;
        IDENTITY_GIT_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    async fn close(self) {
        if let Some(Some(c)) = self.cat {
            c.close().await;
        }
    }

    /// path -> generation of the earliest first-parent commit at which the file at that path
    /// declares `id` (`None`: history cannot tell for that path).
    async fn earliest_generations(&mut self, paths: &[&str], id: &Uuid) -> Result<HashMap<String, Option<u64>>, Exhausted> {
        let mut out: HashMap<String, Option<u64>> = paths.iter().map(|p| (p.to_string(), None)).collect();
        self.take_call()?;
        let mut args: Vec<&str> =
            vec!["--literal-pathspecs", "log", "--first-parent", "--no-renames", "--diff-merges=first-parent", "-z", "--format=%x01%H", "--name-only", self.head, "--"];
        args.extend(paths.iter().copied());
        let Ok((true, raw)) = git_output(self.dir, &args).await else { return Ok(out) };
        // newest first: "\x01<sha>\0\n<name>\0<name>\0..." per commit
        let mut touched: HashMap<&str, Vec<String>> = HashMap::new();
        let raw = String::from_utf8_lossy(&raw);
        for rec in raw.split('\u{1}').filter(|r| !r.is_empty()) {
            let Some((sha, names)) = rec.split_once('\0') else { continue };
            let names = names.strip_prefix('\n').unwrap_or(names);
            for name in names.split('\0').filter(|n| !n.is_empty()) {
                if let Some(p) = paths.iter().find(|p| **p == name) {
                    touched.entry(*p).or_default().push(sha.trim().to_string());
                }
            }
        }
        for p in paths {
            let Some(commits) = touched.get_mut(p) else { continue };
            if commits.len() > WINNER_MAX_COMMITS {
                continue; // cannot decide for this path
            }
            commits.reverse(); // oldest first
            for c in commits.iter() {
                let Some(bytes) = self.read_blob(&format!("{c}:{p}")).await? else { continue };
                let Ok(text) = std::str::from_utf8(&bytes) else { continue };
                if identity::declared_id(text) == DeclaredId::Valid(*id) {
                    out.insert(p.to_string(), self.generation(c).await?);
                    break;
                }
            }
        }
        Ok(out)
    }

    async fn generation(&mut self, commit: &str) -> Result<Option<u64>, Exhausted> {
        if self.chain.is_none() {
            self.take_call()?;
            let chain = match git_output(self.dir, &["rev-list", "--first-parent", self.head]).await {
                Ok((true, out)) => {
                    let shas: Vec<String> = String::from_utf8_lossy(&out).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
                    let n = shas.len() as u64;
                    Some(shas.into_iter().enumerate().map(|(i, s)| (s, n - i as u64)).collect())
                }
                _ => None,
            };
            self.chain = Some(chain);
        }
        Ok(self.chain.as_ref().and_then(|c| c.as_ref()).and_then(|c| c.get(commit).copied()))
    }

    /// Blob at `<commit>:<path>`; `None` when it does not exist there (or cannot be read).
    async fn read_blob(&mut self, spec: &str) -> Result<Option<Vec<u8>>, Exhausted> {
        if self.reads_left == 0 {
            self.exhausted = true;
            return Err(Exhausted);
        }
        self.reads_left -= 1;
        if self.cat.is_none() {
            self.take_call()?;
            crate::git::note_git_spawn(self.dir, "cat-file --batch");
            self.cat = Some(CatFile::start(self.dir).ok());
        }
        let Some(Some(cat)) = self.cat.as_mut() else { return Ok(None) };
        match tokio::time::timeout(std::time::Duration::from_secs(60), cat.read(spec, IDENTITY_MAX_BLOB_BYTES)).await {
            Ok(Ok(b)) => Ok(b),
            _ => {
                // the session is out of step or stuck: stop using it for this run
                if let Some(Some(c)) = self.cat.take() {
                    c.close().await;
                }
                self.cat = Some(None);
                Ok(None)
            }
        }
    }
}

/// Paths of the regular `.cook` files at `rev` whose metadata declares `id` (found with
/// `git grep`, then confirmed by reading each candidate's metadata). `tree` is
/// path -> blob sha of the regular `.cook` files at `rev`.
pub(crate) async fn persistent_claimants_at(dir: &Path, rev: &str, tree: &HashMap<String, String>, id: &Uuid) -> AppResult<Vec<String>> {
    Ok(claimants_and_blobs(dir, rev, tree, id).await?.0)
}

/// [`persistent_claimants_at`], with the candidate blobs it read (sha -> content).
async fn claimants_and_blobs(dir: &Path, rev: &str, tree: &HashMap<String, String>, id: &Uuid) -> AppResult<(Vec<String>, HashMap<String, Vec<u8>>)> {
    let needle = id.hyphenated().to_string();
    let (ok, out) = git_output(dir, &["grep", "-l", "-i", "-F", "-z", "--no-color", "-e", &needle, rev, "--", "*.cook"]).await?;
    if !ok {
        return Ok((vec![], HashMap::new())); // exit status 1: no match
    }
    let prefix = format!("{rev}:");
    let candidates: Vec<String> = String::from_utf8_lossy(&out)
        .split('\0')
        .filter_map(|s| s.strip_prefix(&prefix))
        .filter(|p| tree.contains_key(*p))
        .map(str::to_string)
        .collect();
    let shas: Vec<String> = candidates.iter().filter_map(|p| tree.get(p).cloned()).collect();
    let blobs = read_blobs(dir, &shas).await?;
    let mut found: Vec<String> = candidates
        .into_iter()
        .filter(|p| {
            let text = tree.get(p).and_then(|s| blobs.get(s)).and_then(|b| std::str::from_utf8(b).ok());
            text.is_some_and(|t| identity::declared_id(t) == DeclaredId::Valid(*id))
        })
        .collect();
    found.sort();
    Ok((found, blobs))
}

/// Every persistent id at `rev`: id -> paths. Reads every regular `.cook` blob (one
/// `git cat-file --batch`).
pub(crate) async fn persistent_ids_at(dir: &Path, tree: &HashMap<String, String>) -> AppResult<HashMap<Uuid, Vec<String>>> {
    let mut shas: Vec<String> = tree.values().cloned().collect();
    shas.sort();
    shas.dedup();
    let blobs = read_blobs(dir, &shas).await?;
    Ok(persistent_ids_in(tree, &blobs))
}

/// [`persistent_ids_at`] when the blobs of `tree` (sha -> content) are already read; a blob
/// missing from `blobs` declares nothing.
pub(crate) fn persistent_ids_in(tree: &HashMap<String, String>, blobs: &HashMap<String, Vec<u8>>) -> HashMap<Uuid, Vec<String>> {
    let mut out: HashMap<Uuid, Vec<String>> = HashMap::new();
    for (p, sha) in tree {
        if let Some(text) = blobs.get(sha).and_then(|b| std::str::from_utf8(b).ok())
            && let DeclaredId::Valid(u) = identity::declared_id(text)
        {
            out.entry(u).or_default().push(p.clone());
        }
    }
    for v in out.values_mut() {
        v.sort();
    }
    out
}

/// Resolve a recipe id to a path from Git at `rev`, for a write: the one file that carries
/// it as its persistent id; failing that, the un-normalised file whose path-derived id it is
/// (a persistent id always takes precedence, so a shadowed path-derived id never resolves).
/// Several files carrying it: 409 `id_conflict` listing them (even if history would pick a
/// winner for reads). Returns the path with the content of its blob, which this lookup
/// has read anyway (so the write path does not read it again).
pub(crate) async fn resolve_id_at(dir: &Path, rev: &str, tree: &HashMap<String, String>, id: &Uuid) -> AppResult<(String, Option<Vec<u8>>)> {
    // candidates: the files whose text mentions the id, and the file whose path-derived id it is
    let (mut candidates, mut blobs) = claimants_and_blobs(dir, rev, tree, id).await?;
    if let Some(p) = tree.keys().find(|p| identity::path_id(p) == *id) {
        candidates.push(p.clone());
    }
    // blobs are immutable: read only those the claimant search has not read already
    let shas: Vec<String> = candidates.iter().filter_map(|p| tree.get(p).cloned()).filter(|s| !blobs.contains_key(s)).collect();
    blobs.extend(read_blobs(dir, &shas).await?);
    let declared: Vec<(String, DeclaredId)> = candidates
        .iter()
        .map(|p| {
            let text = tree.get(p).and_then(|s| blobs.get(s)).and_then(|b| std::str::from_utf8(b).ok());
            (p.clone(), text.map_or(DeclaredId::Absent, identity::declared_id))
        })
        .collect();
    match identity::resolve_among(declared.iter().map(|(p, d)| (p.as_str(), d)), id) {
        identity::Resolution::Found(p) => {
            let bytes = tree.get(&p).and_then(|s| blobs.remove(s));
            Ok((p, bytes))
        }
        identity::Resolution::Conflict(paths) => Err(db::id_conflict_error(id, paths, None)),
        identity::Resolution::NotFound => Err(AppError::NotFound(format!("recipe {id} not found"))),
    }
}
