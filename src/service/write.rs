//! The write path: one implementation, shared by HTTP and MCP.
//!
//! Every single-recipe write (create, update, delete, tag/category assignment) runs
//! [`AppService::run_single`]:
//!
//! 1. the transport has already authenticated the caller ([`Caller`] on the service);
//! 2. take the repository lock (in-process and cross-process);
//! 3. fetch, classify leftover unpushed commits by their operation trailers against the
//!    fetched remote (never reset before classifying), then return the clone to the remote;
//! 4. replay resolution: an operation id that already completed returns its original result
//!    (or 422 when the request differs), before any precondition is checked;
//! 5. preconditions against the fetched Git state (`*_at` helpers at the remote head, never
//!    the index): expected revision for update/delete, absent path for create;
//! 6. apply and validate, commit with the operation trailers, fast-forward push;
//! 7. on a rejected push nothing is published: fetch, repeat 4 and 5 against the new remote
//!    head and build a fresh commit only if they still hold (bounded), else 409;
//! 8. index (rows and marker in one transaction, by the indexing code), retried a bounded
//!    number of times; a failure here is "saved, indexing pending", never an error;
//! 9. respond with the outcome, operation id and persisted revision.
//!
//! Replay evidence lives in Git (the `Recipe-Server-*` trailers). The `operations` table is
//! a cache: a miss there scans Git within [`OP_REPLAY_WINDOW_DAYS`] and refills the table.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{build_source, build_source_with_existing, is_ancestor, planned_path, validate_tag_name, AppService};
use crate::cooklang;
use crate::db;
use crate::error::{AppError, AppResult, ConflictDetails};
use crate::git::{safe_rel_path, Change, LockedRepo, OpTrailers, PathState, PushOutcome, RemotePresence};
use crate::models::*;

// Stable recipe ids: id assignment on create, normalisation and repair.
mod identity_ops;
// Restoring an old version of a recipe (docs/MCP.md, "History and restore").
mod restore;
// Restoring a deleted recipe (docs/MCP.md, "Recently deleted recipes").
mod undelete;

/// How far back replay resolution and status lookups search Git for an operation id, and
/// how long cache rows are kept. A key older than this is treated as new.
pub const OP_REPLAY_WINDOW_DAYS: u32 = 90;
/// Attempts to publish one single-recipe operation when the remote keeps advancing.
const MAX_PUSH_ATTEMPTS: usize = 3;
/// Attempts to index after a confirmed push before answering "saved, indexing pending".
const INDEX_ATTEMPTS: usize = 3;
/// Version of the canonical request encoding hashed into `Recipe-Server-Request-Hash`.
const REQUEST_HASH_VERSION: u32 = 1;
/// Minimum spacing of the fetches an operation-status lookup triggers. The lookup is an
/// open read, so this bounds how often anonymous callers can make the server fetch (and
/// hold the repository lock); callers queue rather than being refused.
const STATUS_FETCH_SPACING: Duration = Duration::from_millis(1000);
static LAST_STATUS_FETCH: tokio::sync::Mutex<Option<std::time::Instant>> = tokio::sync::Mutex::const_new(None);

/// Replace newlines and every other control or line/paragraph-separator character with a
/// space, collapse whitespace and cap the length. Use it for every piece of user-controlled
/// text (titles, tag names, ingredient names, paths) interpolated into a commit message, so
/// it cannot start a new line, paragraph or trailer.
pub fn commit_text(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect();
    let mut out = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX: usize = 150;
    if out.chars().count() > MAX {
        out = out.chars().take(MAX).collect::<String>() + "…";
    }
    out
}

/// Validate a client idempotency key: 1 to 128 characters from `A-Z a-z 0-9 . _ : -`.
pub fn validate_idempotency_key(k: &str) -> AppResult<()> {
    if k.is_empty() || k.len() > 128 || !k.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-')) {
        return Err(AppError::BadRequest(
            "idempotency key must be 1-128 characters from A-Z, a-z, 0-9, '.', '_', ':' and '-' (a random UUID is a good choice)".into(),
        ));
    }
    Ok(())
}

/// Normalise a revision from a body field, query parameter or `If-Match` header
/// (`"<sha>"`, `W/"<sha>"`): trimmed, quotes removed, lowercased. Empty means absent.
pub fn normalize_revision(r: Option<&str>) -> Option<String> {
    let r = r?.trim();
    let r = r.strip_prefix("W/").unwrap_or(r).trim_matches('"').trim().to_ascii_lowercase();
    (!r.is_empty()).then_some(r)
}

/// `Recipe-Server-Request-Hash`: sha256 over the canonical request (operation type, target
/// path or reference, payload and expected revision), hex encoded.
pub fn request_hash(op_type: &str, target: &str, payload: &Value, expected_revision: Option<&str>) -> String {
    let canonical = json!({
        "v": REQUEST_HASH_VERSION,
        "op": op_type,
        "target": target,
        "payload": payload,
        "expected_revision": expected_revision,
    });
    hex::encode(Sha256::digest(serde_json::to_string(&canonical).unwrap_or_default().as_bytes()))
}

pub(super) fn stem(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path).trim_end_matches(".cook")
}

fn db_down(e: &AppError) -> bool {
    db::is_unreachable(e)
}

fn outcome_of(indexed: bool) -> Outcome {
    if indexed { Outcome::SavedIndexed } else { Outcome::SavedIndexPending }
}

/// What an update is besides an ordinary edit; only the commit subject differs.
enum UpdateLabel {
    /// The new text is an AI variation of the recipe that replaces it: the trimmed, non-empty
    /// instruction.
    Variation(String),
    /// The recipe's amounts were converted to weights ("Keep these weights").
    ConvertedToWeights,
}

/// What a single-recipe operation does.
enum Target {
    /// `source` already carries `id`, a fresh random id (see `identity_ops`).
    Create { path: String, source: String, title: String, id: Uuid },
    /// The new file text is built inside the lock from `input` and the current text in Git
    /// at the fetched head ([`build_source_with_existing`]), so structured updates keep the
    /// front matter the request does not mention.
    /// `label`: what kind of update this is, when it is not an ordinary one; it only changes
    /// the commit subject.
    Update { reference: String, input: RecipeInput, label: Option<UpdateLabel> },
    Delete { reference: String },
    Assign { reference: String, kind: String, name: String, add: bool },
    /// Append one note line ([`crate::recipe_note`]); `text` is already one clean line.
    Note { reference: String, text: String, date: NaiveDate },
    /// Write the file as of `commit` (user input, resolved under the lock) as a new commit.
    /// `notes` receives what the last attempt did with pictures.
    Restore { reference: String, commit: String, drop_missing: bool, notes: std::sync::Arc<std::sync::Mutex<restore::RestoreNotes>> },
    /// Write the file `commit` (user input, resolved under the lock) deleted at `path` back,
    /// at `new_path` when given, as a new commit. `notes` receives what the last attempt did.
    Undelete { commit: String, path: String, new_path: Option<String>, drop_missing: bool, notes: std::sync::Arc<std::sync::Mutex<undelete::UndeleteNotes>> },
}

struct OpSpec {
    op_type: &'static str,
    request_hash: String,
    expected: Option<String>,
    target: Target,
}

/// Result of checking preconditions and editing the work tree.
enum Applied {
    /// Nothing to write (identical content, tag already present or absent).
    NoChange { path: String, revision: Option<String> },
    Written { path: String, subject: String, deleted: bool, pictures: super::images::StagedPictures },
}

