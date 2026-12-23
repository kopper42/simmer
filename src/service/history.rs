//! The history of one recipe (reads): the commits that changed its file, the recipe as of one
//! of them, and the diff a commit made. Everything is read from Git objects at the indexed
//! commit, without the repository lock ([`HistoryReader`]: objects never change, so a write,
//! fetch or reset running meanwhile cannot change what is read), and the log is read only as
//! far as the answer needs. Restoring a version is a write and lives in
//! `service/write/restore.rs`; it uses [`find_version`] under its lock.

use chrono::{DateTime, TimeZone, Utc};

use super::AppService;
use crate::cooklang;
use crate::db;
use crate::error::{AppError, AppResult};
use crate::git::{FileVersion, HistoryReader, HistoryStop};
use crate::images;
use crate::models::*;

/// Default and largest page of `GET /api/recipes/{id}/history`.
pub const HISTORY_DEFAULT_LIMIT: usize = 50;
pub const HISTORY_MAX_LIMIT: usize = 200;
/// Largest old version (or deleted recipe) read for display; a larger blob is answered as
/// not found rather than read into memory.
pub(crate) const VERSION_READ_MAX: u64 = 64 * 1024 * 1024;

pub(crate) fn commit_time(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(secs, 0).single().unwrap_or_default()
}

fn entry_of(v: &FileVersion) -> HistoryEntry {
    let (created_by, op_type) = v.trailers();
    HistoryEntry {
        commit: v.commit.clone(),
        time: commit_time(v.committed_at),
        subject: v.subject().to_string(),
        created_by,
        op_type,
        revision: v.blob.clone(),
        path: v.path.clone(),
    }
}

/// The identity fields of a detail built from old text ([`AppService::detail_of_text`]).
pub(crate) struct DetailIdentity {
    pub id: uuid::Uuid,
    pub id_source: String,
    pub id_status: String,
    pub id_conflict_paths: Vec<String>,
    pub created_at: DateTime<Utc>,
}

pub(crate) fn version_info(v: &FileVersion) -> VersionInfo {
    let (created_by, op_type) = v.trailers();
    VersionInfo { commit: v.commit.clone(), time: commit_time(v.committed_at), subject: v.subject().to_string(), created_by, op_type }
}

/// The version of the file at `path` in `tip` that `commit` (user input) made: 404 unless
/// `commit` names an ancestor of `tip` that changed the file. The history is read up to that
/// version (all of it when `commit` did not change the file), so `versions[pos]` is the last
/// one returned.
pub(crate) async fn find_version(repo: &HistoryReader<'_>, tip: &str, path: &str, commit: &str) -> AppResult<(String, Vec<FileVersion>, usize)> {
    let full = repo.resolve_history_commit(commit, tip).await?;
    let versions = repo.file_history_until(tip, path, HistoryStop::After { commit: &full, then: 0 }).await?;
    let pos = versions
        .iter()
        .position(|v| v.commit == full)
        .ok_or_else(|| AppError::NotFound(format!("commit {} did not change the recipe {path}", &full[..12.min(full.len())])))?;
    Ok((full, versions, pos))
}

impl AppService {
    /// The commit the index reflects (the recipe paths of the index are valid there), else
    /// the clone's HEAD. Resolving the indexed commit reads objects only; `HEAD` is read under
    /// the repository lock, because a write moves it before it is done (a commit that is not
    /// pushed yet, then a reset), and the lock is what keeps those states from being seen.
    pub(crate) async fn history_tip(&self, repo: &HistoryReader<'_>) -> AppResult<String> {
        if let Some(h) = db::get_state(&self.pool, "indexed_head").await?.filter(|h| !h.is_empty())
            && let Ok(c) = repo.resolve_commit(&h).await
        {
            return Ok(c);
        }
        let locked = self.git.lock().await?;
        let head = locked.resolve_commit("HEAD").await?;
        drop(locked);
        repo.note_commit(&head);
        Ok(head)
    }

