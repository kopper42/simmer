//! Multi-file operations, which a single recipe revision cannot guard:
//! tag and category create/rename/merge/delete, ingredient rename/merge, imports and the
//! taxonomy export. One implementation of preview and execution, shared by HTTP and MCP.
//!
//! # Contract
//!
//! * **Preview** (`preview: true`): under the repository lock, fetch, then compute the
//!   operation against the fetched remote head *from Git* (never the index): the target set
//!   (every file that would change, with its path, recipe id, current blob sha and a
//!   per-file summary and occurrence count). The response carries the commit it was computed
//!   from and a `preview_token`.
//! * **Preview token** = `v1.<commit>.<hash>`. It is stateless: `hash` covers the operation
//!   type, its canonical parameters and the target set (path, revision, occurrences), and the
//!   set can be rebuilt at any time by recomputing the operation at `<commit>` (Git objects
//!   are immutable). Nothing lives only in Postgres.
//! * **Execute** with the token: after fetching, recompute the set at `<commit>` (must hash to
//!   the token, else 400: the token belongs to a different request) and at the fetched head.
//!   Any targeted file whose revision changed, any file that joined or left the set, gives a
//!   409 (`reason: target_set_changed`) listing exactly `changed`, `appeared` and
//!   `disappeared`; nothing is applied. Otherwise all files are written, committed as one
//!   commit with the operation trailers and pushed fast-forward. A rejected push publishes
//!   nothing: fetch, recompute, and either conflict or rebuild and retry (bounded).
//! * **Without a token**: refused (428 `revision_required`, "preview first") while
//!   `REQUIRE_REVISION` is on; with it off, accepted with a logged warning and applied to the
//!   latest state (after a rejected push: recomputed and rebuilt), reporting the set actually
//!   changed. Trusted in-process callers (CLI, library) use [`BulkOptions::latest`].
//! * **Idempotency**: the operation id is the client key (or generated); the commit carries
//!   `Recipe-Server-Op-Id`, `-Caller`, `-Op-Type` and `-Request-Hash` (sha256 over the
//!   operation type, its parameters and the preview token, i.e. the previewed set). Replay
//!   is resolved before anything else, from the operations cache or from Git (so it survives
//!   an emptied cache); the replayed report is rebuilt by recomputing the operation at the
//!   commit's parent, which is exactly the state it was applied to. Same key with a different
//!   request or caller: 422.
//! * **No-change operations** make no commit, so there is no durable record. A retry with
//!   the same key simply runs again: against an unchanged repository it again changes
//!   nothing and returns the same `changed: false` report; with a preview token, if the
//!   repository has since gained targets, the retry is a 409 instead of applying them.
//!   `operations_get` reports such an id as `not_saved`, which is accurate: nothing was
//!   saved.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::write::{repo_commit_time, stem};
use super::{ensure_newline, import_path, read_blobs, AppService};
use crate::config::Config;
use crate::cooklang::{self, Item, Segment};
use crate::db;
use crate::error::{AppError, AppResult, ConflictDetails};
use crate::git::{safe_rel_path, HistoryReader, LockedRepo, OpTrailers, TreeEntry};
use crate::identity::{self, DeclaredId};
use crate::metadata_edit::{self as me, ListKey};
use crate::models::*;
use crate::taxonomy::{self, Definitions, FileState, TagGroup, DEFINITIONS_PATH};

/// Attempts to publish one multi-file operation when the remote keeps advancing.
const MAX_PUSH_ATTEMPTS: usize = 3;
const TOKEN_VERSION: &str = "v1";

// ----- what an operation is -------------------------------------------------------------

pub(super) enum BulkKind {
    /// Tag/category edits. `target: None` deletes the sources. `create` defines `target`
    /// (no sources) and assigns it to `assign` (recipe references).
    Labels { kind: &'static str, sources: Vec<String>, target: Option<String>, create: bool, assign: Vec<String> },
    Ingredients { sources: Vec<String>, target: String },
    /// `pre`: per-file problems found before the repository is read (size limits);
    /// `notes`: per-file results from collecting a directory, appended to the report.
    Import { files: Vec<ImportFile>, pre: Vec<Option<String>>, notes: Vec<ImportFileResult> },
    /// Write these definitions into the file (taxonomy export).
    Define { defs: Definitions },
    /// Replace the whole tag group list in the definitions file.
    Groups { groups: Vec<TagGroup> },
    /// Import with match finding (an upload from the staging area and the caller's choices):
    /// `service/backup.rs`.
    Backup(std::sync::Arc<super::backup::Input>),
    /// Remove these recipes (references: id, slug or path) and the picture files no remaining
    /// recipe uses.
    Remove { refs: Vec<String> },
}

pub(super) struct BulkSpec {
    pub op_type: String,
    /// Canonical parameters (hashed into the request hash and the preview token).
    pub params: Value,
    pub kind: BulkKind,
    /// Commit subject (user text already passed through `commit_text`).
    pub subject: String,
}

impl BulkSpec {
    fn file_only(&self) -> bool {
        matches!(&self.kind, BulkKind::Define { .. } | BulkKind::Groups { .. }) || matches!(&self.kind, BulkKind::Labels { create: true, assign, .. } if assign.is_empty())
    }

    /// Whether computing the operation reads the recipe files. The operations on the
    /// definitions file alone ([`Self::file_only`]: the taxonomy export, the tag groups, and
    /// defining a label without assigning it) read nothing else: their checks (an invalid
    /// file, a label already defined) look at the definitions file only.
    fn reads_recipes(&self) -> bool {
        !self.file_only()
    }

    /// The parameters a preview token covers. An import's token leaves out the choices: it
    /// covers the upload and what each recipe matched ([`Computed::basis`]), so the choices
    /// made after the preview do not need a second preview. The request hash (idempotency)
    /// covers `params` in full.
    fn token_params(&self) -> Value {
        let mut p = self.params.clone();
        if matches!(&self.kind, BulkKind::Backup(_))
            && let Some(o) = p.as_object_mut()
        {
            o.remove("choices");
        }
        p
    }
}

/// One file the operation changes.
#[derive(Debug, Clone)]
pub(super) struct Planned {
    pub path: String,
    pub id: Option<Uuid>,
    /// Blob sha at the computed commit (`None`: the file does not exist yet).
    pub revision: Option<String>,
    pub action: &'static str,
    pub occurrences: usize,
    pub summary: String,
    pub content: PlannedContent,
}

#[derive(Debug, Clone)]
pub(super) enum PlannedContent {
    Text(String),
    Definitions(Definitions),
    /// A picture file, copied from this file of the import staging area.
    File(std::path::PathBuf),
    /// The file is removed (a recipe, or a picture file nothing uses any more).
    Remove,
}

/// The operation computed against one commit.
pub(super) struct Computed {
    pub rev: String,
    /// Sorted by path.
    pub targets: Vec<Planned>,
    /// Something to operate on exists (a label or ingredient is in use or defined).
    pub found: bool,
    /// Files that would have to change but cannot be edited safely.
    pub errors: Vec<String>,
    /// Imports: the per-file report.
    pub files: Option<Vec<ImportFileResult>>,
    /// Label operations: the definitions file at `rev`.
    pub defs: Option<FileState>,
    /// Imports: paths of files that get a new random id from the server. The id is drawn
    /// per execution, so a preview does not show it (`id: null`) and a replay reads it back
    /// from the commit.
    pub generated_ids: HashSet<String>,
    /// Imports with match finding: what the preview token covers instead of the targets
    /// (per uploaded recipe: what it matched, and at which revision). The targets depend on
    /// the caller's choices; this does not.
    pub basis: Option<Vec<Value>>,
    /// Imports with match finding: the report.
    pub backup: Option<super::backup::ImportComputed>,
    /// Removing recipes: the per-reference report, the pictures and the warnings.
    pub remove: Option<RemoveDetail>,
}

impl Computed {
    fn recipe_targets(&self) -> impl Iterator<Item = &Planned> {
        self.targets.iter().filter(|t| t.path != DEFINITIONS_PATH)
    }

    fn definitions_changed(&self) -> bool {
        self.targets.iter().any(|t| t.path == DEFINITIONS_PATH)
    }

    fn hash(&self, spec: &BulkSpec) -> String {
        let set: Vec<Value> = match &self.basis {
            Some(b) => b.clone(),
            None => self.targets.iter().map(|t| json!([t.path, t.revision, t.occurrences])).collect(),
        };
        let canonical = json!({ "v": TOKEN_VERSION, "op": spec.op_type, "params": spec.token_params(), "targets": set });
        hex::encode(Sha256::digest(serde_json::to_string(&canonical).unwrap_or_default().as_bytes()))[..32].to_string()
    }

    pub(super) fn token(&self, spec: &BulkSpec) -> String {
        format!("{TOKEN_VERSION}.{}.{}", self.rev, self.hash(spec))
    }

