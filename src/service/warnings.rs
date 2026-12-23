//! Advisory recipe warnings (docs/RECIPE_WARNINGS.md): findings that never block a save.
//! One entry point, [`AppService::recipe_warnings`], used by the live preview and by
//! create and update. It combines three independent checks, each in its own file:
//!
//! * markup advice on the text alone: [`crate::recipe_lint::advisories`];
//! * tags and categories that differ from an existing one only in case or spacing:
//!   `label_check.rs`;
//! * recipes that look like duplicates of an existing one: `duplicates.rs`;
//! * references to other recipes that do not exist: `ref_check.rs`.
//!
//! A check that cannot run (database unavailable, text that does not parse) contributes
//! nothing; it never turns into an error.

use crate::cooklang::{self, Recipe};
use crate::models::{MutationResult, RecipeWarning};

use super::AppService;
use super::ref_check::KnownTargets;

/// At most this many warnings are reported for one recipe.
pub const MAX_WARNINGS: usize = 50;

impl AppService {
    /// All advisory warnings for the `.cook` text `src`, planned at repository `path`.
    /// `editing_path` is the path of the recipe being edited (None for a new recipe), so a
    /// recipe is never reported as a duplicate of itself.
    pub async fn recipe_warnings(&self, src: &str, path: &str, editing_path: Option<&str>) -> Vec<RecipeWarning> {
        if src.trim().is_empty() {
            return vec![];
        }
        // the CPU-bound part (lint and parse) runs on the bounded lane, like the preview's own
        // parse, so that a large recipe cannot block an async worker; a failure there gives no
        // warnings, as before
        let text = src.to_string();
        let (advice, parsed) = crate::blocking::run_or(
            &crate::blocking::COMPUTE,
            move || {
                let mut r = cooklang::parse(&text);
                r.finalize();
                (crate::recipe_lint::advisories_parsed(&text, &r), Some(r))
            },
            |e| crate::error::AppError::Internal(format!("recipe warnings: {e}")),
        )
        .await
        .unwrap_or_default();
        self.recipe_warnings_parsed(src, advice, parsed.as_ref(), path, editing_path, None).await
    }

    /// The combining step of [`Self::recipe_warnings`] for a caller that has already parsed
    /// `src` into `recipe` (finalized) and computed its markup `advice`
    /// ([`crate::recipe_lint::advisories_parsed`], on the bounded lane), as the preview does.
    /// `known_refs` reuses a reference lookup already made for this text and path.
    pub(crate) async fn recipe_warnings_parsed(
        &self,
        src: &str,
        advice: Vec<RecipeWarning>,
        recipe: Option<&Recipe>,
        path: &str,
        editing_path: Option<&str>,
        known_refs: Option<&KnownTargets>,
    ) -> Vec<RecipeWarning> {
        if src.trim().is_empty() {
            return vec![];
        }
        let mut other = vec![];
        if let Some(recipe) = recipe {
            // the three checks are independent and each turns its own failure into "no
            // warnings", so they wait on the database at the same time; the list is put
            // together in the same order as before (and sorted by `cap_warnings`)
            let (duplicates, labels, references) = tokio::join!(
                self.duplicate_warnings(recipe, path, editing_path),
                self.label_warnings_in(recipe, Some(src), path, editing_path),
                self.reference_warnings_known(Some(src), recipe, path, known_refs),
            );
            other.extend(duplicates);
            other.extend(labels);
            other.extend(references);
        }
        cap_warnings(advice, other)
    }

    /// `result` with the warnings of the text it saved (create and update; a replay gets
    /// them again). A result without an indexed recipe is returned unchanged.
    pub(crate) async fn with_warnings(&self, mut result: MutationResult) -> MutationResult {
        if let (Some(recipe), Some(path)) = (result.recipe.as_ref(), result.path.as_deref()) {
            let editing = Some(path);
            result.warnings = self.recipe_warnings(&recipe.cook_source, path, editing).await;
        }
        result
    }
}

/// The reported list: database-backed findings (`other`: duplicates, labels, references) are
/// never pushed out by markup `advice`, which gets only the room they leave under
/// [`MAX_WARNINGS`]. Duplicates come first (the most consequential: a whole recipe may be
/// redundant), then everything else by position, findings without a position last.
pub(crate) fn cap_warnings(mut advice: Vec<RecipeWarning>, mut other: Vec<RecipeWarning>) -> Vec<RecipeWarning> {
    let key = |w: &RecipeWarning| (!w.code.starts_with("duplicate_"), w.line.is_none(), w.line, w.column);
    other.sort_by_key(key);
    other.truncate(MAX_WARNINGS);
    advice.sort_by_key(key);
    advice.truncate(MAX_WARNINGS - other.len());
    let mut out = other;
    out.extend(advice);
    out.sort_by_key(key);
    out
}