    async fn history_link(&self, reference: &str) -> AppResult<RecipeLink> {
        let path = db::resolve(&self.pool, reference).await?;
        db::recipe_links(&self.pool, std::slice::from_ref(&path))
            .await?
            .remove(&path)
            .ok_or_else(|| AppError::NotFound(format!("recipe {reference} not found")))
    }

    /// `GET /api/recipes/{id}/history`: the commits that changed the recipe's file, newest
    /// first, following renames. The log is read from the tip (where `recipe.path` is the
    /// file's path) and stopped after the page and one more version (which sets `has_more`).
    pub async fn recipe_history(&self, reference: &str, q: HistoryQuery) -> AppResult<RecipeHistory> {
        // a few history reads at once (src/overload.rs): each forks git
        let _slot = crate::overload::HISTORY_READS.enter().await?;
        let recipe = self.history_link(reference).await?;
        let limit = q.limit.unwrap_or(HISTORY_DEFAULT_LIMIT).clamp(1, HISTORY_MAX_LIMIT);
        let repo = self.git.history_reader();
        let tip = self.history_tip(&repo).await?;
        let before = match q.before.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(b) => Some((b, repo.resolve_history_commit(b, &tip).await?)),
        };
        let until = match &before {
            None => HistoryStop::Count(limit + 1),
            Some((_, full)) => HistoryStop::After { commit: full, then: limit + 1 },
        };
        let versions = repo.file_history_until(&tip, &recipe.path, until).await?;
        let start = match &before {
            None => 0,
            Some((b, full)) => versions
                .iter()
                .position(|v| v.commit == *full)
                .map(|i| i + 1)
                .ok_or_else(|| AppError::NotFound(format!("commit {b:?} is not in this recipe's history")))?,
        };
        let page: Vec<HistoryEntry> = versions.iter().skip(start).take(limit).map(entry_of).collect();
        let has_more = versions.len() > start + page.len();
        Ok(RecipeHistory { recipe, versions: page, has_more })
    }

    /// `GET /api/recipes/{id}/history/{commit}`: the recipe as of `commit`, parsed from the
    /// file at that commit.
    pub async fn recipe_version(&self, reference: &str, commit: &str) -> AppResult<RecipeVersion> {
        // a commit that did not change the file reads its whole history: a few at once
        let _slot = crate::overload::HISTORY_READS.enter().await?;
        let path = db::resolve(&self.pool, reference).await?;
        let repo = self.git.history_reader();
        let tip = self.history_tip(&repo).await?;
        let (_, versions, pos) = find_version(&repo, &tip, &path, commit).await?;
        let v = versions[pos].clone();
        // the log named the version's blob: read it by sha from the shared `cat-file --batch`
        // workers (no `ls-tree`, no one-shot `cat-file`); not kept in the picture cache
        let text = match self.blobs.read(&v.blob, VERSION_READ_MAX, false).await? {
            Some(b) => String::from_utf8_lossy(&b).into_owned(),
            None => return Err(AppError::NotFound(format!("{} is not in commit {}", v.path, v.commit))),
        };
        let current = self.detail_at(&path).await?;
        self.version_detail(current, &v, text).await
    }

    /// `GET /api/recipes/{id}/history/{commit}?diff=true`: what `commit` changed in the file.
    pub async fn recipe_version_diff(&self, reference: &str, commit: &str) -> AppResult<VersionDiff> {
        let _slot = crate::overload::HISTORY_READS.enter().await?;
        let path = db::resolve(&self.pool, reference).await?;
        let repo = self.git.history_reader();
        let tip = self.history_tip(&repo).await?;
        let (_, versions, pos) = find_version(&repo, &tip, &path, commit).await?;
        let v = &versions[pos];
        let old = v.old_path.clone().unwrap_or_else(|| v.path.clone());
        let diff = repo.file_diff(&v.commit, &old, &v.path).await?;
        Ok(VersionDiff { commit: v.commit.clone(), path: v.path.clone(), old_path: v.old_path.clone(), diff })
    }

    /// Build the detail of an old version: the current recipe's identity (id, id status,
    /// created_at), everything else from `text`. Pictures are marked `available` when the
    /// index has the file (the picture route serves only those).
    async fn version_detail(&self, current: RecipeDetail, v: &FileVersion, text: String) -> AppResult<RecipeVersion> {
        let s = &current.summary;
        let ident = DetailIdentity { id: s.id, id_source: s.id_source.clone(), id_status: s.id_status.clone(), id_conflict_paths: s.id_conflict_paths.clone(), created_at: current.created_at };
        let detail = self.detail_of_text(ident, &v.path, &v.blob, &v.commit, v.committed_at, text).await?;
        Ok(RecipeVersion { revision: v.blob.clone(), version: version_info(v), detail })
    }

    /// The detail of the recipe text `text` (the file at `path`, blob `blob`, as of `commit`
    /// made at `committed_at`) with the identity fields `ident`: what [`Self::version_detail`]
    /// shows of an old version and the deleted-recipe preview of a deleted one.
    pub(crate) async fn detail_of_text(&self, ident: DetailIdentity, path: &str, blob: &str, commit: &str, committed_at: i64, text: String) -> AppResult<RecipeDetail> {
        let recipe = cooklang::parse(&text);
        let d = recipe.derive(path);
        let pics = images::pictures_of(&recipe);
        let info = db::picture_info(&self.pool, &pics.all()).await?;
        let mark = |mut r: images::ImageRef| {
            r.available = Some(info.contains_key(&r.path));
            r
        };
        let mut steps = recipe.steps_with_pictures(&pics);
        images::resolve_steps(&mut steps, &info);
        for s in &mut steps {
            for r in &mut s.images {
                r.available = Some(info.contains_key(&r.path));
            }
        }
        let mut ingredients: Vec<IngredientView> = recipe.ingredients().into_iter().map(Into::into).collect();
        if let Err(e) = super::ref_check::link_references(&self.pool, path, &mut ingredients).await {
            tracing::warn!(path = %path, error = %e, "recipe references of an old version could not be resolved");
        }
        let image = pics.main.as_deref().map(|m| {
            let mut r = images::resolve_one(m, &info);
            r.generated = pics.main_generated;
            mark(r)
        });
        let slug = super::write::stem(path).to_string();
        // what this version's front matter says, by the indexer's rule (not the current row's)
        let adapted_from_id = crate::draft::adapted_from_id(&recipe.metadata, ident.id);
        let summary = RecipeSummary {
            id: ident.id,
            id_source: ident.id_source,
            id_status: ident.id_status,
            id_conflict_paths: ident.id_conflict_paths,
            path: path.to_string(),
            slug,
            title: d.title.unwrap_or_else(|| super::write::stem(path).to_string()),
            description: d.description,
            servings: d.servings,
            prep_minutes: d.prep_minutes,
            cook_minutes: d.cook_minutes,
            total_minutes: d.total_minutes,
            source: d.source,
            author: d.author,
            tags: d.tags,
            categories: d.categories,
            ingredient_names: crate::models::first_ingredient_names(ingredients.iter().map(|i| i.name.as_str())),
            blob_sha: blob.to_string(),
            commit_sha: Some(commit.to_string()),
            updated_at: commit_time(committed_at),
            stale: false,
            diagnostic: None,
            image,
            variation: adapted_from_id.is_some(),
            adapted_from_id,
        };
        let (weighable, weighable_small) = crate::density::weighable_both(ingredients.iter().map(|i| &i.ingredient));
        let cookware = recipe.cookware();
        let timers = recipe.timers();
        let cooklang::Recipe { metadata, sections } = recipe;
        let detail = RecipeDetail {
            summary,
            servings_text: d.servings_text,
            created_at: ident.created_at,
            metadata,
            sections,
            steps,
            ingredients,
            cookware,
            timers,
            images: images::resolve_list(&pics.gallery, &info).into_iter().map(mark).collect(),
            external_images: pics.external.clone(),
            source_images: images::resolve_list(&pics.sources, &info).into_iter().map(mark).collect(),
            cook_source: text,
            adapted_from: None,
            adapted_from_id,
            weighable,
            weighable_small,
        };
        Ok(detail)
    }
}

