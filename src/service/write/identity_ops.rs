//! Stable recipe ids on the write path:
//!
//! * new recipes get a random UUID v4 in their front matter ([`with_new_recipe_id`]), checked
//!   unused against Git ([`AppService::ensure_id_unused`]);
//! * normalisation writes the current path-derived id into one file
//!   ([`AppService::normalize_recipe_id`]) or into every file in one commit
//!   ([`AppService::assign_ids`], the one-time migration; also the CLI `assign-ids`);
//! * repair gives one file a fresh random id ([`AppService::assign_new_recipe_id`]).
//!
//! All three rewrites run the standard flow of the write path: repository lock, fetch and
//! leftover classification, replay resolution by operation id before any precondition,
//! preconditions against the fetched remote head, commit with operation trailers,
//! fast-forward push with bounded re-check after a rejection, outcome classification,
//! indexing ("saved, indexing pending" when that fails). Synchronisation never calls them.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::json;
use uuid::Uuid;

use super::{check_expected, commit_text, outcome_of, repo_commit_time, request_hash, stem, validate_idempotency_key, OpRecord, Pushed, MAX_PUSH_ATTEMPTS};
use crate::cooklang;
use crate::db;
use crate::error::{AppError, AppResult, ConflictDetails};
use crate::git::{LockedRepo, OpTrailers};
use crate::identity::{self, NormaliseAction};
use crate::metadata_edit as me;
use crate::models::*;
use crate::service::AppService;

/// `source` (a new recipe built from the client's input) with a fresh random id written into
/// its front matter. A file that keeps its metadata only in `>>` lines is first converted
/// to front matter, because the id can only live there (the server is creating this file,
/// so converting the submitted text is part of creating it).
pub(super) fn with_new_recipe_id(source: &str) -> AppResult<(String, Uuid)> {
    let id = Uuid::new_v4();
    let (text, _) = identity::assign_text(source, &id, true, false)
        .map_err(|why| AppError::BadRequest(format!("cannot give the new recipe its id: {why}")))?;
    Ok((text, id))
}

/// A create refused because the submitted text or metadata carries an `id`: say why, and
/// that "Save as new" gets a new id. Any other error is returned unchanged.
pub(super) fn explain_client_id(input: &RecipeInput, e: AppError) -> AppError {
    let in_text = |t: &Option<String>| t.as_deref().is_some_and(|t| !me::entry_line_spans(t, &[me::ID_KEY]).is_empty());
    let in_meta = input.metadata.keys().any(|k| me::is_reserved(k));
    if in_text(&input.cook) || in_text(&input.body) || in_meta {
        return AppError::BadRequest(
            "a new recipe may not carry an `id`: the server gives every new recipe a new random id (\"Save as new\" creates a new \
             recipe, so it gets a new id too). Remove the `id` line from the text and save again"
                .into(),
        );
    }
    e
}

/// The id of the file at `path` as of `rev` (as of `rev^` when the commit deleted it):
/// its persistent id, or its path-derived id. Lock-free read of Git objects.
pub(super) async fn file_id_at(dir: &Path, rev: &str, path: &str, deleted: bool) -> Uuid {
    let at = if deleted { format!("{rev}^") } else { rev.to_string() };
    match crate::service::git_output(dir, &["cat-file", "blob", &format!("{at}:{path}")]).await {
        Ok((true, bytes)) => identity::effective_id(path, &String::from_utf8_lossy(&bytes)).0,
        _ => db::recipe_id(path),
    }
}

/// What one rewrite does.
enum Rewrite {
    Normalize { reference: String },
    Repair { reference: String },
    All,
}

/// The work-tree edits of one attempt, and the per-file report.
struct Planned {
    writes: Vec<(String, String)>,
    files: Vec<IdChange>,
    subject: String,
}

impl AppService {
    /// Create's precondition: no file at `base` carries `id` (persistent ids, from Git). A
    /// random UUID v4 never equals a path-derived (v5) id, so those need no check.
    pub(super) async fn ensure_id_unused(&self, repo: &LockedRepo<'_>, base: &str, id: &Uuid, op_id: &str) -> AppResult<()> {
        let tree = repo.ls_tree_cook(base).await?;
        let holders = crate::service::ids::persistent_claimants_at(repo.dir(), base, &tree, id).await?;
        if holders.is_empty() {
            return Ok(());
        }
        Err(AppError::stale(
            format!("the new recipe's id {id} is already used by {}; nothing was saved, try again", holders.join(", ")),
            ConflictDetails { reason: "id_conflict".into(), paths: holders, operation_id: Some(op_id.to_string()), ..Default::default() },
        ))
    }