    fn preview(&self, spec: &BulkSpec, detail: Option<Value>) -> BulkPreview {
        let mut targets: Vec<BulkTarget> = self.targets.iter().map(target_view).collect();
        let mut files = self.files.clone();
        for t in targets.iter_mut().filter(|t| self.generated_ids.contains(&t.path)) {
            t.id = None;
        }
        for f in files.iter_mut().flatten().filter(|f| f.path.as_ref().is_some_and(|p| self.generated_ids.contains(p))) {
            f.id = None;
        }
        BulkPreview {
            preview: true,
            op_type: spec.op_type.clone(),
            commit: self.rev.clone(),
            preview_token: self.token(spec),
            targets,
            changed_recipes: self.recipe_targets().count(),
            definitions_changed: self.definitions_changed(),
            files,
            detail,
        }
    }
}

fn target_view(t: &Planned) -> BulkTarget {
    BulkTarget { path: t.path.clone(), id: t.id, revision: t.revision.clone(), action: t.action.into(), occurrences: t.occurrences, summary: t.summary.clone() }
}

/// What an execution produced.
pub(super) struct Executed {
    pub op_id: String,
    pub changed: bool,
    pub replayed: bool,
    pub commit: Option<String>,
    pub indexed: bool,
    pub computed: Computed,
}

impl Executed {
    pub fn edit_report(&self, op_type: &str) -> EditReport {
        let paths: Vec<String> = self.computed.recipe_targets().map(|t| t.path.clone()).collect();
        EditReport {
            changed_recipes: paths.len(),
            commit: self.commit.clone(),
            paths,
            operation_id: Some(self.op_id.clone()),
            outcome: self.commit.as_ref().map(|_| if self.indexed { Outcome::SavedIndexed } else { Outcome::SavedIndexPending }),
            op_type: op_type.to_string(),
            changed: self.changed,
            replayed: self.replayed,
            indexed: self.indexed,
            changes: self.computed.targets.iter().map(|t| PathChange { path: t.path.clone(), occurrences: t.occurrences, summary: t.summary.clone() }).collect(),
            definitions_changed: self.computed.definitions_changed(),
        }
    }

    pub fn import_report(&self) -> ImportReport {
        let files = self.computed.files.clone().unwrap_or_default();
        let mut r = ImportReport {
            commit: self.commit.clone(),
            operation_id: Some(self.op_id.clone()),
            outcome: self.commit.as_ref().map(|_| if self.indexed { Outcome::SavedIndexed } else { Outcome::SavedIndexPending }),
            changed: self.changed,
            replayed: self.replayed,
            indexed: self.indexed,
            ..Default::default()
        };
        for f in &files {
            match f.status.as_str() {
                "created" => r.created += 1,
                "unchanged" => r.unchanged += 1,
                "duplicate" => r.duplicates += 1,
                "conflict" => r.conflicts += 1,
                "skipped" => {}
                _ => r.errors += 1,
            }
        }
        r.files = files;
        r
    }
}

pub(super) enum BulkRun {
    Preview(BulkPreview),
    Done(Executed),
}

// ----- the repository snapshot ------------------------------------------------------------

pub(super) struct SnapFile {
    pub sha: String,
    /// `None` when the blob is not UTF-8.
    pub text: Option<String>,
}

/// Every readable recipe file at one commit, from Git objects.
pub(super) struct Snapshot {
    pub files: BTreeMap<String, SnapFile>,
    /// Entries at the commit that are not readable recipe files but occupy a path: symbolic
    /// links and submodules (any name), and `.cook` files that are too large or at a refused
    /// path. path -> what it is. Nothing can be written at or below such a path.
    pub blocked: BTreeMap<String, String>,
}

fn label_key(kind: &str) -> ListKey<'static> {
    if kind == "category" { me::CATEGORIES } else { me::TAGS }
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase()
}

/// The recipe id of a file: its persistent id, else the path-derived id
/// ([`identity::effective_id`], the one rule used everywhere).
pub(super) fn recipe_id_of(path: &str, text: Option<&str>) -> Uuid {
    match text {
        Some(t) => identity::effective_id(path, t).0,
        None => identity::path_id(path),
    }
}

/// Run CPU-bound work (parsing, matching) on the blocking pool, at most
/// [`crate::blocking::COMPUTE`] (2) at once. Each runs while its caller holds the repository
/// lock, so normally there is one per repository; a computation whose request was dropped keeps
/// running to its end (blocking work cannot be cancelled) after the lock was released, and the
/// permit it holds until then keeps the next ones from piling up beside it. A panic in `work`
/// is raised again in the calling task, exactly as if it had run there: the request fails the
/// same way as before, and the repository lock (a `tokio` mutex and a file lock, released when
/// the caller's guard is dropped while unwinding) is not poisoned.
pub(super) async fn offload<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> AppResult<T> {
    crate::blocking::run(&crate::blocking::COMPUTE, work).await
}

/// Where [`AppService::compute_in`] reads Git: under the repository lock, or without it
/// (a preview, which reads only immutable objects at a commit resolved under the lock).
pub(super) enum GitSrc<'r, 'a> {
    Locked(&'r LockedRepo<'a>),
    Free(&'r HistoryReader<'a>),
}

impl GitSrc<'_, '_> {
    fn dir(&self) -> &std::path::Path {
        match self {
            GitSrc::Locked(r) => r.dir(),
            GitSrc::Free(r) => r.dir(),
        }
    }

    async fn resolve_commit(&self, rev: &str) -> AppResult<String> {
        match self {
            GitSrc::Locked(r) => r.resolve_commit(rev).await,
            GitSrc::Free(r) => r.resolve_commit(rev).await,
        }
    }

    async fn ls_tree_entries_and_special(&self, rev: &str) -> AppResult<(HashMap<String, TreeEntry>, HashMap<String, TreeEntry>)> {
        match self {
            GitSrc::Locked(r) => r.ls_tree_entries_and_special(rev).await,
            GitSrc::Free(r) => r.ls_tree_entries_and_special(rev).await,
        }
    }

    async fn ls_tree_pictures(&self, rev: &str) -> AppResult<HashMap<String, TreeEntry>> {
        match self {
            GitSrc::Locked(r) => r.ls_tree_pictures(rev).await,
            GitSrc::Free(r) => r.ls_tree_pictures(rev).await,
        }
    }
}

impl AppService {
    async fn snapshot(&self, src: &GitSrc<'_, '_>, rev: &str) -> AppResult<Snapshot> {
        let max = self.cfg.security.index_max_file_bytes;
        // the `.cook` entries and the special ones from one listing
        let (entries, special) = src.ls_tree_entries_and_special(rev).await?;
        let mut blocked: BTreeMap<String, String> = special.into_iter().map(|(p, e)| (p, e.describe())).collect();
        for (p, e) in &entries {
            if e.is_regular_file() && (e.size.is_some_and(|n| n > max) || safe_rel_path(p).is_err()) {
                blocked.insert(p.clone(), format!("a file that cannot be indexed ({} bytes)", e.size.unwrap_or_default()));
            }
        }
        let mut keep: Vec<(String, String)> = entries
            .into_iter()
            .filter(|(p, e)| e.is_regular_file() && e.size.is_none_or(|n| n <= max) && safe_rel_path(p).is_ok())
            .map(|(p, e)| (p, e.sha))
            .collect();
        keep.sort();
        let mut shas: Vec<String> = keep.iter().map(|(_, s)| s.clone()).collect();
        shas.sort();
        shas.dedup();
        let mut blobs = read_blobs(src.dir(), &shas).await?;
        // paths per blob still to come: the last one takes the bytes, the others copy them
        let mut uses: HashMap<String, usize> = HashMap::new();
        for (_, sha) in &keep {
            *uses.entry(sha.clone()).or_default() += 1;
        }
        let files = keep
            .into_iter()
            .map(|(p, sha)| {
                let left = uses.get_mut(&sha).map(|n| {
                    *n -= 1;
                    *n
                });
                let bytes = match left {
                    Some(0) => blobs.remove(&sha),
                    _ => blobs.get(&sha).cloned(),
                };
                let text = bytes.and_then(|b| String::from_utf8(b).ok()).filter(|t| !t.contains('\0'));
                (p, SnapFile { sha, text })
            })
            .collect();
        Ok(Snapshot { files, blocked })
    }

    /// Compute `spec` against commit `rev`, from Git only.
    ///
    /// The parsing and matching run on the blocking pool ([`offload`]). The caller holds the
    /// repository lock across this call and keeps holding it while the blocking work runs:
    /// `spawn_blocking` moves the work off the async workers, it does not release the lock.
    pub(super) async fn compute(&self, repo: &LockedRepo<'_>, rev: &str, spec: &BulkSpec) -> AppResult<Computed> {
        self.compute_in(&GitSrc::Locked(repo), rev, spec).await
    }