/// The implementation the lock-free reads replaced, for test builds only: the whole
/// `git log --follow` read under the repository lock, then cut. The tests compare its answers
/// with the ones above (tests/history_lockfree.rs).
#[cfg(any(test, feature = "testing"))]
pub mod full_log {
    use super::*;
    use crate::git::LockedRepo;

    async fn find_version(repo: &LockedRepo<'_>, tip: &str, path: &str, commit: &str) -> AppResult<(String, Vec<FileVersion>, usize)> {
        let full = repo.resolve_history_commit(commit, tip).await?;
        let versions = repo.file_history(tip, path).await?;
        let pos = versions
            .iter()
            .position(|v| v.commit == full)
            .ok_or_else(|| AppError::NotFound(format!("commit {} did not change the recipe {path}", &full[..12.min(full.len())])))?;
        Ok((full, versions, pos))
    }

    impl AppService {
        async fn history_tip_locked(&self, repo: &LockedRepo<'_>) -> AppResult<String> {
            if let Some(h) = db::get_state(&self.pool, "indexed_head").await?.filter(|h| !h.is_empty())
                && let Ok(c) = repo.resolve_commit(&h).await
            {
                return Ok(c);
            }
            repo.resolve_commit("HEAD").await
        }

        /// [`AppService::recipe_history`] as it was.
        pub async fn recipe_history_full_log(&self, reference: &str, q: HistoryQuery) -> AppResult<RecipeHistory> {
            let recipe = self.history_link(reference).await?;
            let limit = q.limit.unwrap_or(HISTORY_DEFAULT_LIMIT).clamp(1, HISTORY_MAX_LIMIT);
            let repo = self.git.lock().await?;
            let tip = self.history_tip_locked(&repo).await?;
            let versions = repo.file_history(&tip, &recipe.path).await?;
            let start = match q.before.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                None => 0,
                Some(b) => {
                    let full = repo.resolve_history_commit(b, &tip).await?;
                    versions.iter().position(|v| v.commit == full).map(|i| i + 1).ok_or_else(|| AppError::NotFound(format!("commit {b:?} is not in this recipe's history")))?
                }
            };
            drop(repo);
            let page: Vec<HistoryEntry> = versions.iter().skip(start).take(limit).map(entry_of).collect();
            let has_more = versions.len() > start + page.len();
            Ok(RecipeHistory { recipe, versions: page, has_more })
        }

