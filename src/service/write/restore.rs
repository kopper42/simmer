//! Restoring an old version of a recipe: the file as of an earlier commit is written as a
//! new commit through the single-recipe write flow (revision check, trailers with op type
//! `restore`, idempotency, push, indexing). History is never rewritten.
//!
//! * The recipe keeps the id it has now: the old text gets the current `id` (or loses one the
//!   current file does not have).
//! * Pictures the old text references that are not in the repository at the fetched head are
//!   brought back from the old commit, with their thumbnails, in the same commit. A picture in
//!   neither place is refused (`422 missing_pictures`) unless the request asks to drop those
//!   references from the text.

use std::collections::HashSet;

use serde_json::json;

use super::{check_expected, normalize_revision, request_hash, stem, validate_indexable, Applied, OpSpec, Target};
use crate::cooklang;
use crate::error::{AppError, AppResult};
use crate::git::LockedRepo;
use crate::images::{self, PicturePath};
use crate::metadata_edit as me;
use crate::models::*;
use crate::service::history::{commit_time, find_version};
use crate::service::AppService;

const IMAGES_LIST: me::ListKey<'static> = me::ListKey { canonical: "images", aliases: &["images"] };
const SOURCES_LIST: me::ListKey<'static> = crate::service::SOURCES_LIST;

/// What the last attempt of a restore did with pictures.
#[derive(Debug, Clone, Default)]
pub(in crate::service) struct RestoreNotes {
    /// The full sha of the restored commit.
    pub commit: String,
    pub restored: Vec<String>,
    pub dropped: Vec<String>,
}

fn meta_problem(path: &str, e: me::MetaError) -> AppError {
    AppError::Unprocessable { message: format!("cannot restore this version: {e}"), reason: "metadata_not_editable", path: Some(path.to_string()) }
}

/// `old` with the recipe id `current` has (or with no id when `current` has none).
fn keep_current_id(path: &str, current: &str, old: &str) -> AppResult<String> {
    let cur = me::get_recipe_id(current).ok().flatten();
    let was = me::get_recipe_id(old).ok().flatten();
    match (cur, was) {
        (Some(a), Some(b)) if a == b => Ok(old.to_string()),
        (Some(a), _) => match me::set_recipe_id(old, &a, true) {
            Err(me::MetaError::MetaLinesOnly) => me::move_meta_lines_to_front_matter(old).and_then(|t| me::set_recipe_id(&t, &a, true)).map_err(|e| meta_problem(path, e)),
            r => r.map_err(|e| meta_problem(path, e)),
        },
        (None, Some(_)) => me::remove_recipe_id(old).map_err(|e| meta_problem(path, e)),
        (None, None) => Ok(old.to_string()),
    }
}

/// `text` without the step tokens (`[- image: <p> -]`, `-- image: <p>`) naming `p`.
fn strip_tokens(text: &str, p: &str) -> String {
    let mut out_lines: Vec<String> = vec![];
    for line in text.split_inclusive('\n') {
        let (body, nl) = match line.strip_suffix('\n') {
            Some(b) => (b, "\n"),
            None => (line, ""),
        };
        let t = body.trim();
        if let Some(rest) = t.strip_prefix("--")
            && images::comment_picture(rest) == Some(p)
        {
            continue; // the whole line is the token
        }
        let mut kept = String::new();
        let mut rest = body;
        let mut removed = false;
        while let Some(o) = rest.find("[-") {
            let after = &rest[o + 2..];
            let Some(c) = after.find("-]") else { break };
            if images::comment_picture(&after[..c]) == Some(p) {
                kept.push_str(&rest[..o]);
                removed = true;
            } else {
                kept.push_str(&rest[..o + 2 + c + 2]);
            }
            rest = &after[c + 2..];
        }
        kept.push_str(rest);
        if removed {
            if kept.trim().is_empty() {
                continue;
            }
            kept = kept.trim_end().to_string();
        }
        out_lines.push(format!("{kept}{nl}"));
    }
    out_lines.concat()
}

/// `text` without any reference to the pictures in `drop`: the main picture (and its
/// `image_generated` mark), gallery entries, original pictures (`source_images`) and step
/// tokens.
fn drop_references(path: &str, text: &str, drop: &[String]) -> AppResult<String> {
    let mut out = text.to_string();
    for p in drop {
        let pics = images::pictures_of_text(&out);
        if pics.main.as_deref() == Some(p.as_str()) {
            out = me::remove(&out, "image").map_err(|e| meta_problem(path, e))?;
            out = me::remove(&out, images::GENERATED_KEY).map_err(|e| meta_problem(path, e))?;
        }
        if pics.gallery.contains(p) {
            out = me::remove_list_value(&out, &IMAGES_LIST, p).map_err(|e| meta_problem(path, e))?;
        }
        if pics.sources.contains(p) {
            out = me::remove_list_value(&out, &SOURCES_LIST, p).map_err(|e| meta_problem(path, e))?;
            // an emptied list goes away rather than staying as `source_images: []`
            if me::list(&out, &SOURCES_LIST).is_ok_and(|l| l.is_empty()) {
                out = me::remove(&out, images::SOURCES_KEY).map_err(|e| meta_problem(path, e))?;
            }
        }
        out = strip_tokens(&out, p);
    }
    let left: Vec<String> = images::pictures_of_text(&out).all().into_iter().filter(|r| drop.contains(r)).collect();
    if !left.is_empty() {
        return Err(AppError::MissingPictures {
            message: format!("the references to {} could not be removed from the old version; nothing was restored", left.join(", ")),
            pictures: left,
        });
    }
    Ok(out)
}

