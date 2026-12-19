//! Recently deleted recipes (reads): the `.cook` files that commits deleted and that are still
//! deleted, newest first, and one of them as it was before the deletion. Nothing is stored:
//! the list is derived from Git's log of deletions at the indexed commit, read without the
//! repository lock ([`HistoryReader`]), and kept in memory per repository for the commit it
//! was read at. Restoring one is a write and lives in `service/write/undelete.rs`.
//!
//! * One `git log -M --diff-filter=D --raw` over the history of the indexed commit; a moved
//!   file is a rename, not a deletion. Every deleted `.cook` file of a commit is its own
//!   entry, named by `(commit, path)`.
//! * Title, tags, id and picture count come from the deleted blob, not from the commit
//!   message, so deletions made by hand or by multi-file commits are covered.
//! * Still deleted: an entry is left out when a recipe at the indexed commit carries its
//!   persistent id (moved by hand as delete plus add, or restored, also at another path); a
//!   file that had no id is left out when its path holds a recipe there. A deleted recipe
//!   with an id whose file name another recipe has taken since stays listed. Of several deletions of the same recipe (the same id, or the
//!   same path for a file without one) only the newest counts.
//! * The log is read only as far as the page asks for (and one entry more for `has_more`);
//!   a later page continues the scan kept for the same commit. The `git log` that read it is
//!   kept running (paused on its pipe) with the scan, so the next page reads on from where
//!   the last one stopped instead of reading the log again from the tip; when it is gone (a
//!   failed or cancelled read, a lost object) the log is read again from the tip and the
//!   rows already decided are skipped, which gives the same rows (the log of one commit is
//!   always the same, merges included).
//! * What is live at the tip (paths, persistent ids) comes from `git ls-tree` and the index:
//!   only files whose blob the index does not hold (not indexed, or indexed at another
//!   commit) are read from Git.
//! * A kept scan is dropped after [`SCAN_TTL`] without use (with its `git log`), and after a
//!   page that took it past [`SCAN_ROWS_MAX`] rows.
//!
//! Accepted limits: a deletion made only inside a merge's conflict resolution is not listed
//! (merges show no changes in the log); anything removed by rewriting history is gone;
//! entries never expire ("recent" means the first page).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::history::{commit_time, DetailIdentity};
use super::AppService;
use crate::cooklang;
use crate::db;
use crate::error::{AppError, AppResult};
use crate::git::{deletion_log_lost_object, DeletionLog, FileDeletion, HistoryReader};
use crate::identity::{self, DeclaredId};
use crate::images;
use crate::models::*;

/// Default and largest page of `GET /api/admin/deleted`.
pub const DELETED_DEFAULT_LIMIT: usize = 50;
pub const DELETED_MAX_LIMIT: usize = 200;
/// Deleted files whose blobs are read together (one `git cat-file --batch`).
const SCAN_BATCH: usize = 32;
/// How long one scan of the log may take.
const SCAN_TIMEOUT: Duration = Duration::from_secs(90);
/// A kept scan unused this long is dropped (and its paused `git log` stopped).
const SCAN_TTL: Duration = Duration::from_secs(5 * 60);
/// A kept scan with more rows than this is dropped after the page that read them (memory
/// stays bounded; a page that deep reads the log again).
const SCAN_ROWS_MAX: usize = 20_000;

/// One deleted file of the log and, when it is listed, its entry.
#[derive(Debug, Clone)]
struct Row {
    commit: String,
    path: String,
    entry: Option<DeletedRecipe>,
}

/// The part of the deletion log read so far for one commit of one repository.
struct Scan {
    tip: String,
    /// Every deleted file read so far, in log order (listed or not).
    rows: Vec<Row>,
    /// True when the whole log has been read.
    complete: bool,
    /// The regular `.cook` paths at `tip`.
    tip_paths: HashSet<String>,
    /// The persistent ids of the recipes at `tip`.
    live_ids: HashSet<Uuid>,
    /// Recipes already met (newer deletions): their ids, and the paths of all of them.
    seen_ids: HashSet<Uuid>,
    seen_paths: HashSet<String>,
    /// The `git log` the rows were read from, paused just after the last row (`None`: read
    /// again from the tip, skipping the rows, when more are needed).
    log: Option<DeletionLog>,
    /// When the scan was last used, and a count of its uses (for the expiry task).
    used: Instant,
    generation: u64,
}

type ScanSlot = Arc<tokio::sync::Mutex<Option<Scan>>>;