/// A completed operation as found in the cache or in Git.
#[derive(Debug, Clone)]
pub struct OpRecord {
    pub op_id: String,
    pub caller: String,
    pub op_type: String,
    pub request_hash: String,
    pub commit: String,
    pub committed_at: DateTime<Utc>,
    pub path: Option<String>,
    pub revision: Option<String>,
}

/// A recipe reference resolved in Git ([`AppService::resolve_in_git_found`]).
pub(crate) struct Found {
    pub path: String,
    /// The tree entry at `path` in the revision resolved against, when it was listed
    /// (`Some(None)`: listed, nothing there).
    entry: Option<Option<crate::git::TreeEntry>>,
    /// The content of that entry's blob, when the resolution read it.
    bytes: Option<Vec<u8>>,
    /// path -> blob sha of every regular `.cook` file at that revision, when it was listed.
    pub tree: Option<HashMap<String, String>>,
}

impl Found {
    /// [`LockedRepo::file_at`] for the path at `rev` (the revision resolved against).
    pub(crate) async fn file(&self, repo: &LockedRepo<'_>, rev: &str) -> AppResult<crate::git::FileAt> {
        match &self.entry {
            Some(entry) => repo.file_from_entry(rev, &self.path, entry.clone(), self.bytes.clone()).await,
            None => repo.file_at(rev, &self.path).await,
        }
    }
}

enum Pushed {
    Published(String),
    /// The remote advanced; nothing was published and the clone is back at the new remote head.
    Rejected,
}

impl AppService {
    /// The same service acting for `caller`: every commit it makes carries that caller, and
    /// idempotency keys are bound to it. Transports call this once per request.
    pub fn as_caller(&self, caller: Caller) -> AppService {
        let mut s = self.clone();
        s.caller = caller;
        s
    }

    fn origin_ref(&self) -> String {
        format!("origin/{}", self.cfg.repo_branch)
    }

    // ----- public single-recipe operations -------------------------------------------

    pub async fn create_recipe(&self, input: RecipeInput) -> AppResult<MutationResult> {
        self.create_recipe_opts(input, WriteOptions::default()).await
    }

    pub async fn create_recipe_opts(&self, input: RecipeInput, opts: WriteOptions) -> AppResult<MutationResult> {
        // here, not in the transports, so that no way in can skip it (MAX_RECIPE_BYTES, 400)
        self.check_recipe_input(&input)?;
        let source = build_source(&input).map_err(|e| identity_ops::explain_client_id(&input, e))?;
        // checked on the text as sent, so offsets in the message match it; its parse also gives the title
        let parsed = validate_indexable_parsed(&source, self.cfg.security.index_max_file_bytes)?;
        let path = planned_path(&self.cfg, &input, &source);
        safe_rel_path(&path)?;
        let title = parsed.derive(&path).title.unwrap_or_else(|| stem(&path).to_string());
        // hashed without the id, which is random per attempt: a retry is the same request
        let hash = request_hash("create", &path, &json!({ "source": source }), None);
        // ---- stable ids: every new recipe gets a random UUID v4, never a path-derived one ----
        let (source, id) = identity_ops::with_new_recipe_id(&source)?;
        // ---- end stable ids ----
        validate_indexable(&source, self.cfg.security.index_max_file_bytes)?; // and the size with the id line added
        let spec = OpSpec { op_type: "create", request_hash: hash, expected: None, target: Target::Create { path, source, title, id } };
        let result = self.run_single(spec, opts.idempotency_key).await?;
        Ok(self.with_warnings(result).await)
    }

    // ----- update: the new text is built from the current Git text, so that metadata keys the
    // request does not carry (and the index does not hold) are kept -----
    /// Update one recipe. The request is hashed as sent (the new text depends on the file's
    /// current content, which is only known under the lock); the new text is built by
    /// [`build_source_with_existing`] from the request and the file's text in Git at the
    /// fetched head, so a structured update (title/body/steps fields, as MCP and API clients
    /// send) keeps `description`, custom keys, the recipe `id` and servings text it does not
    /// change, and a whole-file `cook` update cannot drop or change the `id`.
    pub async fn update_recipe_opts(&self, reference: &str, input: RecipeInput, opts: WriteOptions) -> AppResult<MutationResult> {
        self.update_recipe_as(reference, input, None, opts).await
    }

    /// [`Self::update_recipe_opts`], optionally as "replace this recipe with a variation of it":
    /// `variation_instruction` (what the user asked the model for) changes only the commit
    /// subject. It is trimmed; empty means an ordinary update.
    pub async fn update_recipe_as(&self, reference: &str, input: RecipeInput, variation_instruction: Option<&str>, opts: WriteOptions) -> AppResult<MutationResult> {
        self.update_recipe_labelled(reference, input, variation_instruction, false, opts).await
    }

    /// [`Self::update_recipe_as`], or with `converted_to_weights` as "the recipe's amounts were
    /// converted to weights" (the web UI's "Keep these weights"): that too changes only the
    /// commit subject. Both at once (a non-empty instruction and `true`) is a 400.
    pub async fn update_recipe_labelled(&self, reference: &str, input: RecipeInput, variation_instruction: Option<&str>, converted_to_weights: bool, opts: WriteOptions) -> AppResult<MutationResult> {
        self.check_recipe_input(&input)?;
        if input.cook.is_none() && input.body.is_none() && input.steps.is_empty() {
            return Err(AppError::BadRequest("provide `cook` (the whole file), `body` or `steps`".into()));
        }
        let variation = variation_instruction.map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
        let label = match (variation, converted_to_weights) {
            (Some(_), true) => return Err(AppError::BadRequest("send `variation_instruction` or `converted_to_weights`, not both".into())),
            (Some(v), false) => Some(UpdateLabel::Variation(v)),
            (None, true) => Some(UpdateLabel::ConvertedToWeights),
            (None, false) => None,
        };
        let mut input = input;
        input.partial = true; // omitted fields keep the file's values
        let reference = reference.trim().to_string();
        let expected = normalize_revision(opts.expected_revision.as_deref());
        let payload = serde_json::to_value(&input).map_err(|e| AppError::Internal(format!("request encoding: {e}")))?;
        // The label is part of the request (a key reused with another one is refused), but it
        // is added only when present, so an ordinary update hashes exactly as it always has.
        let mut hashed = json!({ "input": payload });
        match &label {
            Some(UpdateLabel::Variation(v)) => hashed["variation_instruction"] = json!(v),
            Some(UpdateLabel::ConvertedToWeights) => hashed["converted_to_weights"] = json!(true),
            None => {}
        }
        let hash = request_hash("update", &reference, &hashed, expected.as_deref());
        let spec = OpSpec { op_type: "update", request_hash: hash, expected, target: Target::Update { reference, input, label } };
        let result = self.run_single(spec, opts.idempotency_key).await?;
        Ok(self.with_warnings(result).await)
    }
    // ----- end of update ----------------------------------------------------------------

    pub async fn delete_recipe_opts(&self, reference: &str, opts: WriteOptions) -> AppResult<MutationResult> {
        let reference = reference.trim().to_string();
        let expected = normalize_revision(opts.expected_revision.as_deref());
        let hash = request_hash("delete", &reference, &Value::Null, expected.as_deref());
        let spec = OpSpec { op_type: "delete", request_hash: hash, expected, target: Target::Delete { reference } };
        self.run_single(spec, opts.idempotency_key).await
    }

    pub async fn assign_tag(&self, reference: &str, kind: &str, name: &str, add: bool) -> AppResult<MutationResult> {
        self.assign_tag_opts(reference, kind, name, add, WriteOptions::default()).await
    }