    /// Normalise one recipe: write its current path-derived id into its front matter (a
    /// random id when another file already holds that one). A recipe that already has a
    /// persistent id is left alone. Refused (400) when the file cannot be changed safely.
    pub async fn normalize_recipe_id(&self, reference: &str, req: IdWriteRequest, opts: WriteOptions) -> AppResult<IdAssignReport> {
        let expected = super::normalize_revision(req.expected_revision.as_deref().or(opts.expected_revision.as_deref()));
        let rw = Rewrite::Normalize { reference: reference.trim().to_string() };
        self.run_rewrite(rw, "id_normalize", expected, req.convert_meta_lines, opts.idempotency_key, false).await
    }

    /// Repair: give the recipe at `reference` (normally a path: an id that several files
    /// carry cannot address one of them) a fresh random id, replacing any id it has.
    pub async fn assign_new_recipe_id(&self, reference: &str, req: IdWriteRequest, opts: WriteOptions) -> AppResult<IdAssignReport> {
        let expected = super::normalize_revision(req.expected_revision.as_deref().or(opts.expected_revision.as_deref()));
        let rw = Rewrite::Repair { reference: reference.trim().to_string() };
        self.run_rewrite(rw, "id_repair", expected, req.convert_meta_lines, opts.idempotency_key, false).await
    }

    /// The one-time migration: normalise every recipe without a persistent id, in one commit.
    /// `dry_run` lists what would happen and writes nothing.
    pub async fn assign_ids(&self, req: AssignIdsRequest, idempotency_key: Option<String>) -> AppResult<IdAssignReport> {
        self.run_rewrite(Rewrite::All, "id_assign_all", None, req.convert_meta_lines, idempotency_key, req.dry_run).await
    }

    async fn run_rewrite(
        &self,
        rw: Rewrite,
        op_type: &'static str,
        expected: Option<String>,
        convert: bool,
        key: Option<String>,
        dry_run: bool,
    ) -> AppResult<IdAssignReport> {
        let key_supplied = key.is_some();
        let op_id = match key {
            Some(k) => {
                validate_idempotency_key(&k)?;
                k
            }
            None => format!("op-{}", Uuid::new_v4()),
        };
        let caller = self.caller.clone();
        let target = match &rw {
            Rewrite::Normalize { reference } | Rewrite::Repair { reference } => reference.clone(),
            Rewrite::All => "*".to_string(),
        };
        let hash = request_hash(op_type, &target, &json!({ "convert_meta_lines": convert }), expected.as_deref());
        let mut report = IdAssignReport {
            dry_run,
            operation_id: None,
            outcome: None,
            commit: None,
            replayed: false,
            assigned: 0,
            random: 0,
            already_persistent: 0,
            skipped: 0,
            files: vec![],
        };

        let mut db_ok = true;
        let repo = self.git.lock().await?;
        let mut prepared = Some(self.prepare_clone(&repo, Some(&op_id)).await?);
        let mut attempt = 0;
        let (commit, planned) = loop {
            attempt += 1;
            let base = match prepared.take() {
                Some(b) => b,
                None => repo.remote_head().await?,
            };
            // a server-made id cannot be in Git before the first attempt
            if !dry_run && let Some(rec) = self.find_operation_record(&repo, &op_id, &mut db_ok, key_supplied || attempt > 1).await? {
                drop(repo);
                if rec.caller != caller.principal || rec.request_hash != hash {
                    return Err(AppError::IdempotencyMismatch {
                        message: format!("idempotency key {:?} was already used for a different request; use a new key for a new request", rec.op_id),
                        operation_id: rec.op_id,
                    });
                }
                let indexed = db_ok && self.is_indexed(&rec.commit).await;
                report.operation_id = Some(rec.op_id);
                report.commit = Some(rec.commit);
                report.outcome = Some(outcome_of(indexed));
                report.replayed = true;
                return Ok(report);
            }
            let planned = match self.plan_rewrite(&repo, &base, &rw, expected.as_deref(), convert, &op_id).await {
                Ok(p) => p,
                Err(e) => {
                    let _ = repo.discard_to_remote().await;
                    return Err(e);
                }
            };
            tally(&mut report, &planned.files);
            if dry_run || planned.writes.is_empty() {
                drop(repo);
                report.files = planned.files;
                return Ok(report);
            }
            for (p, text) in &planned.writes {
                // `write_file` refuses a symbolic link anywhere on the path
                if let Err(e) = repo.write_file(p, text).await {
                    let _ = repo.discard_to_remote().await;
                    return Err(e);
                }
            }
            let trailers = OpTrailers { op_id: op_id.clone(), caller: caller.principal.clone(), op_type: op_type.to_string(), request_hash: hash.clone() };
            let Some(commit) = repo.commit(&planned.subject, caller.uid.as_deref(), Some(&trailers)).await? else {
                drop(repo);
                report.files = planned.files;
                return Ok(report);
            };
            match self.push_classified(&repo, &commit, &op_id).await? {
                Pushed::Published(c) => break (c, planned),
                Pushed::Rejected if attempt < MAX_PUSH_ATTEMPTS => {
                    tracing::info!(op_id = %op_id, attempt, "push rejected (remote advanced); re-planning the id change against the new remote head");
                }
                Pushed::Rejected => {
                    return Err(AppError::stale(
                        "the recipe repository kept changing while saving; nothing was saved, try again",
                        ConflictDetails { reason: "remote_busy".into(), operation_id: Some(op_id), ..Default::default() },
                    ));
                }
            }
        };

        let single = match &rw {
            Rewrite::All => None,
            _ => planned.writes.first().map(|(p, _)| p.clone()),
        };
        let revision = match &single {
            Some(p) => repo.blob_sha_at(&commit, p).await.ok().flatten(),
            None => None,
        };
        let rec = OpRecord {
            op_id: op_id.clone(),
            caller: caller.principal.clone(),
            op_type: op_type.to_string(),
            request_hash: hash.clone(),
            commit: commit.clone(),
            committed_at: repo_commit_time(&repo, &commit).await,
            path: single.clone(),
            revision: revision.clone(),
        };
        self.cache_operation(&rec, &mut db_ok).await;
        // the lock is released before the index is written
        let indexed = db_ok && self.index_after_push_releasing(repo, &commit).await;
        report.files = planned.files;
        if let (Some(f), Some(r)) = (report.files.iter_mut().find(|f| Some(&f.path) == single.as_ref()), revision) {
            f.revision = Some(r);
        }
        report.operation_id = Some(op_id);
        report.commit = Some(commit);
        report.outcome = Some(outcome_of(indexed));
        Ok(report)
    }