    /// [`Self::compute`] reading Git through `src`. Only a remove needs the lock
    /// ([`GitSrc::Locked`]): its picture check searches the recipes under it.
    pub(super) async fn compute_in(&self, src: &GitSrc<'_, '_>, rev: &str, spec: &BulkSpec) -> AppResult<Computed> {
        let rev = src.resolve_commit(rev).await?;
        let mut c =
            Computed { rev: rev.clone(), targets: vec![], found: false, errors: vec![], files: None, defs: None, generated_ids: HashSet::new(), basis: None, backup: None, remove: None };
        // Operations on the definitions file alone read no recipe: setting the tag groups,
        // the taxonomy export, and defining a label without assigning it (their checks look
        // at the definitions file only).
        let snap = if spec.reads_recipes() { self.snapshot(src, &rev).await? } else { Snapshot { files: BTreeMap::new(), blocked: BTreeMap::new() } };
        let mut c = match &spec.kind {
            BulkKind::Labels { kind, sources, target, create, assign } => {
                let defs = taxonomy::read_at(src.dir(), &rev).await?;
                let (kind, sources, target, create, assign) = (*kind, sources.clone(), target.clone(), *create, assign.clone());
                if spec.reads_recipes() {
                    offload(move || {
                        compute_labels(&mut c, &snap, &defs, kind, &sources, target.as_deref(), create, &assign)?;
                        c.defs = Some(defs);
                        Ok::<_, AppError>(c)
                    })
                    .await??
                } else {
                    compute_labels(&mut c, &snap, &defs, kind, &sources, target.as_deref(), create, &assign)?;
                    c.defs = Some(defs);
                    c
                }
            }
            BulkKind::Ingredients { sources, target } => {
                let (sources, target) = (sources.clone(), target.clone());
                offload(move || {
                    compute_ingredients(&mut c, &snap, &sources, &target);
                    c
                })
                .await?
            }
            BulkKind::Import { files, pre, notes } => {
                let (cfg, files, pre, notes) = (self.cfg.clone(), files.clone(), pre.clone(), notes.clone());
                offload(move || {
                    compute_import(&cfg, &mut c, &snap, &files, &pre, &notes);
                    c
                })
                .await?
            }
            BulkKind::Define { defs: wanted } => {
                let defs = taxonomy::read_at(src.dir(), &rev).await?;
                compute_define(&mut c, &defs, wanted)?;
                c.defs = Some(defs);
                c
            }
            BulkKind::Groups { groups } => {
                let defs = taxonomy::read_at(src.dir(), &rev).await?;
                compute_groups(&mut c, &defs, groups)?;
                c.defs = Some(defs);
                c
            }
            BulkKind::Backup(input) => {
                let defs = taxonomy::read_at(src.dir(), &rev).await?;
                let pictures = src.ls_tree_pictures(&rev).await?;
                let (cfg, input) = (self.cfg.clone(), input.clone());
                offload(move || {
                    AppService::compute_backup(&cfg, &mut c, &snap, &defs, &pictures, &input);
                    c.defs = Some(defs);
                    c
                })
                .await?
            }
            BulkKind::Remove { refs } => {
                let refs = refs.clone();
                let (mut c, removed, picture_refs) = offload(move || {
                    let (removed, picture_refs) = compute_remove(&mut c, &snap, &refs);
                    (c, removed, picture_refs)
                })
                .await?;
                let GitSrc::Locked(repo) = src else {
                    return Err(AppError::Internal("removing recipes is computed under the repository lock".into()));
                };
                self.compute_remove_pictures(repo, &rev, &mut c, &removed, &picture_refs).await?;
                c
            }
        };
        c.targets.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(c)
    }
}

/// Imports are creates through the application: a file without an `id`
/// gets a new random UUID v4 written into its front matter (a file that keeps its
/// metadata only in `>>` lines is converted to front matter first, as for any create); a
/// file that carries an `id` keeps it if no file in the repository uses it, and is
/// reported as a `conflict` (and skipped) if one does; an `id` that is not a valid id is
/// an error for that file. A file already present at its path is `unchanged` when it is
/// the same text, also once the server's id is added; a different recipe there is a
/// `conflict` (an import never overwrites).
fn compute_import(cfg: &Config, c: &mut Computed, snap: &Snapshot, files: &[ImportFile], pre: &[Option<String>], notes: &[ImportFileResult]) {
    c.found = true;
    // ids and content keys (text without the id) already in the repository
    let mut ids: HashMap<Uuid, String> = HashMap::new();
    let mut keys: HashMap<String, String> = HashMap::new();
    for (p, f) in &snap.files {
        ids.insert(recipe_id_of(p, f.text.as_deref()), p.clone());
        if let Some(t) = &f.text {
            keys.entry(db::content_hash(&identity::without_id(t))).or_insert_with(|| p.clone());
        }
    }
    // the ids in use (the keys of `ids`), kept beside it so a new id is drawn without
    // collecting them again for every file
    let mut taken: HashSet<Uuid> = ids.keys().copied().collect();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut results = vec![];
    for (i, f) in files.iter().enumerate() {
        let mut res = ImportFileResult { name: f.name.clone(), path: None, status: "error".into(), id: None, error: None };
        let mut generated = false;
        let outcome: Result<(), String> = (|| {
            let path = import_path(&f.name, &cfg.recipes_subdir).map_err(|e| e.to_string())?;
            res.path = Some(path.clone());
            if !seen_paths.insert(path.clone()) {
                return Err(format!("{path} appears more than once in this import"));
            }
            if let Some(Some(e)) = pre.get(i) {
                return Err(e.clone());
            }
            if f.content.trim().is_empty() {
                return Err("file is empty".into());
            }
            // the same outcome the execution produces: nothing is ever written at or
            // through a symbolic link or submodule in the repository
            if let Some(what) = snap.blocked.get(&path) {
                res.status = "conflict".into();
                res.error = Some(format!(
                    "{path} exists in the repository as {what}, not as a recipe file; an import never replaces it: import under another name"
                ));
                return Ok(());
            }
            if let Some((dir, what)) = blocking_parent(&snap.blocked, &path) {
                return Err(format!("{path} lies inside {dir}, which is {what} in the repository; nothing is written through it: import under another name"));
            }
            let content = ensure_newline(f.content.replace("\r\n", "\n"));
            let declared = identity::declared_id(&content);
            if let DeclaredId::Invalid(why) = &declared {
                return Err(format!("the `id` key cannot be used as a recipe id ({why}); fix it, or remove the line to import the file as a new recipe with a new id"));
            }
            if let Some(existing) = snap.files.get(&path) {
                let same = existing.text.as_deref().is_some_and(|old| {
                    old == content
                        || (declared == DeclaredId::Absent
                            && matches!(identity::declared_id(old), DeclaredId::Valid(u)
                                if identity::without_id(old) == content
                                    || identity::assign_text(&content, &u, true, false).is_ok_and(|(t, _)| t == old)))
                });
                res.id = Some(recipe_id_of(&path, existing.text.as_deref()));
                if same {
                    res.status = "unchanged".into();
                    return Ok(());
                }
                res.status = "conflict".into();
                res.error = Some(format!(
                    "a different recipe already exists at {path} (revision {}); an import never overwrites a recipe: update it instead, or import under another name",
                    existing.sha
                ));
                return Ok(());
            }
            let key = db::content_hash(&identity::without_id(&content));
            if let Some(other) = keys.get(&key) {
                res.status = "duplicate".into();
                res.id = Some(recipe_id_of(other, snap.files.get(other).and_then(|f| f.text.as_deref())));
                res.error = Some(format!("identical content already exists as {other}"));
                return Ok(());
            }
            if !seen_keys.insert(key) {
                res.status = "duplicate".into();
                res.error = Some("identical content appears earlier in this import".into());
                return Ok(());
            }
            let (id, content) = match declared {
                DeclaredId::Valid(id) => {
                    res.id = Some(id);
                    if let Some(other) = ids.get(&id) {
                        res.status = "conflict".into();
                        res.error = Some(format!(
                            "recipe id {id} is already used by {other}; an imported file keeps its `id` only while no other recipe uses it. \
                             Remove the `id` line to import it as a new recipe with a new id"
                        ));
                        return Ok(());
                    }
                    (id, content)
                }
                _ => {
                    let id = identity::fresh_id(&taken);
                    let (text, _) = identity::assign_text(&content, &id, true, false)
                        .map_err(|why| format!("cannot give the imported recipe its id: {why}"))?;
                    generated = true;
                    res.id = Some(id);
                    (id, text)
                }
            };
            ensure_safe_import_path(&path)?;
            // the same pre-commit check single-recipe create runs, on the final text
            if let Some(why) = super::write::indexable_problem(&content, cfg.security.index_max_file_bytes) {
                return Err(format!("{why}; the file was not imported"));
            }
            ids.insert(id, path.clone());
            taken.insert(id);
            let parsed = cooklang::parse(&content);
            let title = parsed.derive(&path).title.unwrap_or_else(|| stem(&path).to_string());
            res.status = "created".into();
            c.targets.push(Planned {
                path: path.clone(),
                id: Some(id),
                revision: None,
                action: "create",
                occurrences: 1,
                summary: format!("create {}", super::commit_text(&title)),
                content: PlannedContent::Text(content),
            });
            Ok(())
        })();
        if let Err(e) = outcome {
            res.status = "error".into();
            res.error = Some(e);
        }
        if generated && res.status == "created" {
            if let Some(p) = &res.path {
                c.generated_ids.insert(p.clone());
            }
        }
        results.push(res);
    }
    results.extend(notes.iter().cloned());
    c.files = Some(results);
}