    /// Add or remove one tag/category on one recipe, editing the current Git content (not the
    /// indexed copy). `expected_revision` is optional here: the edit is applied to whatever
    /// the file is now, and is checked only when the caller sends one.
    pub async fn assign_tag_opts(&self, reference: &str, kind: &str, name: &str, add: bool, opts: WriteOptions) -> AppResult<MutationResult> {
        let name = validate_tag_name(name)?;
        let kind = if kind == "category" { "category" } else { "tag" };
        let op_type = match (kind, add) {
            ("category", true) => "category_assign",
            ("category", false) => "category_unassign",
            (_, true) => "tag_assign",
            (_, false) => "tag_unassign",
        };
        let reference = reference.trim().to_string();
        let expected = normalize_revision(opts.expected_revision.as_deref());
        let hash = request_hash(op_type, &reference, &json!({ "kind": kind, "name": name, "add": add }), expected.as_deref());
        let spec = OpSpec {
            op_type,
            request_hash: hash,
            expected,
            target: Target::Assign { reference, kind: kind.to_string(), name, add },
        };
        self.run_single(spec, opts.idempotency_key).await
    }

    /// Append a note to one recipe: a `>` line with the date and, for a web user, their name,
    /// in a `== Notes ==` section at the end of the file ([`crate::recipe_note`]). Like tag
    /// assignment it edits whatever the file is now, so `expected_revision` is optional (two
    /// people adding notes at once both succeed) and is checked only when sent.
    ///
    /// `date` is the writer's local date, as their browser knows it; it is used when it is
    /// within a day of the server's (UTC) date, which covers every time zone, and replaced
    /// by the server's date otherwise.
    pub async fn add_note_opts(&self, reference: &str, text: &str, date: Option<NaiveDate>, opts: WriteOptions) -> AppResult<MutationResult> {
        let text = crate::recipe_note::clean_note_text(text)?;
        let reference = reference.trim().to_string();
        let expected = normalize_revision(opts.expected_revision.as_deref());
        // the hash covers what the client sent, so a retry with the same key on a later day
        // (no date sent) is still the same request
        let hash = request_hash("note_add", &reference, &json!({ "text": text, "date": date.map(|d| d.to_string()) }), expected.as_deref());
        let today = Utc::now().date_naive();
        let date = date.filter(|d| (*d - today).num_days().abs() <= 1).unwrap_or(today);
        let spec = OpSpec { op_type: "note_add", request_hash: hash, expected, target: Target::Note { reference, text, date } };
        self.run_single(spec, opts.idempotency_key).await
    }

    // ----- the flow -------------------------------------------------------------------

    async fn run_single(&self, spec: OpSpec, key: Option<String>) -> AppResult<MutationResult> {
        let key_supplied = key.is_some();
        let op_id = match key {
            Some(k) => {
                validate_idempotency_key(&k)?;
                k
            }
            None => format!("op-{}", Uuid::new_v4()),
        };
        let caller = self.caller.clone();
        let needs_revision = matches!(spec.target, Target::Update { .. } | Target::Delete { .. } | Target::Restore { .. });
        if needs_revision && spec.expected.is_none() {
            if self.cfg.require_revision {
                return Err(AppError::RevisionRequired(format!(
                    "{} needs the recipe's current revision: send `expected_revision` (the `blob_sha` from GET /api/recipes/{{id}} or recipes_get) \
                     in the request body or query string, or an If-Match header; this protects against overwriting a newer edit",
                    spec.op_type
                )));
            }
            tracing::warn!(
                caller = %caller.principal,
                operation = spec.op_type,
                op_id = %op_id,
                "write without an expected revision accepted because REQUIRE_REVISION=false; it can overwrite a concurrent edit"
            );
        }

        let mut db_ok = true;
        let repo = self.git.lock().await?;
        let mut prepared = Some(self.prepare_clone(&repo, Some(&op_id)).await?);

        let mut attempt = 0;
        let mut staged: super::images::StagedPictures;
        let (commit, path, deleted) = loop {
            attempt += 1;
            let base = match prepared.take() {
                Some(b) => b,
                None => repo.remote_head().await?,
            };

            // replay resolution comes before any precondition
            if let Some(rec) = self.find_operation_record(&repo, &op_id, &mut db_ok, key_supplied || attempt > 1).await? {
                // the clone is at the remote head, which contains the operation: if the index
                // has not caught up (e.g. the original response was lost before indexing),
                // try once, so the replay can report it indexed
                if db_ok && rec.caller == caller.principal && rec.request_hash == spec.request_hash && !self.is_indexed(&rec.commit).await {
                    if let Err(e) = self.reindex_locked(&repo, false).await {
                        tracing::warn!(error = %e, "index catch-up before a replay failed");
                    }
                }
                drop(repo);
                return self.replay_result(rec, &caller, &spec.request_hash, db_ok).await;
            }

            let applied = match self.check_and_apply(&repo, &spec, &base, &op_id).await {
                Ok(a) => a,
                Err(e) => {
                    // leave nothing behind in the work tree
                    let _ = repo.discard_to_remote().await;
                    return Err(e);
                }
            };
            let (path, subject, deleted) = match applied {
                Applied::NoChange { path, revision } => {
                    drop(repo);
                    return self.unchanged_result(op_id, path, revision, &base, db_ok).await;
                }
                Applied::Written { path, subject, deleted, pictures } => {
                    staged = pictures;
                    (path, subject, deleted)
                }
            };
            let trailers = OpTrailers {
                op_id: op_id.clone(),
                caller: caller.principal.clone(),
                op_type: spec.op_type.to_string(),
                request_hash: spec.request_hash.clone(),
            };
            let Some(commit) = repo.commit(&commit_text(&subject), caller.uid.as_deref(), Some(&trailers)).await? else {
                let revision = repo.blob_sha_at(&base, &path).await?;
                drop(repo);
                return self.unchanged_result(op_id, path, revision, &base, db_ok).await;
            };
            match self.push_classified(&repo, &commit, &op_id).await? {
                Pushed::Published(c) => break (c, path, deleted),
                Pushed::Rejected if attempt < MAX_PUSH_ATTEMPTS => {
                    tracing::info!(op_id = %op_id, attempt, "push rejected (remote advanced); re-checking against the new remote head");
                }
                Pushed::Rejected => {
                    return Err(AppError::stale(
                        "the recipe repository kept changing while saving; nothing was saved, reload and try again",
                        ConflictDetails { reason: "remote_busy".into(), path: Some(path), operation_id: Some(op_id), ..Default::default() },
                    ));
                }
            }
        };

        // persisted: the push is confirmed
        let revision = if deleted { None } else { repo.blob_sha_at(&commit, &path).await.ok().flatten() };
        let committed_at = repo_commit_time(&repo, &commit).await;
        let rec = OpRecord {
            op_id: op_id.clone(),
            caller: caller.principal.clone(),
            op_type: spec.op_type.to_string(),
            request_hash: spec.request_hash.clone(),
            commit: commit.clone(),
            committed_at,
            path: Some(path.clone()),
            revision: revision.clone(),
        };
        if db_ok {
            self.cache_operation(&rec, &mut db_ok).await;
        }
        // the lock is released before the index is written (and before its retry pauses)
        let indexed = db_ok && self.index_after_push_releasing(repo, &commit).await;
        // the pictures are in the published commit and the index serves them from there;
        // until the index caught up the pending copies keep serving them (and expire later)
        if indexed {
            self.release_pending(staged.consumed.clone()).await;
        }

        let recipe = if indexed && !deleted { self.detail_at(&path).await.ok() } else { None };
        // the indexed row of the file just written carries the id `file_id_at` would read
        // from Git, unless the row could not be made (a stale row keeps an older text)
        let id = match recipe.as_ref().filter(|r| !r.summary.stale && revision.as_deref() == Some(r.summary.blob_sha.as_str())) {
            Some(r) => r.summary.id,
            None => identity_ops::file_id_at(&self.cfg.repo_dir, &commit, &path, deleted).await,
        };
        // saved and indexed, but the index could not read this file: say so explicitly
        let diagnostic = if indexed && !deleted && recipe.as_ref().is_none_or(|r| r.summary.stale) { diagnostic_for(&self.pool, &path).await } else { None };
        Ok(MutationResult {
            operation_id: op_id,
            outcome: outcome_of(indexed),
            indexed,
            changed: true,
            replayed: false,
            commit: Some(commit),
            path: Some(path),
            id: Some(id),
            revision,
            recipe,
            indexable: diagnostic.is_none(),
            diagnostic,
            warnings: vec![],
        })
    }