        /// [`AppService::recipe_version`] as it was.
        pub async fn recipe_version_full_log(&self, reference: &str, commit: &str) -> AppResult<RecipeVersion> {
            let path = db::resolve(&self.pool, reference).await?;
            let repo = self.git.lock().await?;
            let tip = self.history_tip_locked(&repo).await?;
            let (_, versions, pos) = find_version(&repo, &tip, &path, commit).await?;
            let v = versions[pos].clone();
            let text = match repo.read_bytes_at(&v.commit, &v.path).await? {
                Some(b) => String::from_utf8_lossy(&b).into_owned(),
                None => return Err(AppError::NotFound(format!("{} is not in commit {}", v.path, v.commit))),
            };
            drop(repo);
            let current = self.detail_at(&path).await?;
            self.version_detail(current, &v, text).await
        }

        /// [`AppService::recipe_version_diff`] as it was.
        pub async fn recipe_version_diff_full_log(&self, reference: &str, commit: &str) -> AppResult<VersionDiff> {
            let path = db::resolve(&self.pool, reference).await?;
            let repo = self.git.lock().await?;
            let tip = self.history_tip_locked(&repo).await?;
            let (_, versions, pos) = find_version(&repo, &tip, &path, commit).await?;
            let v = &versions[pos];
            let old = v.old_path.clone().unwrap_or_else(|| v.path.clone());
            let diff = repo.file_diff(&v.commit, &old, &v.path).await?;
            Ok(VersionDiff { commit: v.commit.clone(), path: v.path.clone(), old_path: v.old_path.clone(), diff })
        }
    }
}