    /// Decide the edits at `base` (the fetched remote head).
    async fn plan_rewrite(&self, repo: &LockedRepo<'_>, base: &str, rw: &Rewrite, expected: Option<&str>, convert: bool, op_id: &str) -> AppResult<Planned> {
        match rw {
            Rewrite::Normalize { reference } | Rewrite::Repair { reference } => {
                let found = self.resolve_target_found(repo, base, reference, expected, op_id).await?;
                let path = found.path.clone();
                let file = found.file(repo, base).await?;
                let current = file.sha.clone();
                if expected.is_some() {
                    check_expected(expected, current.as_deref(), &path, op_id)?;
                }
                let text = file.read(repo).await?.ok_or_else(|| AppError::NotFound(format!("recipe {reference} not found")))?;
                // a slug or id reference listed the tree already
                let tree = match found.tree {
                    Some(t) => t,
                    None => repo.ls_tree_cook(base).await?,
                };
                let (cur_id, cur_src) = identity::effective_id(&path, &text);
                let title = cooklang::parse(&text).derive(&path).title.unwrap_or_else(|| stem(&path).to_string());
                let mut change = IdChange {
                    path: path.clone(),
                    current_id: cur_id,
                    current_id_source: cur_src.as_str().into(),
                    new_id: None,
                    action: "already_persistent".into(),
                    reason: None,
                    converted_meta_lines: false,
                    revision: current.clone(),
                };
                let (new_id, random, new_text, converted) = if matches!(rw, Rewrite::Repair { .. }) {
                    let id = self.unused_random_id(repo, base, &tree).await?;
                    let (t, c) = identity::assign_text(&text, &id, convert, true)
                        .map_err(|why| AppError::BadRequest(format!("{path}: cannot assign a new id: {why}")))?;
                    (id, true, t, c)
                } else {
                    let holders = crate::service::ids::persistent_claimants_at(repo.dir(), base, &tree, &identity::path_id(&path)).await?;
                    let taken: HashSet<Uuid> = holders.iter().filter(|p| **p != path).map(|_| identity::path_id(&path)).collect();
                    match identity::plan_normalisation(&path, &text, &taken, convert) {
                        NormaliseAction::AlreadyPersistent(_) => {
                            return Ok(Planned { writes: vec![], files: vec![change], subject: String::new() });
                        }
                        NormaliseAction::Skip { reason } => return Err(AppError::BadRequest(format!("{path}: cannot normalise its id: {reason}"))),
                        NormaliseAction::Assign { id, random, text: t, converted_meta_lines } => {
                            let id = if random { self.unused_random_id(repo, base, &tree).await? } else { id };
                            let t = if random { identity::assign_text(&text, &id, convert, false).map_err(AppError::BadRequest)?.0 } else { t };
                            (id, random, t, converted_meta_lines)
                        }
                    }
                };
                change.new_id = Some(new_id);
                change.action = if random { "assign_random_id" } else { "assign_path_id" }.into();
                change.converted_meta_lines = converted;
                change.revision = None;
                if random && matches!(rw, Rewrite::Normalize { .. }) {
                    change.reason = Some(format!("its path-derived id {} is already the persistent id of another recipe", identity::path_id(&path)));
                }
                let verb = if matches!(rw, Rewrite::Repair { .. }) { "Assign new recipe id" } else { "Assign persistent recipe id" };
                Ok(Planned { writes: vec![(path.clone(), new_text)], files: vec![change], subject: commit_text(&format!("{verb}: {title} ({path})")) })
            }
            Rewrite::All => self.plan_assign_all(repo, base, convert).await,
        }
    }