    /// Fetch, classify any leftover unpushed commits against the fetched remote, then make
    /// the clone match the remote. A fetch failure aborts before anything is reset (the
    /// unpushed commit is the only evidence of an attempt whose outcome is unknown).
    /// Returns the fetched remote head ([`LockedRepo::remote_head`]).
    ///
    /// A clone that already matches the remote ([`LockedRepo::at_remote_and_clean`]: `HEAD`
    /// attached to the branch, all three refs at the same commit, no operation state, a
    /// clean status) has nothing to classify or reset; only empty directories are removed,
    /// as the full reset would.
    pub(super) async fn prepare_clone(&self, repo: &LockedRepo<'_>, op_id: Option<&str>) -> AppResult<String> {
        repo.verify_ownership().await?;
        let fetched = repo.fetch().await;
        self.note_fetch(&fetched);
        if let Err(e) = fetched {
            return Err(AppError::NotSaved {
                message: format!(
                    "cannot reach the recipe repository, nothing was saved; the server keeps serving the last known recipes \
                     and saving works again once the repository is reachable: {e}"
                ),
                operation_id: op_id.map(str::to_string),
            });
        }
        if let Some(head) = repo.at_remote_and_clean().await? {
            repo.clean_untracked().await?;
            return Ok(head);
        }
        let st = repo.inspect().await?;
        if !st.unpushed.is_empty() {
            // inspect() ran after the fetch, so every commit listed is absent from the remote
            // by sha. A commit with operation trailers may still have landed as a different
            // commit (another writer rebuilt it); look the id up before forgetting it.
            let origin = self.origin_ref();
            let mut untagged = false;
            for c in &st.unpushed {
                match &c.op {
                    Some(op) => {
                        let landed = repo.find_operation_recent(&origin, OP_REPLAY_WINDOW_DAYS, &op.op_id).await?.is_some();
                        if landed {
                            tracing::info!(commit = %c.commit, op_id = %op.op_id, "leftover commit's operation is on the remote; dropping the local copy");
                        } else {
                            tracing::warn!(commit = %c.commit, op_id = %op.op_id, subject = %c.subject, "leftover commit is not on the remote: that attempt was not saved; discarding it");
                        }
                    }
                    None => untagged = true,
                }
            }
            if untagged {
                repo.preserve_unpushed(&st).await?;
            }
        }
        repo.discard_to_remote().await?;
        repo.remote_head().await
    }

    /// Push and classify. `Rejected` leaves the clone at the freshly fetched remote; a
    /// definite failure is `NotSaved`; an unverifiable one is `OutcomeUnknown` and keeps the
    /// local commit as evidence.
    /// `commit` is the commit [`LockedRepo::commit`] just made (HEAD), so HEAD is not read again.
    async fn push_classified(&self, repo: &LockedRepo<'_>, commit: &str, op_id: &str) -> AppResult<Pushed> {
        match repo.push_commit(commit).await {
            PushOutcome::Pushed(c) => Ok(Pushed::Published(c)),
            PushOutcome::Rejected => {
                if let Err(e) = repo.fetch().await {
                    let _ = repo.discard_to_remote().await;
                    return Err(AppError::NotSaved {
                        message: format!("the remote advanced and then could not be fetched; nothing was saved: {e}"),
                        operation_id: Some(op_id.to_string()),
                    });
                }
                repo.discard_to_remote().await?;
                Ok(Pushed::Rejected)
            }
            PushOutcome::Declined(why) => {
                tracing::warn!(%commit, op_id, reason = %why, "push declined by the remote; discarding the local commit");
                repo.discard_to_remote().await?;
                Err(AppError::NotSaved { message: format!("not saved: the remote refused the push: {why}"), operation_id: Some(op_id.to_string()) })
            }
            // git moves the remote-tracking ref only after the remote reported the update as
            // applied, so a tracking ref that already contains the commit is confirmation
            PushOutcome::Unknown(_) if repo.is_ancestor(commit, &self.origin_ref()).await.unwrap_or(false) => Ok(Pushed::Published(commit.to_string())),
            PushOutcome::Unknown(why) => match repo.remote_presence(commit).await? {
                RemotePresence::Present => Ok(Pushed::Published(commit.to_string())),
                RemotePresence::Absent => {
                    tracing::warn!(%commit, op_id, error = %why, "push failed and the commit is absent from the remote; discarding");
                    repo.discard_to_remote().await?;
                    Err(AppError::NotSaved { message: format!("not saved: push failed: {why}"), operation_id: Some(op_id.to_string()) })
                }
                RemotePresence::Unreachable(e) => {
                    tracing::error!(%commit, op_id, error = %why, check = %e, "push outcome unknown; keeping the local commit as evidence");
                    Err(AppError::OutcomeUnknown {
                        message: format!(
                            "the save may or may not have reached the recipe repository (push: {why}; check: {e}); \
                             resolve it with GET /api/operations/{op_id} and do not create the recipe again"
                        ),
                        operation_id: op_id.to_string(),
                        commit: Some(commit.to_string()),
                    })
                }
            },
        }
    }