impl AppService {
    /// A replayed import: the ids the server drew are in the commit, not in a recomputation.
    /// The files are listed and read in one go (one `ls-tree`, one `cat-file --batch`); a
    /// file that cannot be read as a recipe (absent, not a regular file, too large, not
    /// UTF-8) keeps the recomputed id, as before.
    async fn read_back_generated_ids(&self, repo: &LockedRepo<'_>, commit: &str, c: &mut Computed) {
        if c.generated_ids.is_empty() {
            return;
        }
        let max = self.cfg.security.index_max_file_bytes;
        let entries = match repo.ls_tree_entries(commit).await {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(error = %e, "cannot list the replayed commit to read back generated ids");
                return;
            }
        };
        let wanted: Vec<(String, String)> = c
            .generated_ids
            .iter()
            .filter_map(|p| entries.get(p).filter(|e| e.is_regular_file() && e.size.is_none_or(|n| n <= max)).map(|e| (p.clone(), e.sha.clone())))
            .collect();
        let mut shas: Vec<String> = wanted.iter().map(|(_, s)| s.clone()).collect();
        shas.sort();
        shas.dedup();
        let blobs = match read_blobs(repo.dir(), &shas).await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the replayed commit to read back generated ids");
                return;
            }
        };
        for (p, sha) in wanted {
            let Some(text) = blobs.get(&sha).and_then(|b| std::str::from_utf8(b).ok()) else { continue };
            let id = identity::effective_id(&p, text).0;
            for t in c.targets.iter_mut().filter(|t| t.path == p) {
                t.id = Some(id);
            }
            for f in c.files.iter_mut().flatten().filter(|f| f.path.as_deref() == Some(p.as_str())) {
                f.id = Some(id);
            }
            for i in c.backup.iter_mut().flat_map(|b| b.items.iter_mut()).filter(|i| i.path.as_deref() == Some(p.as_str())) {
                i.id = Some(id);
            }
        }
    }

    // ----- preview and execution ------------------------------------------------------

    /// Database-only definitions from before the definitions file, as (kind, name), or
    /// `None` when the database cannot be read. Empty once the file is projected.
    async fn legacy_definitions(&self) -> Option<Vec<(String, String)>> {
        let res: AppResult<Vec<(String, String)>> = async {
            if db::get_state(&self.pool, taxonomy::STATE_SOURCE).await?.as_deref() == Some("file") {
                return Ok(vec![]);
            }
            db::declared_tags(&self.pool).await
        }
        .await;
        res.map_err(|e| tracing::warn!(error = %e, "cannot read database-only definitions")).ok()
    }

    /// Refuse label operations that would lose a database-only definition: creating the
    /// definitions file while such definitions exist, or touching one of them, before
    /// `export-taxonomy` has moved them into the file.
    fn check_legacy(&self, spec: &BulkSpec, c: &Computed, legacy: &Option<Vec<(String, String)>>) -> AppResult<()> {
        // setting the tag groups names no label, so only "would create the file" applies to it
        let (kind, sources, target, create): (&str, &[String], Option<&str>, bool) = match &spec.kind {
            BulkKind::Labels { kind, sources, target, create, .. } => (kind, sources, target.as_deref(), *create),
            BulkKind::Groups { .. } | BulkKind::Backup(_) => ("", &[], None, false),
            _ => return Ok(()),
        };
        let defs = match &c.defs {
            Some(FileState::Valid { defs, .. }) => defs.clone(),
            _ => Definitions::default(),
        };
        let file_absent = matches!(c.defs, Some(FileState::Absent));
        let creates_file = file_absent && c.definitions_changed();
        let Some(legacy) = legacy else {
            if creates_file {
                return Err(AppError::Unavailable(
                    "cannot check the database for definitions that must be exported before the definitions file is created; try again shortly".into(),
                ));
            }
            return Ok(());
        };
        let pending: Vec<&(String, String)> = legacy.iter().filter(|(k, n)| !defs.contains(k, n)).collect();
        if pending.is_empty() {
            return Ok(());
        }
        let mut names: Vec<&str> = sources.iter().map(String::as_str).collect();
        if create {
            names.extend(target);
        }
        let touches = pending.iter().any(|(k, n)| k == kind && names.iter().any(|s| norm(s) == norm(n)));
        if creates_file || touches {
            return Err(AppError::stale(
                format!(
                    "{} tag/category definition(s) still exist only in the database ({}); run `simmer export-taxonomy` \
                     (or POST /api/taxonomy/export) first, so that they are moved into {DEFINITIONS_PATH} instead of being lost",
                    pending.len(),
                    pending.iter().map(|(k, n)| format!("{k} {n:?}")).collect::<Vec<_>>().join(", ")
                ),
                ConflictDetails { reason: "taxonomy_migration_required".into(), path: Some(DEFINITIONS_PATH.into()), ..Default::default() },
            ));
        }
        Ok(())
    }

    fn not_found(&self, spec: &BulkSpec) -> AppError {
        match &spec.kind {
            BulkKind::Labels { kind, sources, .. } => AppError::NotFound(format!("{kind} {} not found", sources.join(", "))),
            BulkKind::Ingredients { sources, .. } => AppError::NotFound(format!("no recipe uses {}", sources.join(", "))),
            _ => AppError::NotFound("nothing to do".into()),
        }
    }

    fn edit_errors(&self, c: &Computed) -> AppResult<()> {
        if c.errors.is_empty() {
            return Ok(());
        }
        Err(AppError::BadRequest(format!(
            "{} file(s) would have to change but cannot be edited safely, so nothing was changed: {}",
            c.errors.len(),
            c.errors.join("; ")
        )))
    }

    /// Preview or execute `spec`.
    pub(super) async fn run_bulk(&self, spec: BulkSpec, opts: BulkOptions) -> AppResult<BulkRun> {
        if opts.preview {
            return self.preview_bulk(&spec).await.map(BulkRun::Preview);
        }
        self.execute_bulk(spec, opts).await.map(BulkRun::Done)
    }

    async fn preview_bulk(&self, spec: &BulkSpec) -> AppResult<BulkPreview> {
        let c = self.preview_computed(spec).await?;
        let detail = match &spec.kind {
            BulkKind::Define { defs } => Some(json!({ "definitions": defs })),
            BulkKind::Groups { groups } => Some(json!({ "tag_groups": groups })),
            BulkKind::Remove { .. } => c.remove.as_ref().and_then(|d| serde_json::to_value(d).ok()),
            _ => None,
        };
        Ok(c.preview(spec, detail))
    }

    /// The operation computed at the fetched remote head, with the checks of a preview.
    pub(super) async fn preview_computed(&self, spec: &BulkSpec) -> AppResult<Computed> {
        let legacy = self.legacy_definitions().await;
        let repo = self.git.lock().await?;
        self.prepare_clone(&repo, None).await?;
        let base = repo.remote_head().await?;
        let c = if matches!(spec.kind, BulkKind::Remove { .. }) {
            // its picture check needs the lock
            let c = self.compute(&repo, &base, spec).await?;
            drop(repo);
            c
        } else {
            // `base` names a commit, whose objects never change: the reading, parsing and
            // matching need no lock, so writers are not held up by a preview
            let base = repo.resolve_commit(&base).await?;
            drop(repo);
            let reader = self.git.history_reader();
            reader.note_commit(&base);
            self.compute_in(&GitSrc::Free(&reader), &base, spec).await?
        };
        self.edit_errors(&c)?;
        self.check_legacy(spec, &c, &legacy)?;
        if !c.found {
            return Err(self.not_found(spec));
        }
        Ok(c)
    }

    async fn execute_bulk(&self, spec: BulkSpec, opts: BulkOptions) -> AppResult<Executed> {
        let op_id = match &opts.idempotency_key {
            Some(k) => {
                super::validate_idempotency_key(k)?;
                k.clone()
            }
            None => format!("op-{}", Uuid::new_v4()),
        };
        let caller = self.caller.clone();
        let token = opts.preview_token.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(parse_token).transpose()?;
        let expected = super::normalize_revision(opts.expected_revision.as_deref());
        if expected.is_some() && !spec.file_only() {
            return Err(AppError::BadRequest(
                "expected_revision is only accepted for operations that change nothing but the definitions file; preview this operation and send its preview_token".into(),
            ));
        }
        if token.is_none() && expected.is_none() {
            if opts.latest {
                tracing::info!(caller = %caller.principal, operation = %spec.op_type, op_id = %op_id, "multi-file operation without a preview (in-process caller): applying to the latest state");
            } else if self.cfg.require_revision {
                let what = if spec.file_only() { "the definitions file revision (`expected_revision`, from the list response's `definitions.revision`) or " } else { "" };
                return Err(AppError::RevisionRequired(format!(
                    "{} changes several files: preview it first (send the same request with `preview: true`), check the files it lists, \
                     then send it again with {what}the returned `preview_token`; this protects against applying it to recipes you have not seen",
                    spec.op_type
                )));
            } else {
                tracing::warn!(
                    caller = %caller.principal,
                    operation = %spec.op_type,
                    op_id = %op_id,
                    "multi-file operation without a preview accepted because REQUIRE_REVISION=false; it applies to whatever the repository contains"
                );
            }
        }
        let hash = super::request_hash(
            &spec.op_type,
            "",
            &json!({ "params": spec.params, "preview_token": opts.preview_token.as_deref().map(str::trim), "expected_revision": expected }),
            None,
        );

        let legacy = self.legacy_definitions().await;
        let mut db_ok = true;
        let repo = self.git.lock().await?;
        let mut prepared = Some(self.prepare_clone(&repo, Some(&op_id)).await?);

        let mut attempt = 0;
        let (commit, computed) = loop {
            attempt += 1;
            let base = match prepared.take() {
                Some(b) => b,
                None => repo.remote_head().await?,
            };

            // replay resolution comes before any precondition; a server-made id (no key)
            // cannot be in Git before the first attempt
            let search_git = opts.idempotency_key.is_some() || attempt > 1;
            if let Some(rec) = self.find_operation_record(&repo, &op_id, &mut db_ok, search_git).await? {
                if rec.caller != caller.principal || rec.request_hash != hash {
                    return Err(AppError::IdempotencyMismatch {
                        message: format!("idempotency key {op_id:?} was already used for a different request; use a new key for a new request"),
                        operation_id: op_id,
                    });
                }
                if db_ok && !self.is_indexed(&rec.commit).await {
                    if let Err(e) = self.reindex_locked(&repo, false).await {
                        tracing::warn!(error = %e, "index catch-up before a replay failed");
                    }
                }
                // the operation was applied to the commit's parent: recompute there
                let mut computed = self.compute(&repo, &format!("{}^", rec.commit), &spec).await?;
                self.read_back_generated_ids(&repo, &rec.commit, &mut computed).await;
                drop(repo);
                let indexed = db_ok && self.is_indexed(&rec.commit).await;
                return Ok(Executed { op_id, changed: true, replayed: true, commit: Some(rec.commit), indexed, computed });
            }

            let current = self.compute(&repo, &base, &spec).await?;
            if let Some((tcommit, thash)) = &token {
                // The preview was made at the commit being applied to (the usual case): the
                // set at `tcommit` is `current` itself. `compute` is a function of the commit
                // (`current.rev` is `base` resolved, the full lower-case id `parse_token` also
                // gives), the request and the configuration only; what it draws at random (new
                // ids) is in neither the hash nor the diff. So the hash check below compares the
                // same value the second computation would give, and a commit is always its own
                // ancestor: nothing that was refused before passes now.
                let same_commit = *tcommit == current.rev;
                let known = same_commit || repo.is_ancestor(tcommit, &base).await.unwrap_or(false);
                if !known {
                    return Err(set_conflict(
                        "preview_stale",
                        format!("the preview was computed from commit {tcommit}, which is not in the repository's history any more; preview again"),
                        &op_id,
                        tcommit,
                        &base,
                        Map::new(),
                    ));
                }
                let recomputed;
                let previewed = if same_commit {
                    &current
                } else {
                    recomputed = self.compute(&repo, tcommit, &spec).await?;
                    &recomputed
                };
                if &previewed.hash(&spec) != thash {
                    return Err(AppError::BadRequest(
                        "the preview_token does not belong to this request (different operation, parameters or server version); preview this request and send its token".into(),
                    ));
                }
                let mut diff = diff_sets(&previewed, &current);
                if diff.is_empty() && previewed.basis != current.basis {
                    // an import: what a recipe matches changed, though the files to write did not
                    diff.insert("changed".into(), json!(basis_changes(&previewed, &current)));
                }
                if !diff.is_empty() {
                    let n = diff.values().map(|v| v.as_array().map_or(0, Vec::len)).sum::<usize>();
                    return Err(set_conflict(
                        "target_set_changed",
                        format!(
                            "the repository changed since the preview: {n} file(s) changed, joined or left the set this {} would change; nothing was applied. Preview again",
                            spec.op_type
                        ),
                        &op_id,
                        tcommit,
                        &base,
                        diff,
                    ));
                }
            }
            if let Some(exp) = &expected {
                let file = taxonomy::read_at(repo.dir(), &base).await?;
                if &file.revision() != exp {
                    return Err(AppError::stale(
                        format!(
                            "{DEFINITIONS_PATH} was changed after you loaded it (your revision {exp}, current {}); reload the list and try again",
                            file.revision()
                        ),
                        ConflictDetails {
                            reason: "revision_mismatch".into(),
                            path: Some(DEFINITIONS_PATH.into()),
                            expected_revision: Some(exp.clone()),
                            current_revision: file.blob(),
                            operation_id: Some(op_id.clone()),
                            ..Default::default()
                        },
                    ));
                }
            }
            self.edit_errors(&current)?;
            self.check_legacy(&spec, &current, &legacy)?;
            if !current.found && token.is_none() {
                return Err(self.not_found(&spec));
            }
            if current.targets.is_empty() {
                drop(repo);
                let indexed = db_ok && self.is_indexed(&base).await;
                return Ok(Executed { op_id, changed: false, replayed: false, commit: None, indexed, computed: current });
            }

            if let Err(e) = self.apply_targets(&repo, &current).await {
                let _ = repo.discard_to_remote().await;
                return Err(e);
            }
            let trailers = OpTrailers { op_id: op_id.clone(), caller: caller.principal.clone(), op_type: spec.op_type.clone(), request_hash: hash.clone() };
            let message = commit_message(&spec.subject, &current);
            let local = match repo.commit(&message, caller.uid.as_deref(), Some(&trailers)).await {
                Ok(Some(c)) => c,
                Ok(None) => {
                    drop(repo);
                    let indexed = db_ok && self.is_indexed(&base).await;
                    return Ok(Executed { op_id, changed: false, replayed: false, commit: None, indexed, computed: current });
                }
                Err(e) => {
                    let _ = repo.discard_to_remote().await;
                    return Err(e);
                }
            };
            match self.bulk_push(&repo, &local, &op_id).await? {
                Some(c) => break (c, current),
                None if attempt < MAX_PUSH_ATTEMPTS => {
                    tracing::info!(op_id = %op_id, attempt, "push rejected (remote advanced); recomputing the operation against the new remote head");
                }
                None => {
                    return Err(AppError::stale(
                        "the recipe repository kept changing while saving; nothing was saved, preview again and retry",
                        ConflictDetails { reason: "remote_busy".into(), operation_id: Some(op_id), ..Default::default() },
                    ));
                }
            }
        };

        // persisted: the push is confirmed
        let rec = OpRecord {
            op_id: op_id.clone(),
            caller: caller.principal.clone(),
            op_type: spec.op_type.clone(),
            request_hash: hash,
            commit: commit.clone(),
            committed_at: repo_commit_time(&repo, &commit).await,
            path: None,
            revision: None,
        };
        if db_ok {
            self.cache_operation(&rec, &mut db_ok).await;
        }
        // the lock is released before the index is written
        let indexed = db_ok && self.index_after_push_releasing(repo, &commit).await;
        Ok(Executed { op_id, changed: true, replayed: false, commit: Some(commit), indexed, computed })
    }

    /// Write every planned file into the work tree (nothing is committed here).
    async fn apply_targets(&self, repo: &LockedRepo<'_>, c: &Computed) -> AppResult<()> {
        for t in &c.targets {
            match &t.content {
                PlannedContent::Definitions(d) => taxonomy::write(repo.dir(), d).await?,
                // `write_file` and `write_picture` refuse a symbolic link anywhere on the path
                PlannedContent::Text(text) => {
                    repo.write_file(&t.path, text).await?;
                }
                PlannedContent::File(from) => {
                    let bytes = tokio::fs::read(from).await.map_err(|_| AppError::NotFound("the upload is gone (it expired or was discarded); upload the file again".into()))?;
                    repo.write_picture(&t.path, &bytes).await?;
                }
                PlannedContent::Remove => {
                    if t.path.ends_with(".cook") {
                        repo.remove_file(&t.path).await?;
                    } else {
                        repo.remove_picture(&t.path).await?;
                    }
                }
            }
        }
        Ok(())
    }
}