    /// A random id that no file at `base` carries.
    async fn unused_random_id(&self, repo: &LockedRepo<'_>, base: &str, tree: &HashMap<String, String>) -> AppResult<Uuid> {
        for _ in 0..8 {
            let id = Uuid::new_v4();
            if crate::service::ids::persistent_claimants_at(repo.dir(), base, tree, &id).await?.is_empty() {
                return Ok(id);
            }
        }
        Err(AppError::Internal("could not find an unused random recipe id".into()))
    }

    async fn plan_assign_all(&self, repo: &LockedRepo<'_>, base: &str, convert: bool) -> AppResult<Planned> {
        let max = self.cfg.security.index_max_file_bytes;
        let entries = repo.ls_tree_entries(base).await?;
        let mut paths: Vec<&String> = entries.keys().collect();
        paths.sort();
        let readable: HashMap<String, String> = entries
            .iter()
            .filter(|(p, e)| crate::service::pre_index_problem(p, e, max).is_none())
            .map(|(p, e)| (p.clone(), e.sha.clone()))
            .collect();
        let mut shas: Vec<String> = readable.values().cloned().collect();
        shas.sort();
        shas.dedup();
        // sizes checked on the tree listing above; the cap holds git to them
        let blobs = crate::service::read_blobs_capped(repo.dir(), &shas, max, crate::service::OverCap::Fail).await?;
        // the same blobs: no second `cat-file --batch`
        let mut taken: HashSet<Uuid> = crate::service::ids::persistent_ids_in(&readable, &blobs).into_keys().collect();
        let mut files = vec![];
        let mut writes = vec![];
        for p in paths {
            let mut change = IdChange {
                path: p.clone(),
                current_id: db::recipe_id(p),
                current_id_source: "path".into(),
                new_id: None,
                action: "skip".into(),
                reason: None,
                converted_meta_lines: false,
                revision: None,
            };
            let e = &entries[p];
            if let Some((_, why)) = crate::service::pre_index_problem(p, e, max) {
                change.reason = Some(why);
                files.push(change);
                continue;
            }
            let Some(text) = blobs.get(&e.sha).and_then(|b| std::str::from_utf8(b).ok()) else {
                change.reason = Some("not valid UTF-8; the file is not indexed, fix it first".into());
                files.push(change);
                continue;
            };
            let (cur, src) = identity::effective_id(p, text);
            change.current_id = cur;
            change.current_id_source = src.as_str().into();
            match identity::plan_normalisation(p, text, &taken, convert) {
                NormaliseAction::AlreadyPersistent(_) => change.action = "already_persistent".into(),
                NormaliseAction::Skip { reason } => change.reason = Some(reason),
                NormaliseAction::Assign { id, random, text: new_text, converted_meta_lines } => {
                    taken.insert(id);
                    change.new_id = Some(id);
                    change.converted_meta_lines = converted_meta_lines;
                    if random {
                        change.action = "assign_random_id".into();
                        change.reason = Some(format!("its path-derived id {cur} is already the persistent id of another recipe"));
                    } else {
                        change.action = "assign_path_id".into();
                    }
                    writes.push((p.clone(), new_text));
                }
            }
            files.push(change);
        }
        let mut subject = format!("Assign persistent recipe ids to {} recipes\n\n", writes.len());
        for f in files.iter().filter(|f| f.new_id.is_some()) {
            subject.push_str(&format!("- {}: {}\n", commit_text(&f.path), f.new_id.map(|u| u.to_string()).unwrap_or_default()));
        }
        Ok(Planned { writes, files, subject })
    }
}

fn tally(report: &mut IdAssignReport, files: &[IdChange]) {
    report.assigned = files.iter().filter(|f| f.new_id.is_some()).count();
    report.random = files.iter().filter(|f| f.action == "assign_random_id").count();
    report.already_persistent = files.iter().filter(|f| f.action == "already_persistent").count();
    report.skipped = files.iter().filter(|f| f.action == "skip").count();
}