    /// Check preconditions at `base` (the fetched remote head) and edit the work tree.
    async fn check_and_apply(&self, repo: &LockedRepo<'_>, spec: &OpSpec, base: &str, op_id: &str) -> AppResult<Applied> {
        match &spec.target {
            Target::Create { path, source, title, id } => {
                // ---- stable ids: the new id must be unused in Git (not the index) ----
                self.ensure_id_unused(repo, base, id, op_id).await?;
                // ---- end stable ids ----
                // mode-aware: a symlink or submodule at the path also "already exists"
                let (cur, what) = match repo.path_state_at(base, path).await? {
                    PathState::Absent => (None, String::new()),
                    PathState::File(sha) => (Some(sha), String::new()),
                    PathState::NotRegular(e) => (Some(e.sha.clone()), format!(" (as {}, not a regular file)", e.describe())),
                };
                if let Some(cur) = cur {
                    return Err(AppError::stale(
                        format!("{path} already exists{what}; use a different title or slug, or update that recipe"),
                        ConflictDetails {
                            reason: "already_exists".into(),
                            path: Some(path.clone()),
                            current_revision: Some(cur),
                            operation_id: Some(op_id.to_string()),
                            ..Default::default()
                        },
                    ));
                }
                repo.write_file(path, source).await?;
                let pictures = self.stage_pictures(repo, base, path, None, Some(source)).await?;
                Ok(Applied::Written { path: path.clone(), subject: format!("Add recipe: {title}"), deleted: false, pictures })
            }
            Target::Update { reference, input, label } => {
                let (path, file) = self.resolve_target_file(repo, base, reference, spec.expected.as_deref(), op_id).await?;
                let current = file.sha.clone();
                check_expected(spec.expected.as_deref(), current.as_deref(), &path, op_id)?;
                let text = match file.read(repo).await {
                    Ok(t) => t,
                    // A file that is not UTF-8 can be repaired by replacing its whole text: the
                    // client sends valid text (`cook`) and the file's current revision. The id is
                    // kept if the broken text still carries a readable one. A structured update
                    // needs to read the old text, so it stays refused (422).
                    Err(e @ AppError::Unprocessable { reason: "invalid_utf8", .. }) => {
                        if input.cook.is_none() || spec.expected.is_none() {
                            return Err(e);
                        }
                        let raw = repo.read_bytes_at(base, &path).await?.unwrap_or_default();
                        Some(String::from_utf8_lossy(&raw).into_owned())
                    }
                    Err(e) => return Err(e),
                };
                // build from the current Git text (not the index), then validate
                let source = build_source_with_existing(input, text.as_deref())?;
                let parsed = validate_indexable_parsed(&source, self.cfg.security.index_max_file_bytes)?;
                if text.as_deref() == Some(source.as_str()) {
                    return Ok(Applied::NoChange { path, revision: current });
                }
                repo.write_file(&path, &source).await?;
                let pictures = self.stage_pictures(repo, base, &path, text.as_deref(), Some(&source)).await?;
                let title = parsed.derive(&path).title.unwrap_or_else(|| stem(&path).to_string());
                // The whole subject goes through commit_text, which also shortens a long instruction.
                let subject = match label {
                    Some(UpdateLabel::Variation(v)) => format!("Replace recipe with a variation: {title} ({v})"),
                    Some(UpdateLabel::ConvertedToWeights) => format!("Convert recipe amounts to weights: {title}"),
                    None => format!("Update recipe: {title}"),
                };
                Ok(Applied::Written { subject, path, deleted: false, pictures })
            }
            Target::Delete { reference } => {
                let (path, file) = self.resolve_target_file(repo, base, reference, spec.expected.as_deref(), op_id).await?;
                check_expected(spec.expected.as_deref(), file.sha.as_deref(), &path, op_id)?;
                let old_text = file.read(repo).await.ok().flatten();
                let title = old_text
                    .as_deref()
                    .and_then(|t| cooklang::parse(t).derive(&path).title)
                    .unwrap_or_else(|| stem(&path).to_string());
                repo.remove_file(&path).await?;
                let pictures = self.stage_pictures(repo, base, &path, old_text.as_deref(), None).await?;
                Ok(Applied::Written { subject: format!("Delete recipe: {title}"), path, deleted: true, pictures })
            }
            Target::Assign { reference, kind, name, add } => {
                let (path, file) = self.resolve_target_file(repo, base, reference, spec.expected.as_deref(), op_id).await?;
                let current = file.sha.clone();
                if spec.expected.is_some() {
                    check_expected(spec.expected.as_deref(), current.as_deref(), &path, op_id)?;
                }
                // edit the current Git content, never the indexed copy (which can lag)
                let text = file.read(repo).await?.ok_or_else(|| AppError::NotFound(format!("recipe {reference} not found")))?;
                let add = *add;
                let new = edit_one_label(&path, &text, kind, name, add)?;
                if new == text {
                    return Ok(Applied::NoChange { path, revision: current });
                }
                let title = cooklang::parse(&new).derive(&path).title.unwrap_or_else(|| stem(&path).to_string());
                validate_indexable(&new, self.cfg.security.index_max_file_bytes)?;
                repo.write_file(&path, &new).await?;
                let verb = match (add, kind.as_str()) {
                    (true, "category") => "Categorize",
                    (false, "category") => "Uncategorize",
                    (true, _) => "Tag",
                    (false, _) => "Untag",
                };
                Ok(Applied::Written { subject: format!("{verb} recipe: {title} ({name})"), path, deleted: false, pictures: Default::default() })
            }
            Target::Restore { reference, commit, drop_missing, notes } => self.apply_restore(repo, spec, base, op_id, reference, commit, *drop_missing, notes).await,
            Target::Undelete { commit, path, new_path, drop_missing, notes } => {
                self.apply_undelete(repo, base, op_id, commit, path, new_path.as_deref(), *drop_missing, notes).await
            }
            Target::Note { reference, text, date } => {
                let found = self.resolve_target_found(repo, base, reference, spec.expected.as_deref(), op_id).await?;
                let path = found.path.clone();
                let old = if spec.expected.is_some() {
                    let file = found.file(repo, base).await?;
                    check_expected(spec.expected.as_deref(), file.sha.as_deref(), &path, op_id)?;
                    file.read(repo).await?
                } else {
                    repo.read_file_at(base, &path).await?
                };
                // append to the current Git content, never the indexed copy (which can lag)
                let old = old.ok_or_else(|| AppError::NotFound(format!("recipe {reference} not found")))?;
                let new = crate::recipe_note::append_note(&old, text, *date, self.caller.uid.as_deref()).map_err(|e| match e {
                    AppError::Unprocessable { message, reason, .. } => AppError::Unprocessable { message, reason, path: Some(path.clone()) },
                    other => other,
                })?;
                let title = cooklang::parse(&new).derive(&path).title.unwrap_or_else(|| stem(&path).to_string());
                validate_indexable(&new, self.cfg.security.index_max_file_bytes)?;
                repo.write_file(&path, &new).await?;
                Ok(Applied::Written { subject: format!("Add note to recipe: {title}"), path, deleted: false, pictures: Default::default() })
            }
        }
    }

    /// [`Self::resolve_in_git`], except that a caller who sent a revision for a file that no
    /// longer exists gets a `deleted` conflict rather than a 404 when the old path is known
    /// (a path reference, or an id/slug the index still remembers).
    async fn resolve_target(&self, repo: &LockedRepo<'_>, base: &str, reference: &str, expected: Option<&str>, op_id: &str) -> AppResult<String> {
        Ok(self.resolve_target_found(repo, base, reference, expected, op_id).await?.path)
    }

    /// [`Self::resolve_target`] followed by [`LockedRepo::file_at`] at `base`, reusing what
    /// the resolution listed and read: no second `ls-tree` for the path, and no
    /// `cat-file` when the id lookup already read the file's blob.
    async fn resolve_target_file(&self, repo: &LockedRepo<'_>, base: &str, reference: &str, expected: Option<&str>, op_id: &str) -> AppResult<(String, crate::git::FileAt)> {
        let found = self.resolve_target_found(repo, base, reference, expected, op_id).await?;
        let file = found.file(repo, base).await?;
        Ok((found.path, file))
    }

    /// [`Self::resolve_target`], with what the resolution found.
    async fn resolve_target_found(&self, repo: &LockedRepo<'_>, base: &str, reference: &str, expected: Option<&str>, op_id: &str) -> AppResult<Found> {
        match self.resolve_in_git_found(repo, base, reference).await {
            Err(AppError::NotFound(m)) if expected.is_some() => {
                let r = reference.trim();
                let old_path = if r.ends_with(".cook") {
                    Some(r.trim_start_matches('/').to_string())
                } else {
                    db::resolve(&self.pool, r).await.ok()
                };
                match old_path {
                    Some(p) => {
                        check_expected(expected, None, &p, op_id)?;
                        Err(AppError::NotFound(m))
                    }
                    None => Err(AppError::NotFound(m)),
                }
            }
            other => other,
        }
    }