/// The kept scan of each repository (by clone directory), replaced when the commit moves.
static SCANS: std::sync::Mutex<Option<HashMap<PathBuf, ScanSlot>>> = std::sync::Mutex::new(None);

fn slot_for(dir: &std::path::Path) -> ScanSlot {
    let mut g = SCANS.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    // slots of other repositories that nobody uses and that hold nothing (or an expired
    // scan) go
    map.retain(|d, slot| d == dir || Arc::strong_count(slot) > 1 || !slot.try_lock().is_ok_and(|s| s.as_ref().is_none_or(|s| s.used.elapsed() >= SCAN_TTL)));
    map.entry(dir.to_path_buf()).or_default().clone()
}

/// Numbers the uses of kept scans (unique across scans, so a replaced scan's expiry task
/// never matches its successor).
static NEXT_USE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Drop the scan in `slot` after [`SCAN_TTL`] unless it was used again meanwhile.
fn expire_later(slot: ScanSlot, generation: u64) {
    tokio::spawn(async move {
        tokio::time::sleep(SCAN_TTL).await;
        let mut g = slot.lock().await;
        if g.as_ref().is_some_and(|s| s.generation == generation) {
            *g = None; // stops a paused `git log` (killed on drop)
        }
    });
}

/// The entry of one deleted file, from its text (lossy UTF-8).
fn entry_of(d: &FileDeletion, text: &str) -> DeletedRecipe {
    let recipe = cooklang::parse(text);
    let derived = recipe.derive(&d.path);
    let id = match identity::declared_id(text) {
        DeclaredId::Valid(u) => Some(u),
        _ => None,
    };
    let (deleted_by, op_type) = d.trailers();
    DeletedRecipe {
        title: derived.title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| super::write::stem(&d.path).to_string()),
        path: d.path.clone(),
        id,
        deleted_at: commit_time(d.committed_at),
        deleted_by,
        op_type,
        commit: d.commit.clone(),
        subject: d.message.lines().next().unwrap_or("").trim().to_string(),
        tags: derived.tags,
        picture_count: images::pictures_of(&recipe).all().len(),
        cursor: format!("{}:{}", d.commit, d.path),
    }
}

impl Scan {
    /// Decide one deleted file: listed unless a newer deletion of the same recipe was met or
    /// the recipe is back (its path or its persistent id is in use at the tip).
    #[cfg(test)]
    fn add(&mut self, d: &FileDeletion, text: &str) {
        self.add_entry(d, entry_of(d, text));
    }

    /// [`Self::add`] with the entry already made from the text ([`entry_of`]).
    fn add_entry(&mut self, d: &FileDeletion, entry: DeletedRecipe) {
        let dup = match entry.id {
            Some(u) => self.seen_ids.contains(&u),
            None => self.seen_paths.contains(&d.path),
        };
        // a recipe with an id is back only when that id is; another recipe that took its
        // file name since does not bring it back (restoring then asks for a new name)
        let back = match entry.id {
            Some(u) => self.live_ids.contains(&u),
            None => self.tip_paths.contains(&d.path),
        };
        if let Some(u) = entry.id {
            self.seen_ids.insert(u);
        }
        self.seen_paths.insert(d.path.clone());
        let listed = !dup && !back;
        self.rows.push(Row { commit: d.commit.clone(), path: d.path.clone(), entry: listed.then_some(entry) });
    }

    /// Index in `rows` just after the entry `before` names (0 without one); `None` while
    /// it has not been read (or, with the whole log read, when it is not in it).
    fn start_after(&self, before: Option<&Cursor>) -> Option<usize> {
        match before {
            None => Some(0),
            Some(Cursor::Entry(c, p)) => self.rows.iter().position(|r| &r.commit == c && &r.path == p).map(|i| i + 1),
            Some(Cursor::Commit(c)) => {
                let last = self.rows.iter().rposition(|r| &r.commit == c)?;
                // the commit's deletions may continue past what has been read
                (self.complete || self.rows.len() > last + 1).then_some(last + 1)
            }
        }
    }

    /// Whether the rows answer a page of `limit` after `before` (with one more for `has_more`).
    fn answers(&self, before: Option<&Cursor>, limit: usize) -> bool {
        if self.complete {
            return true;
        }
        match self.start_after(before) {
            None => false,
            Some(start) => self.rows[start..].iter().filter(|r| r.entry.is_some()).count() > limit,
        }
    }
}

/// A parsed `before`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Cursor {
    /// `<commit>:<path>`: after that entry.
    Entry(String, String),
    /// `<commit>`: after every deletion of that commit.
    Commit(String),
}