use super::OpRecord;

/// The nearest directory of `path` that is a blocked entry (symbolic link, submodule).
pub(super) fn blocking_parent<'a>(blocked: &'a BTreeMap<String, String>, path: &str) -> Option<(&'a str, &'a str)> {
    let mut end = 0;
    while let Some(i) = path[end..].find('/') {
        end += i;
        if let Some((k, v)) = blocked.get_key_value(&path[..end]) {
            return Some((k.as_str(), v.as_str()));
        }
        end += 1;
    }
    None
}

fn ensure_safe_import_path(path: &str) -> Result<(), String> {
    safe_rel_path(path).map(|_| ()).map_err(|e| e.to_string())
}

fn commit_message(subject: &str, c: &Computed) -> String {
    let mut m = format!("{subject}\n\n");
    const MAX_LINES: usize = 50;
    for t in c.targets.iter().take(MAX_LINES) {
        m.push_str(&format!("- {} ({})\n", super::commit_text(&t.path), super::commit_text(&t.summary)));
    }
    if c.targets.len() > MAX_LINES {
        m.push_str(&format!("- … and {} more\n", c.targets.len() - MAX_LINES));
    }
    // defence in depth: no control characters other than line breaks survive
    m.chars().map(|c| if c != '\n' && (c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) { ' ' } else { c }).collect()
}

fn parse_token(t: &str) -> AppResult<(String, String)> {
    let bad = || AppError::BadRequest("malformed preview_token; send the `preview_token` of a preview unchanged".into());
    let mut it = t.split('.');
    let (v, commit, hash) = (it.next().ok_or_else(bad)?, it.next().ok_or_else(bad)?, it.next().ok_or_else(bad)?);
    if v != TOKEN_VERSION || it.next().is_some() {
        return Err(bad());
    }
    let hexy = |s: &str, n: usize| s.len() == n && s.chars().all(|c| c.is_ascii_hexdigit());
    if !(hexy(commit, 40) || hexy(commit, 64)) || !hexy(hash, 32) {
        return Err(bad());
    }
    Ok((commit.to_ascii_lowercase(), hash.to_ascii_lowercase()))
}

/// Differences between the previewed set and the current one: `changed` (same file, other
/// revision), `appeared` (now in the set), `disappeared` (no longer in the set). Empty when
/// the sets are identical.
fn diff_sets(previewed: &Computed, current: &Computed) -> Map<String, Value> {
    let old: BTreeMap<&str, &Planned> = previewed.targets.iter().map(|t| (t.path.as_str(), t)).collect();
    let new: BTreeMap<&str, &Planned> = current.targets.iter().map(|t| (t.path.as_str(), t)).collect();
    let (mut changed, mut appeared, mut disappeared) = (vec![], vec![], vec![]);
    for (p, o) in &old {
        match new.get(p) {
            Some(n) if n.revision != o.revision => {
                changed.push(json!({ "path": p, "id": n.id, "expected_revision": o.revision, "current_revision": n.revision }))
            }
            Some(_) => {}
            None => disappeared.push(json!({ "path": p, "id": o.id, "expected_revision": o.revision })),
        }
    }
    for (p, n) in &new {
        if !old.contains_key(p) {
            appeared.push(json!({ "path": p, "id": n.id, "revision": n.revision, "summary": n.summary }));
        }
    }
    let mut m = Map::new();
    if changed.is_empty() && appeared.is_empty() && disappeared.is_empty() {
        return m;
    }
    m.insert("changed".into(), Value::Array(changed));
    m.insert("appeared".into(), Value::Array(appeared));
    m.insert("disappeared".into(), Value::Array(disappeared));
    m
}

/// For an import whose targets did not change: the uploaded recipes that match something
/// else now than in the preview.
fn basis_changes(previewed: &Computed, current: &Computed) -> Vec<Value> {
    let (old, new) = (previewed.basis.clone().unwrap_or_default(), current.basis.clone().unwrap_or_default());
    let mut out: Vec<Value> = new.iter().filter(|n| !old.contains(n)).map(|n| json!({ "path": null, "now": n })).collect();
    if out.is_empty() {
        out.push(json!({ "path": null }));
    }
    out
}