    /// Resolve a recipe reference from Git at `rev`, without the index:
    /// * a repo path (`*.cook`) is used as is,
    /// * a UUID is a recipe id: the one file whose metadata carries it as its persistent id,
    ///   else the un-normalised file whose path-derived id ([`db::recipe_id`]) it is; an id
    ///   that several files carry is a 409 `id_conflict` listing them (see `service::ids`),
    /// * anything else is a slug (file name without `.cook`); a slug that matches more than
    ///   one file is refused (send the path or the id instead).
    ///
    /// Keeps the tree entry of the path at `rev` it listed, the blob it read (an id lookup reads
    /// the candidates' blobs) and the listing of the regular `.cook` files (slug and id
    /// references list them).
    pub(crate) async fn resolve_in_git_found(&self, repo: &LockedRepo<'_>, rev: &str, reference: &str) -> AppResult<Found> {
        let r = reference.trim();
        let not_found = || AppError::NotFound(format!("recipe {r} not found"));
        if r.ends_with(".cook") {
            let p = r.trim_start_matches('/');
            safe_rel_path(p)?;
            if p.contains('\n') {
                // `path_state_at` treats it as absent; keep exactly that
                return if repo.path_exists_at(rev, p).await? {
                    Ok(Found { path: p.to_string(), entry: None, bytes: None, tree: None })
                } else {
                    Err(not_found())
                };
            }
            // what `path_exists_at` decides (anything but nothing or a directory), from one listing
            return match repo.entry_at(rev, p).await? {
                Some(e) if e.kind != "tree" => Ok(Found { path: p.to_string(), entry: Some(Some(e)), bytes: None, tree: None }),
                _ => Err(not_found()),
            };
        }
        let entries = repo.ls_tree_entries(rev).await?;
        // what `ls_tree_cook` returns: the regular files only
        let tree: HashMap<String, String> = entries.iter().filter(|(_, e)| e.is_regular_file()).map(|(p, e)| (p.clone(), e.sha.clone())).collect();
        let (path, bytes) = if let Ok(id) = Uuid::parse_str(r) {
            super::ids::resolve_id_at(repo.dir(), rev, &tree, &id).await?
        } else {
            let mut matches: Vec<&String> = tree.keys().filter(|p| stem(p) == r).collect();
            matches.sort();
            match matches.len() {
                0 => return Err(not_found()),
                1 => (matches[0].clone(), None),
                _ => return Err(crate::db::ambiguous_slug_error(r, matches.iter().map(|s| s.to_string()).collect())),
            }
        };
        let entry = entries.get(&path).cloned();
        Ok(Found { path, entry: Some(entry), bytes, tree: Some(tree) })
    }

    // ----- replay evidence --------------------------------------------------------------

    /// Look an operation id up: the cache first, then Git (the remote-tracking ref, within
    /// the replay window). A Git hit refills the cache. Database errors fall through to Git.
    ///
    /// `search_git: false` stops after the cache: only for the first attempt of a write whose
    /// id the server has just made up (no idempotency key), which no commit can carry yet.
    /// The cache is still asked, so a database outage is noticed exactly as before.
    pub(super) async fn find_operation_record(&self, repo: &LockedRepo<'_>, op_id: &str, db_ok: &mut bool, search_git: bool) -> AppResult<Option<OpRecord>> {
        let origin = self.origin_ref();
        if *db_ok {
            match self.cached_operation(op_id).await {
                Ok(Some(rec)) => {
                    // a cached commit that the remote no longer has (history rewrite) is stale
                    if repo.is_ancestor(&rec.commit, &origin).await.unwrap_or(false) {
                        return Ok(Some(rec));
                    }
                    let _ = db::operations::delete(&self.pool, op_id).await;
                }
                Ok(None) => {}
                Err(e) => {
                    if db_down(&e) {
                        *db_ok = false;
                    }
                    tracing::warn!(error = %e, "operation cache unavailable; checking Git");
                }
            }
        }
        if !search_git {
            return Ok(None);
        }
        let Some(found) = repo.find_operation_recent(&origin, OP_REPLAY_WINDOW_DAYS, op_id).await? else {
            return Ok(None);
        };
        let (path, revision) = single_path_of(repo, &found.commit).await;
        let rec = OpRecord {
            op_id: found.trailers.op_id,
            caller: found.trailers.caller,
            op_type: found.trailers.op_type,
            request_hash: found.trailers.request_hash,
            commit: found.commit,
            committed_at: Utc.timestamp_opt(found.committed_at, 0).single().unwrap_or_else(Utc::now),
            path,
            revision,
        };
        if *db_ok {
            self.cache_operation(&rec, db_ok).await;
        }
        Ok(Some(rec))
    }

    async fn cached_operation(&self, op_id: &str) -> AppResult<Option<OpRecord>> {
        db::operations::get(&self.pool, op_id, OP_REPLAY_WINDOW_DAYS as i32).await
    }

    /// Best effort: the cache is only an accelerator, so failures are logged and ignored.
    pub(super) async fn cache_operation(&self, rec: &OpRecord, db_ok: &mut bool) {
        let res: AppResult<()> = async {
            db::operations::insert(&self.pool, rec).await?;
            db::operations::delete_older_than(&self.pool, OP_REPLAY_WINDOW_DAYS as i32).await?;
            Ok(())
        }
        .await;
        if let Err(e) = res {
            if db_down(&e) {
                *db_ok = false;
            }
            tracing::warn!(op_id = %rec.op_id, error = %e, "could not cache the operation record (Git still has it)");
        }
    }

    /// Whether the index includes `commit` (the indexed marker is it or a descendant).
    pub(super) async fn is_indexed(&self, commit: &str) -> bool {
        match db::get_state(&self.pool, "indexed_head").await {
            Ok(Some(head)) => is_ancestor(&self.cfg.repo_dir, commit, &head).await.unwrap_or(false),
            _ => false,
        }
    }

    async fn replay_result(&self, rec: OpRecord, caller: &Caller, hash: &str, db_ok: bool) -> AppResult<MutationResult> {
        if rec.caller != caller.principal || rec.request_hash != hash {
            return Err(AppError::IdempotencyMismatch {
                message: format!(
                    "idempotency key {:?} was already used for a different request; use a new key for a new request",
                    rec.op_id
                ),
                operation_id: rec.op_id,
            });
        }
        let indexed = db_ok && self.is_indexed(&rec.commit).await;
        let deleted = rec.op_type == "delete";
        let id = match rec.path.as_deref() {
            Some(p) => Some(identity_ops::file_id_at(&self.cfg.repo_dir, &rec.commit, p, deleted).await),
            None => None,
        };
        let recipe = match (indexed && !deleted, rec.path.as_deref()) {
            (true, Some(p)) => self.detail_at(p).await.ok(),
            _ => None,
        };
        let diagnostic = match (&rec.path, indexed && !deleted && recipe.as_ref().is_none_or(|r| r.summary.stale)) {
            (Some(p), true) => diagnostic_for(&self.pool, p).await,
            _ => None,
        };
        Ok(MutationResult {
            operation_id: rec.op_id,
            outcome: outcome_of(indexed),
            indexed,
            changed: true,
            replayed: true,
            commit: Some(rec.commit),
            path: rec.path,
            id,
            revision: rec.revision,
            recipe,
            indexable: diagnostic.is_none(),
            diagnostic,
            warnings: vec![],
        })
    }