fn parse_cursor(s: &str) -> AppResult<Cursor> {
    let bad = || AppError::BadRequest(format!("`before` must be the `next_before` of the previous page (<commit>:<path>), not {s:?}"));
    let s = s.trim();
    let (c, p) = match s.split_once(':') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let c = c.to_ascii_lowercase();
    if !crate::git::is_full_sha(&c) {
        return Err(bad());
    }
    Ok(match p {
        Some(p) if !p.is_empty() => Cursor::Entry(c, p.to_string()),
        Some(_) => return Err(bad()),
        None => Cursor::Commit(c),
    })
}

impl AppService {
    /// `GET /api/admin/deleted`: the recipes that are still deleted, newest deletion first.
    pub async fn deleted_recipes(&self, q: DeletedQuery) -> AppResult<DeletedList> {
        let limit = q.limit.unwrap_or(DELETED_DEFAULT_LIMIT).clamp(1, DELETED_MAX_LIMIT);
        let before = q.before.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(parse_cursor).transpose()?;
        let slot = slot_for(&self.cfg.repo_dir);
        let mut guard = slot.lock().await;
        if guard.as_ref().is_some_and(|s| s.used.elapsed() >= SCAN_TTL) {
            *guard = None;
        }
        // an unchanged index (the indexed commit is the kept scan's) costs no git run
        let indexed = db::get_state(&self.pool, "indexed_head").await?.filter(|h| crate::git::is_full_sha(h));
        let repo = self.git.history_reader();
        let kept = guard.as_ref().is_some_and(|s| indexed.as_deref() == Some(s.tip.as_str()));
        if !kept {
            let tip = self.history_tip(&repo).await?;
            if guard.as_ref().is_none_or(|s| s.tip != tip) {
                *guard = Some(self.new_scan(&repo, &tip).await?);
            }
        }
        let scan = guard.as_mut().ok_or_else(|| AppError::Internal("deleted recipes: no scan".into()))?;
        if !scan.answers(before.as_ref(), limit) {
            let want = |s: &Scan| s.answers(before.as_ref(), limit);
            match tokio::time::timeout(SCAN_TIMEOUT, self.extend_scan(&repo, scan, &want)).await {
                Ok(r) => r?,
                Err(_) => return Err(AppError::Git("reading the log of deleted recipes timed out".into())),
            }
        }
        let Some(start) = scan.start_after(before.as_ref()) else {
            return Err(AppError::NotFound(format!("{:?} is not in the list of deleted recipes", q.before.unwrap_or_default())));
        };
        let mut listed = scan.rows[start..].iter().filter_map(|r| r.entry.clone());
        let recipes: Vec<DeletedRecipe> = listed.by_ref().take(limit).collect();
        let has_more = listed.next().is_some();
        let next_before = if has_more { recipes.last().map(|e| e.cursor.clone()) } else { None };
        if scan.rows.len() > SCAN_ROWS_MAX {
            *guard = None;
        } else {
            scan.used = Instant::now();
            scan.generation = NEXT_USE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            expire_later(slot.clone(), scan.generation);
        }
        Ok(DeletedList { recipes, has_more, next_before })
    }

    /// An empty scan at `tip`: what is live there (paths and persistent ids). The paths come
    /// from `git ls-tree`; the id of a file whose blob the index holds at that path comes from
    /// the index (the same `declared_id` of the same bytes), and only the other files (not
    /// indexed: too large, not UTF-8; or the index is at another commit) are read from Git.
    async fn new_scan(&self, repo: &HistoryReader<'_>, tip: &str) -> AppResult<Scan> {
        let tree = repo.ls_tree_cook(tip).await?;
        let claims = {
            let mut conn = db::acquire(&self.pool).await?;
            db::id_claims(&mut conn).await?
        };
        let by_path: HashMap<&str, &identity::IdClaim> = claims.iter().map(|c| (c.path.as_str(), c)).collect();
        let mut live_ids: HashSet<Uuid> = HashSet::new();
        let mut unknown: HashMap<String, String> = HashMap::new();
        for (p, sha) in &tree {
            match by_path.get(p.as_str()) {
                Some(c) if c.blob_sha == *sha => {
                    if c.source == identity::IdSource::Persistent {
                        live_ids.insert(c.id);
                    }
                }
                _ => {
                    unknown.insert(p.clone(), sha.clone());
                }
            }
        }
        if !unknown.is_empty() {
            live_ids.extend(super::ids::persistent_ids_at(&self.cfg.repo_dir, &unknown).await?.into_keys());
        }
        Ok(Scan {
            tip: tip.to_string(),
            rows: vec![],
            complete: false,
            tip_paths: tree.into_keys().collect(),
            live_ids,
            seen_ids: HashSet::new(),
            seen_paths: HashSet::new(),
            log: None,
            used: Instant::now(),
            generation: 0,
        })
    }