/// The pictures an old text references, as seen from the fetched head `base` and the commit
/// the text comes from (`from`): present at the head, restorable from `from`, or found
/// nowhere. Shared by restoring a version and restoring a deleted recipe.
pub(super) struct OldPictures {
    from: String,
    head_tree: std::collections::HashMap<String, crate::git::TreeEntry>,
    old_tree: std::collections::HashMap<String, crate::git::TreeEntry>,
    to_restore: Vec<PicturePath>,
    missing: Vec<String>,
}

impl OldPictures {
    pub(super) async fn plan(repo: &LockedRepo<'_>, base: &str, from: &str, text: &str) -> AppResult<Self> {
        let head_tree = repo.ls_tree_pictures(base).await?;
        let old_tree = repo.ls_tree_pictures(from).await?;
        let mut to_restore: Vec<PicturePath> = vec![];
        let mut missing: Vec<String> = vec![];
        for r in images::pictures_of_text(text).all() {
            let Some(pp) = PicturePath::parse(&r) else { continue };
            if head_tree.contains_key(&r) {
                continue; // present (a non-regular entry is refused by the picture check)
            }
            if old_tree.get(&r).is_some_and(|e| e.is_regular_file()) {
                to_restore.push(pp);
            } else {
                missing.push(r);
            }
        }
        Ok(Self { from: from.to_string(), head_tree, old_tree, to_restore, missing })
    }

    /// `text` unchanged when no picture is missing; otherwise 422 `missing_pictures`, or with
    /// `drop_missing` the text without those references and the list of what was dropped.
    /// `what` names the text in the message ("this version").
    pub(super) fn refuse_or_drop(&self, path: &str, text: String, drop_missing: bool, what: &str) -> AppResult<(String, Vec<String>)> {
        if self.missing.is_empty() {
            return Ok((text, vec![]));
        }
        if !drop_missing {
            return Err(AppError::MissingPictures {
                message: format!(
                    "{what} references {} picture(s) that are neither in the repository nor in that commit: {}. Nothing was restored; \
                     send drop_missing_pictures: true to restore it without them",
                    self.missing.len(),
                    self.missing.join(", ")
                ),
                pictures: self.missing.clone(),
            });
        }
        Ok((drop_references(path, &text, &self.missing)?, self.missing.clone()))
    }

    /// Write the restorable pictures and, unless the head has one, their thumbnails of that
    /// time to the work tree. A file whose content does not match its name is skipped (the
    /// picture check then refuses the reference). Returns the pictures written (for
    /// `stage_pictures_with`) and every file written, sorted.
    pub(super) async fn bring_back(&self, repo: &LockedRepo<'_>) -> AppResult<(HashSet<String>, Vec<String>)> {
        let full = &self.from;
        let (head_tree, old_tree) = (&self.head_tree, &self.old_tree);
        let mut restored: HashSet<String> = HashSet::new();
        let mut restored_list: Vec<String> = vec![];
        for pp in &self.to_restore {
            let r = pp.repo_path();
            let Some(bytes) = repo.read_bytes_at(full, &r).await? else { continue };
            if bytes.len() as u64 > images::MAX_PICTURE_BLOB_BYTES || images::content_hash(&bytes) != pp.hash || images::sniff(&bytes) != Some(pp.media_type) {
                tracing::warn!(picture = %r, commit = %full, "an old picture file does not match its name; not restored");
                continue; // the picture check refuses the reference (image_not_found)
            }
            repo.write_picture(&r, &bytes).await?;
            restored.insert(r.clone());
            restored_list.push(r);
            // its thumbnails of that time, unless the head has one
            let head_has_thumb = head_tree.iter().any(|(p, e)| e.is_regular_file() && PicturePath::parse(p).is_some_and(|q| q.thumb && q.hash == pp.hash));
            if head_has_thumb {
                continue;
            }
            for (tp, e) in old_tree {
                let Some(q) = PicturePath::parse(tp) else { continue };
                if !q.thumb || q.hash != pp.hash || !e.is_regular_file() || head_tree.contains_key(tp) {
                    continue;
                }
                if let Some(tb) = repo.read_bytes_at(full, tp).await?
                    && tb.len() as u64 <= images::MAX_PICTURE_BLOB_BYTES
                    && images::sniff(&tb) == Some(q.media_type)
                {
                    repo.write_picture(tp, &tb).await?;
                    restored_list.push(tp.clone());
                }
            }
        }
        restored_list.sort();
        Ok((restored, restored_list))
    }
}