fn set_conflict(reason: &str, message: String, op_id: &str, preview_commit: &str, current_commit: &str, diff: Map<String, Value>) -> AppError {
    let mut d = Map::new();
    d.insert("reason".into(), json!(reason));
    d.insert("operation_id".into(), json!(op_id));
    d.insert("preview_commit".into(), json!(preview_commit));
    d.insert("current_commit".into(), json!(current_commit));
    for k in ["changed", "appeared", "disappeared"] {
        d.insert(k.into(), diff.get(k).cloned().unwrap_or_else(|| json!([])));
    }
    AppError::SetConflict { message, details: Box::new(d) }
}

// ----- removing recipes ---------------------------------------------------------------------

/// The title a recipe file shows (its front matter title, else its file name).
fn title_of(path: &str, text: Option<&str>) -> String {
    text.and_then(|t| cooklang::parse(t).derive(path).title).filter(|t| !t.trim().is_empty()).unwrap_or_else(|| stem(path).to_string())
}

/// Plan the removal of the recipes `refs` names: one target per recipe, one item per distinct
/// reference (an unknown or ambiguous one is an `error` item and removes nothing), and the
/// warnings about recipes that stay and point at one that goes. Returns the removed paths and
/// the picture references of the removed recipes (the candidates for removal).
fn compute_remove(c: &mut Computed, snap: &Snapshot, refs: &[String]) -> (HashSet<String>, HashSet<String>) {
    c.found = true;
    let mut detail = RemoveDetail::default();
    let mut removed: HashSet<String> = HashSet::new();
    let mut picture_refs: HashSet<String> = HashSet::new();
    let mut titles: HashMap<String, String> = HashMap::new();
    let mut declared: Option<Vec<(&str, DeclaredId)>> = None;
    let mut seen: HashSet<&str> = HashSet::new();
    for r in refs {
        let reference = r.trim();
        if !seen.insert(reference) {
            continue;
        }
        let mut item = RemoveItem { reference: reference.to_string(), status: "error".into(), path: None, id: None, title: None, error: None };
        match resolve_in_snapshot(snap, &mut declared, reference) {
            Ok(p) => {
                let f = &snap.files[&p];
                let title = title_of(&p, f.text.as_deref());
                item.status = "remove".into();
                item.id = Some(recipe_id_of(&p, f.text.as_deref()));
                item.title = Some(title.clone());
                item.path = Some(p.clone());
                if removed.insert(p.clone()) {
                    if let Some(t) = &f.text {
                        picture_refs.extend(crate::images::pictures_of_text(t).all());
                    }
                    titles.insert(p.clone(), title.clone());
                    c.targets.push(Planned {
                        id: item.id,
                        path: p,
                        revision: Some(f.sha.clone()),
                        action: "remove",
                        occurrences: 1,
                        summary: format!("remove {}", super::commit_text(&title)),
                        content: PlannedContent::Remove,
                    });
                }
            }
            Err(e) => item.error = Some(e.to_string()),
        }
        detail.recipes.push(item);
    }
    // recipes that stay and use a removed one as an ingredient, or are a variation of one
    let removed_ids: HashMap<Uuid, &str> = c.targets.iter().filter_map(|t| t.id.map(|id| (id, t.path.as_str()))).collect();
    for (p, f) in &snap.files {
        if removed.contains(p) {
            continue;
        }
        let Some(text) = f.text.as_deref() else { continue };
        let recipe = cooklang::parse(text);
        let mut targets: Vec<(String, &'static str)> = vec![];
        for section in &recipe.sections {
            for item in &section.items {
                let Item::Step { segments } = item else { continue };
                for seg in segments {
                    if let Segment::Ingredient { name, .. } = seg
                        && super::ref_check::is_recipe_reference(name)
                        && let Ok(t) = super::ref_check::reference_target(p, name)
                        && removed.contains(&t)
                        && !targets.iter().any(|(x, k)| x == &t && *k == "reference")
                    {
                        targets.push((t, "reference"));
                    }
                }
            }
        }
        if let Some(from) = crate::draft::adapted_from_id(&recipe.metadata, recipe_id_of(p, Some(text)))
            && let Some(t) = removed_ids.get(&from)
        {
            targets.push((t.to_string(), "variation"));
        }
        if targets.is_empty() {
            continue;
        }
        let title = recipe.derive(p).title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| stem(p).to_string());
        for (t, kind) in targets {
            detail.warnings.push(RemoveWarning {
                kind: kind.into(),
                path: p.clone(),
                title: title.clone(),
                target_title: titles.get(&t).cloned().unwrap_or_default(),
                target_path: t,
            });
        }
    }
    c.remove = Some(detail);
    (removed, picture_refs)
}

impl AppService {
    /// The picture files a remove takes with it, by the rule of a recipe save
    /// ([`AppService::stage_pictures`]): a picture a removed recipe referenced goes, with every
    /// thumbnail of the same picture, unless a `.cook` file that stays mentions its hash. When
    /// that cannot be checked (a recipe file too large to read, the search failed) every
    /// picture stays and the report says why.
    async fn compute_remove_pictures(&self, repo: &LockedRepo<'_>, rev: &str, c: &mut Computed, removed: &HashSet<String>, refs: &HashSet<String>) -> AppResult<()> {
        if refs.is_empty() {
            return Ok(());
        }
        let tree = repo.ls_tree_pictures(rev).await?;
        let in_tree = |p: &str| tree.get(p).is_some_and(|e| e.is_regular_file());
        let hashes: HashSet<String> = refs.iter().filter(|r| in_tree(r)).filter_map(|r| crate::images::PicturePath::parse(r)).map(|p| p.hash).collect();
        if hashes.is_empty() {
            return Ok(());
        }
        let others: Vec<(String, crate::git::TreeEntry)> = repo.ls_tree_entries(rev).await?.into_iter().filter(|(p, _)| !removed.contains(p)).collect();
        let mentioned = match self.hashes_mentioned(repo, rev, &others, None, hashes.clone()).await? {
            Ok(m) => m,
            Err(reason) => {
                if let Some(d) = c.remove.as_mut() {
                    d.pictures_kept_reason = Some(reason.to_string());
                }
                return Ok(());
            }
        };
        let mut pictures = vec![];
        for (p, e) in &tree {
            if e.is_regular_file() && crate::images::PicturePath::parse(p).is_some_and(|q| hashes.contains(&q.hash) && !mentioned.contains(&q.hash)) {
                pictures.push(p.clone());
                c.targets.push(Planned {
                    path: p.clone(),
                    id: None,
                    revision: Some(e.sha.clone()),
                    action: "remove",
                    occurrences: 1,
                    summary: "picture no remaining recipe uses".into(),
                    content: PlannedContent::Remove,
                });
            }
        }
        pictures.sort();
        if let Some(d) = c.remove.as_mut() {
            d.pictures = pictures;
        }
        Ok(())
    }

    /// Remove several recipes in one commit, with the picture files no remaining recipe uses.
    /// The multi-file contract of this module: preview, then execute with the preview token.
    pub async fn remove_recipes_opts(&self, req: RecipesRemove, opts: BulkOptions) -> AppResult<BulkResponse<RemoveReport>> {
        let mut refs: Vec<String> = req.recipes.iter().map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect();
        if refs.is_empty() {
            return Err(AppError::BadRequest("name at least one recipe to remove (`recipes`: ids, slugs or paths)".into()));
        }
        // canonical: the same recipes in another order are the same request
        refs.sort();
        refs.dedup();
        let spec = BulkSpec {
            op_type: "recipes_remove".into(),
            params: json!({ "recipes": refs }),
            // the body lists every file; a count here would include references that name nothing
            subject: "Remove recipes".into(),
            kind: BulkKind::Remove { refs },
        };
        Ok(match self.run_bulk(spec, opts).await? {
            BulkRun::Preview(mut p) => {
                // picture files are targets too, but not recipes
                p.changed_recipes = p.targets.iter().filter(|t| t.path.ends_with(".cook")).count();
                BulkResponse::Preview(p)
            }
            BulkRun::Done(d) => {
                let detail = d.computed.remove.clone().unwrap_or_default();
                BulkResponse::Done(RemoveReport {
                    op_type: "recipes_remove".into(),
                    operation_id: Some(d.op_id.clone()),
                    outcome: d.commit.as_ref().map(|_| if d.indexed { Outcome::SavedIndexed } else { Outcome::SavedIndexPending }),
                    commit: d.commit.clone(),
                    changed: d.changed,
                    replayed: d.replayed,
                    indexed: d.indexed,
                    removed: d.computed.targets.iter().filter(|t| t.path.ends_with(".cook")).count(),
                    detail,
                })
            }
        })
    }
}

// ----- label operations ---------------------------------------------------------------------

/// The labels of `kind` the index reads from this text (the parser's view).
fn indexed_labels(path: &str, text: &str, kind: &str) -> Vec<String> {
    let d = cooklang::parse(text).derive(path);
    if kind == "category" { d.categories } else { d.tags }
}