    /// Read the log further until `enough` says the rows answer, or to its end. The paused
    /// log of the scan continues where it stopped; without one the log is read again from the
    /// tip and the rows already decided are skipped (the log of one commit is always the
    /// same). A read that lost an object to a repack is tried once more (from the tip).
    async fn extend_scan(&self, repo: &HistoryReader<'_>, scan: &mut Scan, enough: &(dyn Fn(&Scan) -> bool + Sync)) -> AppResult<()> {
        let resumed = scan.log.is_some();
        match self.extend_scan_once(repo, scan, enough).await {
            // a paused log that fails is not trusted further: read again from the tip
            Err(e) if resumed || deletion_log_lost_object(&e) => {
                tracing::debug!(error = %e, "the lock-free log of deleted recipes failed; trying once more from the tip");
                self.extend_scan_once(repo, scan, enough).await
            }
            other => other,
        }
    }

    async fn extend_scan_once(&self, repo: &HistoryReader<'_>, scan: &mut Scan, enough: &(dyn Fn(&Scan) -> bool + Sync)) -> AppResult<()> {
        // a cancelled read (the timeout) drops the log taken here, so a later read never
        // continues a log whose position is not that of the rows
        let (mut log, mut skip) = match scan.log.take() {
            Some(l) => (l, 0),
            None => (repo.deletion_log(&scan.tip).await?, scan.rows.len()),
        };
        let mut batch: Vec<FileDeletion> = vec![];
        let result: AppResult<()> = async {
            loop {
                let next = log.next().await?;
                let at_end = next.is_none();
                if let Some(d) = next {
                    if skip > 0 {
                        skip -= 1;
                        continue;
                    }
                    batch.push(d);
                }
                if batch.len() >= SCAN_BATCH || (at_end && !batch.is_empty()) {
                    let mut shas: Vec<String> = batch.iter().map(|d| d.blob.clone()).collect();
                    shas.sort();
                    shas.dedup();
                    let blobs = super::read_blobs(&self.cfg.repo_dir, &shas).await?;
                    let texts: Vec<(FileDeletion, String)> = batch
                        .drain(..)
                        .map(|d| {
                            let text = blobs.get(&d.blob).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
                            (d, text)
                        })
                        .collect();
                    // parsing up to a batch of recipes: on the blocking pool (the scan's lock
                    // keeps this to one batch per repository at a time)
                    let entries = crate::blocking::unbounded(move || {
                        texts
                            .into_iter()
                            .map(|(d, text)| {
                                let e = entry_of(&d, &text);
                                (d, e)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await?;
                    for (d, e) in entries {
                        scan.add_entry(&d, e);
                    }
                    if enough(scan) {
                        return Ok(());
                    }
                }
                if at_end {
                    scan.complete = true;
                    return Ok(());
                }
            }
        }
        .await;
        if result.is_ok() && !scan.complete {
            // paused just after the last row: the next page reads on from here
            scan.log = Some(log);
        } else {
            log.stop().await;
        }
        result
    }

    /// `GET /api/admin/deleted/preview`: the recipe `commit` deleted at `path`, as it was in
    /// the commit's first parent. 404 unless `commit` (full or abbreviated hex) is in the
    /// history of the indexed commit and deleted that `.cook` file.
    pub async fn deleted_recipe_preview(&self, commit: &str, path: &str) -> AppResult<DeletedRecipePreview> {
        let path = path.trim().trim_start_matches('/');
        let repo = self.git.history_reader();
        let tip = self.history_tip(&repo).await?;
        let (d, parent) = find_deletion(&repo, &tip, commit, path).await?;
        // the deletion names the file's blob in the parent: read it by sha from the shared
        // `cat-file --batch` workers (no `ls-tree`, no one-shot `cat-file`)
        let text = match self.blobs.read(&d.blob, super::history::VERSION_READ_MAX, false).await? {
            Some(b) => String::from_utf8_lossy(&b).into_owned(),
            None => return Err(AppError::NotFound(format!("{path} is not in commit {parent}"))),
        };
        let parent_time = repo_commit_time(&repo, &parent).await;
        let (id, source) = identity::effective_id(path, &text);
        let ident = DetailIdentity {
            id,
            id_source: source.as_str().to_string(),
            id_status: "deleted".into(),
            id_conflict_paths: vec![],
            created_at: commit_time(parent_time),
        };
        let deleted = entry_of(&d, &text);
        let detail = self.detail_of_text(ident, path, &d.blob, &parent, parent_time, text).await?;
        Ok(DeletedRecipePreview { revision: d.blob.clone(), detail, deleted })
    }
}

/// The deletion of `path` by `commit` (user input) and the commit's first parent: 404 unless
/// `commit` names an ancestor of `tip` that deleted that `.cook` file (compared with its first
/// parent, renames detected). Also used by the restore write, at the fetched head.
pub(crate) async fn find_deletion(repo: &HistoryReader<'_>, tip: &str, commit: &str, path: &str) -> AppResult<(FileDeletion, String)> {
    let short = commit.trim();
    let not_found = || AppError::NotFound(format!("commit {short:?} did not delete the recipe file {path:?}"));
    if path.is_empty() || !path.ends_with(".cook") || path.contains('\n') {
        return Err(not_found());
    }
    let full = repo.resolve_history_commit(commit, tip).await.map_err(|_| AppError::NotFound(format!("commit {short:?} is not in the repository's history")))?;
    let d = repo.deletion_in(&full, path).await?.ok_or_else(not_found)?;
    let parent = repo.first_parent(&full).await?.ok_or_else(not_found)?;
    Ok((d, parent))
}

async fn repo_commit_time(repo: &HistoryReader<'_>, commit: &str) -> i64 {
    repo.commit_time(commit).await.unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn del(commit: &str, path: &str) -> FileDeletion {
        FileDeletion { commit: commit.into(), committed_at: 0, committer: String::new(), message: "Delete\n".into(), path: path.into(), blob: "b".repeat(40) }
    }

    fn scan() -> Scan {
        Scan {
            tip: "t".into(),
            rows: vec![],
            complete: false,
            tip_paths: HashSet::new(),
            live_ids: HashSet::new(),
            seen_ids: HashSet::new(),
            seen_paths: HashSet::new(),
            log: None,
            used: Instant::now(),
            generation: 0,
        }
    }

    #[test]
    fn only_the_newest_deletion_of_a_recipe_that_is_still_gone_is_listed() {
        let id = Uuid::new_v4();
        let claimed = Uuid::new_v4();
        let mut s = scan();
        s.tip_paths.insert("back.cook".into());
        s.live_ids.insert(claimed);
        let with_id = |u: &Uuid| format!("---\nid: {u}\ntitle: T\n---\n\nStir.\n");
        let c = |n: char| n.to_string().repeat(40);
        s.add(&del(&c('a'), "x.cook"), &with_id(&id)); // newest deletion of `id`
        s.add(&del(&c('b'), "back.cook"), "Stir.\n"); // the path holds a recipe again
        s.add(&del(&c('c'), "moved.cook"), &with_id(&claimed)); // its id lives elsewhere
        s.add(&del(&c('d'), "y.cook"), &with_id(&id)); // an older deletion of `id`
        s.add(&del(&c('9'), "back.cook"), &with_id(&Uuid::new_v4())); // its name was taken by another recipe: still gone
        s.add(&del(&c('e'), "plain.cook"), "Stir.\n");
        s.add(&del(&c('f'), "plain.cook"), "Stir well.\n"); // older deletion at the same path, no id
        let listed: Vec<&str> = s.rows.iter().filter_map(|r| r.entry.as_ref()).map(|e| e.path.as_str()).collect();
        assert_eq!(listed, vec!["x.cook", "back.cook", "plain.cook"]);
        assert_eq!(s.rows[0].entry.as_ref().unwrap().id, Some(id));
        assert_eq!(s.rows[5].entry.as_ref().unwrap().id, None);
    }

    #[test]
    fn cursors() {
        let c = "a".repeat(40);
        assert_eq!(parse_cursor(&format!("{c}:dir/x:y.cook")).unwrap(), Cursor::Entry(c.clone(), "dir/x:y.cook".into()));
        assert_eq!(parse_cursor(&c.to_uppercase()).unwrap(), Cursor::Commit(c.clone()));
        for bad in ["abc", "HEAD:x.cook", &format!("{c}:"), "--all"] {
            assert!(parse_cursor(bad).is_err(), "{bad}");
        }
    }
}