    async fn unchanged_result(&self, op_id: String, path: String, revision: Option<String>, base: &str, db_ok: bool) -> AppResult<MutationResult> {
        let indexed = db_ok && self.is_indexed(base).await;
        let id = identity_ops::file_id_at(&self.cfg.repo_dir, base, &path, false).await;
        let recipe = if db_ok { self.detail_at(&path).await.ok() } else { None };
        Ok(MutationResult {
            operation_id: op_id,
            outcome: outcome_of(indexed),
            indexed,
            changed: false,
            replayed: false,
            commit: None,
            path: Some(path),
            id: Some(id),
            revision,
            recipe,
            indexable: true,
            diagnostic: None,
            warnings: vec![],
        })
    }

    /// [`Self::index_after_push`], releasing the repository lock as soon as the work is
    /// planned: the index transaction and the pauses between attempts run without it, as
    /// [`Self::sync_inner`] does. `commit` is the pushed commit (HEAD of the clone under
    /// `repo`), so HEAD is not read again. A retry (an error, or a marker another writer
    /// moved) takes the lock again only to plan, from `origin/<branch>` (published commits
    /// only: a later writer may have left an unpushed commit at HEAD as evidence).
    pub(super) async fn index_after_push_releasing(&self, repo: LockedRepo<'_>, commit: &str) -> bool {
        let mut first = Some((repo, commit.to_string()));
        for attempt in 1..=INDEX_ATTEMPTS {
            match self.index_released_once(first.take()).await {
                Ok(_) => return true,
                Err(e) => {
                    tracing::warn!(attempt, error = %e, "indexing after a confirmed push failed; the write is saved");
                    if db_down(&e) || attempt == INDEX_ATTEMPTS {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(150 * attempt as u64)).await;
                }
            }
        }
        false
    }