#[allow(clippy::too_many_arguments)]
fn compute_labels(
    c: &mut Computed,
    snap: &Snapshot,
    defs: &FileState,
    kind: &str,
    sources: &[String],
    target: Option<&str>,
    create: bool,
    assign: &[String],
) -> AppResult<()> {
    let key = label_key(kind);
    let plural = if kind == "category" { "categories" } else { "tags" };
    let current_defs = match defs {
        FileState::Valid { defs, .. } => defs.clone(),
        FileState::Absent => Definitions::default(),
        FileState::Invalid { error, .. } => {
            return Err(AppError::stale(
                format!("{DEFINITIONS_PATH} is invalid ({error}); fix it in the repository first (see docs/TAXONOMY.md); nothing was changed"),
                ConflictDetails { reason: "definitions_invalid".into(), path: Some(DEFINITIONS_PATH.into()), current_revision: defs.blob(), ..Default::default() },
            ));
        }
    };
    let new_defs = {
        let mut d = current_defs.clone();
        let list = d.list_mut(kind);
        if create {
            let name = target.unwrap_or_default();
            if list.iter().any(|x| norm(x) == norm(name)) {
                return Err(AppError::Conflict(format!("{kind} {name:?} already exists (it is defined in {DEFINITIONS_PATH})")));
            }
            list.push(name.to_string());
        } else {
            let src: Vec<String> = sources.iter().map(|s| norm(s)).collect();
            let pos = list.iter().position(|x| src.contains(&norm(x)));
            if let Some(pos) = pos {
                c.found = true;
                let mut kept: Vec<String> = vec![];
                for (i, x) in list.iter().enumerate() {
                    if i == pos {
                        if let Some(t) = target {
                            kept.push(t.to_string());
                        }
                    } else if !src.contains(&norm(x)) {
                        kept.push(x.clone());
                    }
                }
                // a target that was already defined elsewhere in the list keeps one entry
                let mut seen = HashSet::new();
                kept.retain(|x| seen.insert(norm(x)));
                *list = kept;
            }
            // a tag that is only a group member (not defined, used by no recipe) can still
            // be renamed, merged or deleted: the groups follow in the same commit
            if kind == "tag" && regroup(&mut d.tag_groups, sources, target) {
                c.found = true;
            }
        }
        d
    };
    if new_defs != current_defs {
        let summary = if create {
            format!("define {kind} {}", target.unwrap_or_default())
        } else {
            match target {
                Some(t) => format!("{plural}: {} → {t}", sources.join(", ")),
                None => format!("{plural}: remove definition of {}", sources.join(", ")),
            }
        };
        c.targets.push(Planned {
            path: DEFINITIONS_PATH.into(),
            id: None,
            revision: defs.blob(),
            action: "definitions",
            occurrences: 1,
            summary,
            content: PlannedContent::Definitions(new_defs),
        });
    }

    if create {
        c.found = true;
        let name = target.unwrap_or_default();
        let mut paths: Vec<String> = vec![];
        // the declared id of every file, read once for all the references that are ids
        let mut declared: Option<Vec<(&str, DeclaredId)>> = None;
        for r in assign {
            let p = resolve_in_snapshot(snap, &mut declared, r)?;
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        for p in paths {
            let f = &snap.files[&p];
            let text = f.text.as_deref().ok_or_else(|| AppError::BadRequest(format!("{p} is not valid UTF-8 and cannot be edited")))?;
            match me::add_list_value(text, &key, name) {
                Ok(new) if new != text => {
                    if !indexed_labels(&p, &new, kind).iter().any(|x| norm(x) == norm(name)) {
                        c.errors.push(format!("{p}: adding the {kind} did not produce a readable recipe"));
                        continue;
                    }
                    c.targets.push(Planned {
                        id: Some(recipe_id_of(&p, Some(text))),
                        path: p,
                        revision: Some(f.sha.clone()),
                        action: "modify",
                        occurrences: 1,
                        summary: format!("{plural}: + {name}"),
                        content: PlannedContent::Text(new),
                    });
                }
                Ok(_) => {}
                Err(e) => c.errors.push(format!("{p}: {e}")),
            }
        }
        return Ok(());
    }

    // rename / merge / delete: every recipe that carries a source, from Git
    let edit_sources: Vec<&String> = sources.iter().filter(|s| target != Some(s.as_str())).collect();
    let source_norms: HashSet<String> = sources.iter().map(|s| norm(s)).collect();
    for (p, f) in &snap.files {
        let Some(text) = f.text.as_deref() else { continue };
        let carried = match me::list(text, &key) {
            Ok(v) => v,
            Err(e) => {
                // the editor cannot read this file's metadata: only an error if the index
                // sees one of the sources there (it would otherwise be silently left behind)
                let seen = indexed_labels(p, text, kind);
                if seen.iter().any(|x| source_norms.contains(&norm(x))) {
                    c.found = true;
                    c.errors.push(format!("{p}: its {plural} cannot be edited safely: {e}"));
                }
                continue;
            }
        };
        if !carried.iter().any(|x| source_norms.contains(&norm(x))) {
            continue;
        }
        c.found = true;
        match edit_labels(p, text, kind, &key, &edit_sources, target) {
            Ok(Some((new, n))) => {
                let summary = match target {
                    Some(t) => format!("{plural}: {} → {t} ({n} occurrence{})", edit_sources.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "), if n == 1 { "" } else { "s" }),
                    None => format!("{plural}: removed {} ({n} occurrence{})", sources.join(", "), if n == 1 { "" } else { "s" }),
                };
                c.targets.push(Planned {
                    path: p.clone(),
                    id: Some(recipe_id_of(p, Some(text))),
                    revision: Some(f.sha.clone()),
                    action: "modify",
                    occurrences: n,
                    summary,
                    content: PlannedContent::Text(new),
                });
            }
            Ok(None) => {}
            Err(e) => c.errors.push(format!("{p}: {e}")),
        }
    }
    Ok(())
}

/// Keep tag group membership correct when tags are renamed, merged (`target`) or deleted
/// (no target). Returns whether any source is a group member.
///
/// * Rename: the new name takes the old one's place in its group.
/// * Merge: a target that is already in a group keeps that group and the sources leave
///   theirs. A target without a group takes the place of the first source (in `sources`
///   order) that has one; the other sources leave their groups.
/// * Delete: the sources leave their groups.
fn regroup(groups: &mut [TagGroup], sources: &[String], target: Option<&str>) -> bool {
    let src: Vec<String> = sources.iter().map(|s| norm(s)).collect();
    let is_member = |groups: &[TagGroup], n: &str| groups.iter().any(|g| g.tags.iter().any(|t| norm(t) == n));
    if !src.iter().any(|s| is_member(groups, s)) {
        return false;
    }
    let tkey = target.map(norm);
    // the one member that becomes the target: the target itself when it is grouped (also a
    // rename that only changes case), else the first grouped source
    let heir = match &tkey {
        Some(t) if is_member(groups, t) => Some(t.clone()),
        Some(_) => src.iter().find(|s| is_member(groups, s)).cloned(),
        None => None,
    };
    for g in groups.iter_mut() {
        let mut kept = vec![];
        for t in std::mem::take(&mut g.tags) {
            let n = norm(&t);
            if heir.as_deref() == Some(n.as_str()) {
                kept.push(target.unwrap_or(&t).to_string());
            } else if !src.contains(&n) {
                kept.push(t);
            }
        }
        g.tags = kept;
    }
    true
}

/// Rename (`target`) or remove every source in every matching key and style. Returns the new
/// text and the number of occurrences changed, `None` when nothing changes. Verified: no
/// source survives (in the editor's view and in the index's view), and the result parses.
fn edit_labels(path: &str, text: &str, kind: &str, key: &ListKey, sources: &[&String], target: Option<&str>) -> Result<Option<(String, usize)>, String> {
    let mut n = 0;
    for s in sources {
        n += me::count_list_value(text, key, s).map_err(|e| e.to_string())?;
    }
    let mut out = text.to_string();
    for s in sources {
        out = match target {
            Some(t) => me::rename_list_value(&out, key, s, t),
            None => me::remove_list_value(&out, key, s),
        }
        .map_err(|e| e.to_string())?;
    }
    if out == text {
        return Ok(None);
    }
    let after = me::list(&out, key).map_err(|e| e.to_string())?;
    let seen = indexed_labels(path, &out, kind);
    let present: HashSet<String> = after.iter().chain(seen.iter()).map(|x| norm(x)).collect();
    for s in sources {
        let case_only = target.is_some_and(|t| norm(t) == norm(s));
        if !case_only && present.contains(&norm(s)) {
            return Err(format!("{s:?} is still present after the edit; refusing to report a partial change"));
        }
    }
    if let Some(t) = target {
        if !seen.iter().any(|x| norm(x) == norm(t)) {
            return Err(format!("{t:?} is not present after the edit"));
        }
    }
    Ok(Some((out, n)))
}

/// Resolve a recipe reference against the snapshot (path, recipe id or unique slug).
/// `declared`: the declared id of every file of `snap`, filled when an id is first resolved.
fn resolve_in_snapshot<'a>(snap: &'a Snapshot, declared: &mut Option<Vec<(&'a str, DeclaredId)>>, reference: &str) -> AppResult<String> {
    let r = reference.trim();
    let not_found = || AppError::NotFound(format!("recipe {r} not found"));
    if r.ends_with(".cook") {
        let p = r.trim_start_matches('/');
        return if snap.files.contains_key(p) { Ok(p.to_string()) } else { Err(not_found()) };
    }
    if let Ok(id) = Uuid::parse_str(r) {
        let declared = declared
            .get_or_insert_with(|| snap.files.iter().map(|(p, f)| (p.as_str(), f.text.as_deref().map_or(DeclaredId::Absent, identity::declared_id))).collect());
        return match identity::resolve_among(declared.iter().map(|(p, d)| (*p, d)), &id) {
            identity::Resolution::Found(p) => Ok(p),
            identity::Resolution::Conflict(paths) => Err(db::id_conflict_error(&id, paths, None)),
            identity::Resolution::NotFound => Err(not_found()),
        };
    }
    let m: Vec<&String> = snap.files.keys().filter(|p| stem(p) == r).collect();
    match m.len() {
        0 => Err(not_found()),
        1 => Ok(m[0].clone()),
        _ => Err(AppError::BadRequest(format!(
            "{r:?} matches more than one recipe ({}); use the recipe's path or id",
            m.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
        ))),
    }
}

fn compute_define(c: &mut Computed, defs: &FileState, wanted: &Definitions) -> AppResult<()> {
    let current = match defs {
        FileState::Valid { defs, .. } => defs.clone(),
        FileState::Absent => Definitions::default(),
        FileState::Invalid { error, .. } => {
            return Err(AppError::stale(
                format!("{DEFINITIONS_PATH} is invalid ({error}); fix it in the repository first (see docs/TAXONOMY.md); nothing was changed"),
                ConflictDetails { reason: "definitions_invalid".into(), path: Some(DEFINITIONS_PATH.into()), current_revision: defs.blob(), ..Default::default() },
            ));
        }
    };
    c.found = true;
    let mut new = current.clone();
    let mut added = 0;
    for kind in ["tag", "category"] {
        for n in wanted.list(kind) {
            if !new.contains(kind, n) {
                new.list_mut(kind).push(n.clone());
                added += 1;
            }
        }
    }
    if new != current {
        c.targets.push(Planned {
            path: DEFINITIONS_PATH.into(),
            id: None,
            revision: defs.blob(),
            action: "definitions",
            occurrences: added,
            summary: format!("define {added} database-only tag/category definition(s)"),
            content: PlannedContent::Definitions(new),
        });
    }
    Ok(())
}

/// Replace the whole tag group list. Tags, categories and everything else in the file stay.
fn compute_groups(c: &mut Computed, defs: &FileState, wanted: &[TagGroup]) -> AppResult<()> {
    let current = match defs {
        FileState::Valid { defs, .. } => defs.clone(),
        FileState::Absent => Definitions::default(),
        FileState::Invalid { error, .. } => {
            return Err(AppError::stale(
                format!("{DEFINITIONS_PATH} is invalid ({error}); fix it in the repository first (see docs/TAXONOMY.md); nothing was changed"),
                ConflictDetails { reason: "definitions_invalid".into(), path: Some(DEFINITIONS_PATH.into()), current_revision: defs.blob(), ..Default::default() },
            ));
        }
    };
    c.found = true;
    let mut new = current.clone();
    new.tag_groups = wanted.to_vec();
    if new != current {
        let members: usize = wanted.iter().map(|g| g.tags.len()).sum();
        c.targets.push(Planned {
            path: DEFINITIONS_PATH.into(),
            id: None,
            revision: defs.blob(),
            action: "definitions",
            occurrences: wanted.len(),
            summary: format!("tag groups: {} group(s), {members} tag(s)", wanted.len()),
            content: PlannedContent::Definitions(new),
        });
    }
    Ok(())
}

// ----- ingredient operations ------------------------------------------------------------------

fn compute_ingredients(c: &mut Computed, snap: &Snapshot, sources: &[String], target: &str) {
    for (p, f) in &snap.files {
        let Some(text) = f.text.as_deref() else { continue };
        match rename_ingredient_tokens(text, sources, target) {
            Ok(None) => {}
            Ok(Some((new, n, _))) => {
                c.found = true;
                if n == 0 {
                    continue;
                }
                c.targets.push(Planned {
                    path: p.clone(),
                    id: Some(recipe_id_of(p, Some(text))),
                    revision: Some(f.sha.clone()),
                    action: "modify",
                    occurrences: n,
                    summary: format!("ingredient {} → {target} ({n} occurrence{})", sources.join(", "), if n == 1 { "" } else { "s" }),
                    content: PlannedContent::Text(new),
                });
            }
            Err(e) => {
                c.found = true;
                c.errors.push(format!("{p}: {e}"));
            }
        }
    }
}

fn simple_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Rename every ingredient token (`@name`, `@name{…}`, `@&name{…}` references and other
/// modifiers) whose name equals one of `sources` (trimmed, case-insensitive, the index's
/// rule) to `to`. Only the name inside each token changes: quantity, unit, note, modifiers and
/// the spacing inside braces stay byte for byte, as does all text outside tokens (prose that
/// merely contains the name, comments, metadata). A bare `@name` gets `{}` when the new name
/// is not a single word. Returns `None` when no token uses a source, otherwise the new text,
/// the number of tokens changed (0 when every match is already spelled exactly `to`), and the
/// number of tokens matched.
pub fn rename_ingredient_tokens(src: &str, sources: &[String], to: &str) -> Result<Option<(String, usize, usize)>, String> {
    let recipe = cooklang::parse(src);
    let keys: Vec<String> = sources.iter().map(|s| norm(s)).collect();
    let mut edits: Vec<(usize, usize, String)> = vec![];
    let mut matched = 0;
    for section in &recipe.sections {
        for item in &section.items {
            let Item::Step { segments } = item else { continue };
            for seg in segments {
                let Segment::Ingredient { name, modifiers, braced, span: Some((s, e)), .. } = seg else { continue };
                if !keys.contains(&norm(name)) {
                    continue;
                }
                matched += 1;
                if name == to {
                    continue;
                }
                let tok = src.get(*s..*e).ok_or("token span out of range")?;
                let start = 1 + modifiers.len();
                let region_end = if *braced { tok.find('{').ok_or("braced token without `{`")? } else { tok.len() };
                let region = tok.get(start..region_end).ok_or("unexpected token layout")?;
                let lead = region.len() - region.trim_start().len();
                let name_start = start + lead;
                let name_end = start + region.trim_end().len();
                if tok.get(name_start..name_end).map(norm) != Some(norm(name)) {
                    return Err(format!("cannot locate the ingredient name in {tok:?}"));
                }
                let braces = if !*braced && !simple_word(to) { "{}" } else { "" };
                edits.push((s + name_start, s + name_end, format!("{to}{braces}")));
            }
        }
    }
    if matched == 0 {
        return Ok(None);
    }
    let n = edits.len();
    edits.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = src.to_string();
    for (a, b, rep) in edits {
        out.replace_range(a..b, &rep);
    }
    if n > 0 {
        let after = cooklang::parse(&out);
        let names: Vec<String> = after
            .sections
            .iter()
            .flat_map(|s| s.items.iter())
            .filter_map(|i| if let Item::Step { segments } = i { Some(segments) } else { None })
            .flatten()
            .filter_map(|s| if let Segment::Ingredient { name, .. } = s { Some(name.clone()) } else { None })
            .collect();
        let target_key = norm(to);
        if names.iter().any(|x| keys.contains(&norm(x)) && norm(x) != target_key) {
            return Err("an ingredient to rename is still present after the edit; refusing to report a partial change".into());
        }
        if names.iter().filter(|x| norm(x) == target_key).count() < matched {
            return Err("the renamed ingredient tokens did not parse back as the new name".into());
        }
    }
    Ok(Some((out, n, matched)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(src: &str, from: &str, to: &str) -> Option<(String, usize)> {
        rename_ingredient_tokens(src, &[from.to_string()], to).unwrap().map(|(t, n, _)| (t, n))
    }

    #[test]
    fn ingredient_rename_touches_only_the_name() {
        let src = "Mix @flour{ 100 % g }( sifted ) and @&flour{} with @Flour.\nThe flour mill is near @flourish{}.\n-- @flour in a comment\n";
        let (out, n) = r(src, "flour", "spelt flour").unwrap();
        assert_eq!(n, 3);
        assert_eq!(
            out,
            "Mix @spelt flour{ 100 % g }( sifted ) and @&spelt flour{} with @spelt flour{}.\nThe flour mill is near @flourish{}.\n-- @flour in a comment\n"
        );
        assert!(r("Add @salt.\n", "pepper", "x").is_none());
        let (out, _) = r("Add @olive oil{1%tbsp}.\n", "Olive Oil", "oil").unwrap();
        assert_eq!(out, "Add @oil{1%tbsp}.\n");
    }

    fn groups(spec: &[(&str, &[&str])]) -> Vec<TagGroup> {
        spec.iter().map(|(n, t)| TagGroup { name: n.to_string(), tags: t.iter().map(|x| x.to_string()).collect() }).collect()
    }

    fn regrouped(sources: &[&str], target: Option<&str>) -> (bool, Vec<TagGroup>) {
        let mut g = groups(&[("Cuisine", &["american", "italian", "thai"]), ("Diet", &["vegan", "veggie"])]);
        let s: Vec<String> = sources.iter().map(|x| x.to_string()).collect();
        let hit = regroup(&mut g, &s, target);
        (hit, g)
    }

    #[test]
    fn groups_follow_rename_merge_and_delete() {
        // rename keeps the position, also when only the case changes
        assert_eq!(regrouped(&["Italian"], Some("italiano")).1, groups(&[("Cuisine", &["american", "italiano", "thai"]), ("Diet", &["vegan", "veggie"])]));
        assert_eq!(regrouped(&["italian"], Some("Italian")).1[0].tags, ["american", "Italian", "thai"]);
        // merge into a grouped target: it keeps its own group, the sources leave theirs
        assert_eq!(regrouped(&["veggie", "thai"], Some("american")).1, groups(&[("Cuisine", &["american", "italian"]), ("Diet", &["vegan"])]));
        // merge into an ungrouped target: it takes the place of the first grouped source
        assert_eq!(regrouped(&["nowhere", "veggie", "thai"], Some("plants")).1, groups(&[("Cuisine", &["american", "italian"]), ("Diet", &["vegan", "plants"])]));
        // delete removes the member
        assert_eq!(regrouped(&["vegan"], None).1[1].tags, ["veggie"]);
        // nothing grouped is touched: unchanged, and reported as such
        let (hit, g) = regrouped(&["quick"], Some("fast"));
        assert!(!hit);
        assert_eq!(g, regrouped(&[], None).1);
        assert!(taxonomy::check_groups(&regrouped(&["veggie", "thai"], Some("american")).1).is_ok());
    }

}