impl AppService {
    /// `POST /api/recipes/{id}/restore`: write the recipe as of `req.commit` as a new commit.
    pub async fn restore_recipe_opts(&self, reference: &str, req: RestoreRequest, opts: WriteOptions) -> AppResult<RestoreResult> {
        let reference = reference.trim().to_string();
        let commit = req.commit.trim().to_ascii_lowercase();
        if commit.is_empty() {
            return Err(AppError::BadRequest("`commit` is required: a commit from the recipe's history".into()));
        }
        let expected = normalize_revision(opts.expected_revision.as_deref().or(req.expected_revision.as_deref()));
        let hash = request_hash("restore", &reference, &json!({ "commit": commit, "drop_missing_pictures": req.drop_missing_pictures }), expected.as_deref());
        let notes: std::sync::Arc<std::sync::Mutex<RestoreNotes>> = Default::default();
        let spec = OpSpec {
            op_type: "restore",
            request_hash: hash,
            expected,
            target: Target::Restore { reference, commit: commit.clone(), drop_missing: req.drop_missing_pictures, notes: notes.clone() },
        };
        let result = self.run_single(spec, opts.idempotency_key).await?;
        let notes = notes.lock().map(|n| n.clone()).unwrap_or_default();
        let result = self.with_warnings(result).await;
        let unchanged = !result.changed;
        Ok(RestoreResult {
            unchanged,
            restored_from: if notes.commit.is_empty() { commit } else { notes.commit },
            restored_pictures: if unchanged { vec![] } else { notes.restored },
            dropped_pictures: if unchanged { vec![] } else { notes.dropped },
            result,
        })
    }

    /// The restore part of `check_and_apply`, at `base` (the fetched remote head).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn apply_restore(
        &self,
        repo: &LockedRepo<'_>,
        spec: &OpSpec,
        base: &str,
        op_id: &str,
        reference: &str,
        commit: &str,
        drop_missing: bool,
        notes: &std::sync::Mutex<RestoreNotes>,
    ) -> AppResult<Applied> {
        let path = self.resolve_target(repo, base, reference, spec.expected.as_deref(), op_id).await?;
        let file = repo.file_at(base, &path).await?;
        let current = file.sha.clone();
        check_expected(spec.expected.as_deref(), current.as_deref(), &path, op_id)?;
        let (full, versions, pos) = find_version(&repo.history_reader(), base, &path, commit).await?;
        let v = &versions[pos];
        let old = repo.read_file_at(&full, &v.path).await?.ok_or_else(|| AppError::NotFound(format!("{} is not in commit {full}", v.path)))?;
        let now = file.read(repo).await?.ok_or_else(|| AppError::NotFound(format!("recipe {reference} not found")))?;
        let mut text = keep_current_id(&path, &now, &old)?;

        // pictures: present at the head, restorable from the old commit, or missing
        let plan = OldPictures::plan(repo, base, &full, &text).await?;
        let (t, dropped) = plan.refuse_or_drop(&path, text, drop_missing, "this version")?;
        text = t;
        validate_indexable(&text, self.cfg.security.index_max_file_bytes)?;
        if text == now {
            *notes.lock().unwrap_or_else(|e| e.into_inner()) = RestoreNotes { commit: full, ..Default::default() };
            return Ok(Applied::NoChange { path, revision: current });
        }
        super::super::ensure_no_symlink(repo.dir(), &path)?;
        repo.write_file(&path, &text).await?;
        let (restored, restored_list) = plan.bring_back(repo).await?;
        let pictures = self.stage_pictures_with(repo, base, &path, Some(&now), Some(&text), &restored).await?;
        let title = cooklang::parse(&text).derive(&path).title.unwrap_or_else(|| stem(&path).to_string());
        let date = commit_time(v.committed_at).format("%Y-%m-%d");
        *notes.lock().unwrap_or_else(|e| e.into_inner()) = RestoreNotes { commit: full.clone(), restored: restored_list, dropped };
        Ok(Applied::Written { subject: format!("Restore recipe: {title} (version from {date})"), path, deleted: false, pictures })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_tokens_are_removed_and_other_text_kept() {
        let p = "images/ab/x.jpg";
        let text = "Mix it. [- image: images/ab/x.jpg -] Then rest.\n[- image: images/ab/x.jpg -]\n-- image: images/ab/x.jpg\nBake [- note -] well.\n";
        assert_eq!(strip_tokens(text, p), "Mix it.  Then rest.\nBake [- note -] well.\n");
        assert_eq!(strip_tokens("no newline [- image: images/ab/x.jpg -]", p), "no newline");
        assert_eq!(strip_tokens("Toast. [- image: images/ab/y.jpg -]\n", p), "Toast. [- image: images/ab/y.jpg -]\n", "another picture stays");
    }
}