    /// One attempt of [`Self::index_after_push_releasing`]: plan under the lock (`first`: the
    /// lock still held and the commit to plan for; else the lock is taken again and the plan
    /// is made for `origin/<branch>`), then apply without it. Plans again when another writer
    /// moved the marker in between.
    async fn index_released_once(&self, mut first: Option<(LockedRepo<'_>, String)>) -> AppResult<SyncReport> {
        for _ in 0..5 {
            let plan = {
                let (repo, head) = match first.take() {
                    Some((r, h)) => (r, h),
                    None => {
                        let r = self.git.lock().await?;
                        let h = r.remote_head().await?;
                        (r, h)
                    }
                };
                let planned = self.plan_locked(&repo, false, Some(head)).await?;
                drop(repo);
                match planned {
                    super::Planned::UpToDate(r) => return Ok(r),
                    super::Planned::Work(p) => p,
                }
            };
            if let Some(r) = self.apply_plan(&plan).await? {
                return Ok(r);
            }
            tracing::info!("index marker moved while indexing after a push; planning again");
        }
        Err(AppError::Internal("the index marker kept moving while indexing after a push; try again".into()))
    }

    /// Index from the pushed HEAD (rows and marker in one transaction, done by the indexing
    /// code), retried a bounded number of times. Returns whether the index caught up.
    pub(super) async fn index_after_push(&self, repo: &LockedRepo<'_>) -> bool {
        for attempt in 1..=INDEX_ATTEMPTS {
            match self.reindex_locked(repo, false).await {
                Ok(_) => return true,
                Err(e) => {
                    tracing::warn!(attempt, error = %e, "indexing after a confirmed push failed; the write is saved");
                    if db_down(&e) || attempt == INDEX_ATTEMPTS {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(150 * attempt as u64)).await;
                }
            }
        }
        false
    }

    // ----- operation status -----------------------------------------------------------

    /// Resolve an operation id (from a "pending" or "unknown" response) against the cache
    /// and Git. Fetches the remote when the cache does not know the id.
    pub async fn operation_status(&self, op_id: &str) -> AppResult<OperationStatus> {
        validate_idempotency_key(op_id)?;
        let mut db_ok = true;
        let cached = match self.cached_operation(op_id).await {
            Ok(r) => r,
            Err(e) => {
                db_ok = !db_down(&e);
                None
            }
        };
        let (rec, unreachable) = match cached {
            Some(r) => (Some(r), None),
            None => {
                let mut last = LAST_STATUS_FETCH.lock().await;
                if let Some(t) = *last {
                    let since = t.elapsed();
                    if since < STATUS_FETCH_SPACING {
                        tokio::time::sleep(STATUS_FETCH_SPACING - since).await;
                    }
                }
                let repo = self.git.lock().await?;
                let unreachable = repo.fetch().await.err().map(|e| e.to_string());
                *last = Some(std::time::Instant::now());
                drop(last);
                let rec = self.find_operation_record(&repo, op_id, &mut db_ok, true).await?;
                (rec, unreachable)
            }
        };
        let blank = |status: &str, message: String| OperationStatus {
            operation_id: op_id.to_string(),
            status: status.into(),
            outcome: status.into(),
            indexed: false,
            op_type: None,
            commit: None,
            committed_at: None,
            path: None,
            id: None,
            revision: None,
            message: Some(message),
        };
        Ok(match (rec, unreachable) {
            (Some(rec), _) => {
                let indexed = db_ok && self.is_indexed(&rec.commit).await;
                let id = match rec.path.as_deref() {
                    Some(p) => Some(identity_ops::file_id_at(&self.cfg.repo_dir, &rec.commit, p, rec.op_type == "delete").await),
                    None => None,
                };
                OperationStatus {
                    operation_id: rec.op_id,
                    status: "saved".into(),
                    outcome: if indexed { "saved_indexed" } else { "saved_index_pending" }.into(),
                    indexed,
                    op_type: Some(rec.op_type),
                    commit: Some(rec.commit),
                    committed_at: Some(rec.committed_at),
                    id,
                    path: rec.path,
                    revision: rec.revision,
                    message: None,
                }
            }
            (None, Some(e)) => blank("unknown", format!("the recipe repository cannot be reached to check this operation: {e}")),
            (None, None) => blank(
                "not_saved",
                format!(
                    "no commit with this operation id is on the remote (searched the last {OP_REPLAY_WINDOW_DAYS} days); \
                     it was not saved, and retrying with the same idempotency key is safe"
                ),
            ),
        })
    }

    // ----- helpers for the multi-file operations (service/bulk.rs) ------------------------
    // service/bulk.rs and service/images.rs reuse this module's lock/fetch/replay/push/outcome
    // machinery: those functions are `pub(super)`.

    /// Push and classify: `Some(commit)` published, `None` rejected because the remote
    /// advanced (nothing published; the clone is at the freshly fetched remote head).
    pub(super) async fn bulk_push(&self, repo: &LockedRepo<'_>, commit: &str, op_id: &str) -> AppResult<Option<String>> {
        Ok(match self.push_classified(repo, commit, op_id).await? {
            Pushed::Published(c) => Some(c),
            Pushed::Rejected => None,
        })
    }
}

// ----- content the index can store -------------------------------------------------------------

/// Refuse, before anything is committed, content the server knows in advance it cannot
/// index: a NUL byte (Postgres text cannot store it) or a file larger than
/// `INDEX_MAX_FILE_BYTES`. Saving such a file would publish a recipe that no read can show.
/// (Failures that cannot be known in advance are reported after the save: see
/// `MutationResult::indexable` and `diagnostic`.)
pub fn validate_indexable(source: &str, max_bytes: u64) -> AppResult<()> {
    validate_indexable_parsed(source, max_bytes).map(|_| ())
}

/// [`validate_indexable`], returning the parse of `source` it made, so the caller does not
/// parse the same text again.
pub(crate) fn validate_indexable_parsed(source: &str, max_bytes: u64) -> AppResult<cooklang::Recipe> {
    indexable_parse(source, max_bytes).map_err(|why| AppError::BadRequest(format!("{why}. Nothing was saved")))
}

/// Why the index could not store `source` (the final text that would be committed), or
/// `None`. The checks single-recipe create and update run before committing, also used per
/// file by imports:
/// * a NUL byte in the text,
/// * text larger than `INDEX_MAX_FILE_BYTES`,
/// * a NUL character in any parsed value (it can reach the index without a NUL byte in the
///   text, through a YAML escape such as `title: "A\0B"`; Postgres text cannot hold it).
pub fn indexable_problem(source: &str, max_bytes: u64) -> Option<String> {
    indexable_parse(source, max_bytes).err()
}

/// [`indexable_problem`] as a result: the parse of `source` when the index can store it.
fn indexable_parse(source: &str, max_bytes: u64) -> Result<cooklang::Recipe, String> {
    if let Some(at) = source.find('\0') {
        return Err(format!("the recipe text contains a NUL byte (at offset {at}), which cannot be indexed; remove it"));
    }
    if source.len() as u64 > max_bytes {
        return Err(format!("the recipe is {} bytes; the limit is {max_bytes} bytes (INDEX_MAX_FILE_BYTES)", source.len()));
    }
    let parsed = cooklang::parse(source);
    let json = serde_json::to_string(&parsed).unwrap_or_default();
    if json.contains("\\u0000") {
        return Err(
            "a value in the recipe contains a NUL character (for example a YAML escape such as \"\\0\" in the front matter), \
             which cannot be indexed; remove it"
                .to_string(),
        );
    }
    Ok(parsed)
}

/// Add or remove one tag/category on one file with the lossless metadata editor (the same
/// editor the multi-file operations use). Returns the new text (equal to `text` when nothing
/// changes). Metadata the editor cannot change safely (malformed front matter, duplicate keys,
/// unsupported values) is a 422 naming the problem, never a silent "nothing changed"; the
/// result is re-parsed and must show exactly the intended change in the index's view.
fn edit_one_label(path: &str, text: &str, kind: &str, name: &str, add: bool) -> AppResult<String> {
    use crate::metadata_edit as me;
    let key = if kind == "category" { me::CATEGORIES } else { me::TAGS };
    let what = if kind == "category" { "category" } else { "tag" };
    let not_editable = |why: String| AppError::Unprocessable {
        message: format!(
            "cannot {} the {what} {name:?} {} {path}: {why}. Nothing was changed; fix the file's metadata (for example with a whole-text update) and try again",
            if add { "add" } else { "remove" },
            if add { "to" } else { "from" },
        ),
        reason: "metadata_not_editable",
        path: Some(path.to_string()),
    };
    let new = if add { me::add_list_value(text, &key, name) } else { me::remove_list_value(text, &key, name) }.map_err(|e| not_editable(e.to_string()))?;
    let seen = |t: &str| -> AppResult<Vec<String>> {
        let r = cooklang::parse(t);
        let d = r.derive(path);
        Ok(if kind == "category" { d.categories } else { d.tags })
    };
    let has = |v: &[String]| v.iter().any(|x| x.trim().eq_ignore_ascii_case(name.trim()));
    let after = seen(&new)?;
    if add != has(&after) {
        return Err(not_editable(format!(
            "after the edit the recipe would {} the {what}, so the editor cannot make this change reliably",
            if add { "still not have" } else { "still have" }
        )));
    }
    Ok(new)
}

/// The diagnostic recorded for `path`, if indexing it failed (best effort).
async fn diagnostic_for(pool: &db::Pool, path: &str) -> Option<IndexDiagnostic> {
    db::list_diagnostics(pool).await.ok()?.into_iter().find(|d| d.path == path && d.severity == "error")
}

fn check_expected(expected: Option<&str>, current: Option<&str>, path: &str, op_id: &str) -> AppResult<()> {
    let Some(expected) = expected else {
        return if current.is_some() { Ok(()) } else { Err(AppError::NotFound(format!("recipe {path} not found"))) };
    };
    let details = |reason: &str| ConflictDetails {
        reason: reason.into(),
        path: Some(path.to_string()),
        expected_revision: Some(expected.to_string()),
        current_revision: current.map(str::to_string),
        operation_id: Some(op_id.to_string()),
        ..Default::default()
    };
    match current {
        None => Err(AppError::stale(format!("{path} was deleted after you loaded it; nothing was changed"), details("deleted"))),
        Some(cur) if cur != expected => Err(AppError::stale(
            format!("{path} was changed after you loaded it (your revision {expected}, current {cur}); reload it and apply your edit again"),
            details("revision_mismatch"),
        )),
        Some(_) => Ok(()),
    }
}

/// Path and resulting revision of the single recipe file a commit changed (both `None`
/// for commits that touch several recipe files or none).
async fn single_path_of(repo: &LockedRepo<'_>, commit: &str) -> (Option<String>, Option<String>) {
    let changes = repo.commit_changes(commit).await.unwrap_or_default();
    let cooks: Vec<&Change> = changes
        .iter()
        .filter(|c| match c {
            Change::Added(p) | Change::Modified(p) | Change::Deleted(p) => p.ends_with(".cook"),
        })
        .collect();
    match cooks.as_slice() {
        [Change::Deleted(p)] => (Some(p.clone()), None),
        [Change::Added(p) | Change::Modified(p)] => (Some(p.clone()), repo.blob_sha_at(commit, p).await.ok().flatten()),
        _ => (None, None),
    }
}

pub(super) async fn repo_commit_time(repo: &LockedRepo<'_>, commit: &str) -> DateTime<Utc> {
    // a commit this hold made: its time was read with its sha
    if let Some(t) = repo.known_commit_time(commit).and_then(|t| Utc.timestamp_opt(t, 0).single()) {
        return t;
    }
    match super::git_output(repo.dir(), &["log", "-1", "--format=%ct", commit]).await {
        Ok((true, out)) => String::from_utf8_lossy(&out).trim().parse::<i64>().ok().and_then(|t| Utc.timestamp_opt(t, 0).single()).unwrap_or_else(Utc::now),
        _ => Utc::now(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_revisions() {
        assert!(validate_idempotency_key("2f0c3a1e-aaaa-bbbb-cccc-123456789abc").is_ok());
        assert!(validate_idempotency_key("").is_err());
        assert!(validate_idempotency_key("has space").is_err());
        assert!(validate_idempotency_key(&"k".repeat(129)).is_err());
        assert_eq!(normalize_revision(Some(" W/\"ABC\" ")).as_deref(), Some("abc"));
        assert_eq!(normalize_revision(Some("  ")), None);
    }

    #[test]
    fn request_hash_covers_every_part() {
        let p = json!({ "source": "x" });
        let a = request_hash("update", "r", &p, Some("1"));
        assert_eq!(a, request_hash("update", "r", &p, Some("1")));
        assert_ne!(a, request_hash("update", "r", &p, Some("2")));
        assert_ne!(a, request_hash("update", "s", &p, Some("1")));
        assert_ne!(a, request_hash("delete", "r", &p, Some("1")));
        assert_ne!(a, request_hash("update", "r", &json!({ "source": "y" }), Some("1")));
    }
}
