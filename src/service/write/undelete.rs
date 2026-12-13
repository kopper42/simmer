//! Restoring a deleted recipe: the file as it was just before the deleting commit (in that
//! commit's first parent) is written as a new commit through the single-recipe write flow
//! (trailers with op type `undelete`, idempotency, push, indexing). History is never
//! rewritten: no revert, no reset.
//!
//! * Under the lock, at the fetched head: the commit is an ancestor of the head and really
//!   deleted that `.cook` path (renames detected, as in the list).
//! * The target path (the old one, or `new_path`) must be free at the head, else 409
//!   `path_taken`.
//! * The recipe keeps its old persistent id unless a recipe at the head carries it; then, and
//!   for a file that had no usable id, it gets a new random id, as a new recipe does.
//! * Pictures: as restoring a version ([`OldPictures`]), from the commit before the deletion.

use serde_json::json;

use super::restore::OldPictures;
use super::{request_hash, stem, validate_indexable, Applied, OpSpec, Target};
use crate::cooklang;
use crate::error::{AppError, AppResult, ConflictDetails};
use crate::git::{safe_rel_path, LockedRepo, PathState};
use crate::identity::{self, DeclaredId};
use crate::models::*;
use crate::service::deleted::find_deletion;
use crate::service::AppService;

/// What the last attempt of an undelete did.
#[derive(Debug, Clone, Default)]
pub(in crate::service) struct UndeleteNotes {
    /// The full sha of the deleting commit.
    pub commit: String,
    pub id_kept: Option<bool>,
    pub restored: Vec<String>,
    pub dropped: Vec<String>,
}

/// A recipe path from a request: trimmed, without a leading `/`, safe and ending in `.cook`.
fn clean_path(p: &str, what: &str) -> AppResult<String> {
    let p = p.trim().trim_start_matches('/').to_string();
    if p.is_empty() {
        return Err(AppError::BadRequest(format!("`{what}` is required: a repository path ending in .cook")));
    }
    safe_rel_path(&p).map_err(|e| AppError::BadRequest(format!("`{what}`: {e}")))?;
    Ok(p)
}

impl AppService {
    /// `POST /api/admin/deleted/restore`: write the recipe `req.commit` deleted at `req.path`
    /// back as a new commit.
    pub async fn undelete_recipe_opts(&self, req: UndeleteRequest, opts: WriteOptions) -> AppResult<UndeleteResult> {
        let commit = req.commit.trim().to_ascii_lowercase();
        if commit.is_empty() {
            return Err(AppError::BadRequest("`commit` is required: the commit that deleted the recipe".into()));
        }
        let path = clean_path(&req.path, "path")?;
        let new_path = match req.new_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => Some(clean_path(p, "new_path")?),
            None => None,
        };
        let hash = request_hash("undelete", &path, &json!({ "commit": commit, "new_path": new_path, "drop_missing_pictures": req.drop_missing_pictures }), None);
        let notes: std::sync::Arc<std::sync::Mutex<UndeleteNotes>> = Default::default();
        let spec = OpSpec {
            op_type: "undelete",
            request_hash: hash,
            expected: None,
            target: Target::Undelete { commit: commit.clone(), path: path.clone(), new_path, drop_missing: req.drop_missing_pictures, notes: notes.clone() },
        };
        let result = self.run_single(spec, opts.idempotency_key).await?;
        let notes = notes.lock().map(|n| n.clone()).unwrap_or_default();
        let result = self.with_warnings(result).await;
        let replayed = result.replayed;
        Ok(UndeleteResult {
            restored_from: if notes.commit.is_empty() { commit } else { notes.commit },
            deleted_path: path,
            id_kept: if replayed { None } else { notes.id_kept },
            restored_pictures: if replayed { vec![] } else { notes.restored },
            dropped_pictures: if replayed { vec![] } else { notes.dropped },
            result,
        })
    }

    /// The undelete part of `check_and_apply`, at `base` (the fetched remote head).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn apply_undelete(
        &self,
        repo: &LockedRepo<'_>,
        base: &str,
        op_id: &str,
        commit: &str,
        path: &str,
        new_path: Option<&str>,
        drop_missing: bool,
        notes: &std::sync::Mutex<UndeleteNotes>,
    ) -> AppResult<Applied> {
        let reader = repo.history_reader();
        let (deletion, parent) = find_deletion(&reader, base, commit, path).await?;
        let bytes = reader.read_bytes_at(&parent, path).await?.ok_or_else(|| AppError::NotFound(format!("{path} is not in commit {parent}")))?;
        let old = String::from_utf8(bytes).map_err(|_| AppError::Unprocessable {
            message: format!("the deleted file {path} is not valid UTF-8 text; restore it by hand"),
            reason: "invalid_utf8",
            path: Some(path.to_string()),
        })?;

        // the target path must be free at the head
        let target = new_path.unwrap_or(path).to_string();
        let taken = match repo.path_state_at(base, &target).await? {
            PathState::Absent => None,
            PathState::File(sha) => Some((sha, String::new())),
            PathState::NotRegular(e) => Some((e.sha.clone(), format!(" (as {}, not a regular file)", e.describe()))),
        };
        if let Some((cur, what)) = taken {
            let hint = if new_path.is_some() { "choose another new_path" } else { "send new_path to restore it under another name" };
            return Err(AppError::stale(
                format!("{target} already exists{what}; nothing was restored, {hint}"),
                ConflictDetails { reason: "path_taken".into(), path: Some(target), current_revision: Some(cur), operation_id: Some(op_id.to_string()), ..Default::default() },
            ));
        }

        // the id: the old one unless a recipe at the head carries it, else a new one
        let tree = repo.ls_tree_cook(base).await?;
        let keep = match identity::declared_id(&old) {
            DeclaredId::Valid(u) => crate::service::ids::persistent_claimants_at(repo.dir(), base, &tree, &u).await?.is_empty(),
            _ => false,
        };
        let mut text = old.clone();
        if !keep {
            let id = uuid::Uuid::new_v4();
            text = identity::assign_text(&old, &id, true, true)
                .map(|(t, _)| t)
                .map_err(|why| AppError::Unprocessable { message: format!("cannot give the restored recipe a new id: {why}"), reason: "metadata_not_editable", path: Some(target.clone()) })?;
            self.ensure_id_unused(repo, base, &id, op_id).await?;
        }

        // pictures: present at the head, restorable from the commit before the deletion, or missing
        let plan = OldPictures::plan(repo, base, &parent, &text).await?;
        let (t, dropped) = plan.refuse_or_drop(&target, text, drop_missing, "the deleted recipe")?;
        text = t;
        validate_indexable(&text, self.cfg.security.index_max_file_bytes)?;
        crate::service::ensure_no_symlink(repo.dir(), &target)?;
        repo.write_file(&target, &text).await?;
        let (restored, restored_list) = plan.bring_back(repo).await?;
        let pictures = self.stage_pictures_with(repo, base, &target, None, Some(&text), &restored).await?;
        let title = cooklang::parse(&text).derive(&target).title.unwrap_or_else(|| stem(&target).to_string());
        *notes.lock().unwrap_or_else(|e| e.into_inner()) = UndeleteNotes { commit: deletion.commit, id_kept: Some(keep), restored: restored_list, dropped };
        Ok(Applied::Written { subject: format!("Restore deleted recipe: {title}"), path: target, deleted: false, pictures })
    }
}
