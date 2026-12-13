//! References to other recipes (`@./danish-dough{1%batch}`): resolving them for the recipe
//! detail and the preview (`IngredientView::reference`), and the warnings for references that
//! name no existing recipe (docs/RECIPE_WARNINGS.md, codes `reference_*`).
//!
//! A reference is an ingredient whose name starts with `./` or `../` (the only names the parser
//! lets contain `/` and `.`, see `cooklang::scan_name`). As in Cooklang, the path is relative to
//! the folder of the referring recipe, and `.cook` is optional. A path that climbs above the
//! repository root, or that `git::safe_rel_path` refuses (hidden components), names nothing.
//! Resolution is one query per recipe, whatever the number of references.

use std::collections::{HashMap, HashSet};

use crate::cooklang::{Item, Recipe, Segment};
use crate::db::{self, Pool};
use crate::error::AppResult;
use crate::models::{IngredientView, RecipeWarning};

use super::AppService;

/// True when an ingredient name is a reference to another recipe (`./x`, `../x`).
pub fn is_recipe_reference(name: &str) -> bool {
    name.starts_with("./") || name.starts_with("../")
}

/// Why a reference names no repository path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadReference {
    /// `../` climbs above the repository root.
    Outside,
    /// Not a path a recipe can have (empty, a hidden component, ...).
    Invalid,
}

/// The repository path the reference `name` written in the recipe at `referrer` points to:
/// relative to `referrer`'s folder, `.` and `..` applied, `.cook` added when missing.
/// `pastry/danish.cook` + `./dough` -> `pastry/dough.cook`; `+ ../sauces/hollandaise.cook` ->
/// `sauces/hollandaise.cook`; `+ ../../x` -> `Outside`.
pub fn reference_target(referrer: &str, name: &str) -> Result<String, BadReference> {
    if !is_recipe_reference(name) {
        return Err(BadReference::Invalid);
    }
    // the last component names the file: `./`, `./.` and `./..` name a folder, not a recipe
    if matches!(name.rsplit('/').next(), Some("" | "." | "..")) {
        return Err(BadReference::Invalid);
    }
    let mut parts: Vec<&str> = referrer.split('/').filter(|c| !c.is_empty()).collect();
    parts.pop(); // the referring file itself
    for comp in name.split('/') {
        match comp {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(BadReference::Outside);
                }
            }
            c => parts.push(c),
        }
    }
    let mut p = parts.join("/");
    if p.is_empty() {
        return Err(BadReference::Invalid);
    }
    if !p.ends_with(".cook") {
        p.push_str(".cook");
    }
    crate::git::safe_rel_path(&p).map_err(|_| BadReference::Invalid)?;
    Ok(p)
}

/// Fill `reference` on every reference ingredient of the recipe at `referrer`: the target
/// recipe, or `Some(None)` when the path names no indexed recipe. Ordinary ingredients keep
/// `None` (the field is left out). One query for the whole list. On a database error every
/// reference is left unresolved (`Some(None)`) and the error is returned.
///
/// Returns what the query learned: every target path looked up, mapped to whether an indexed
/// recipe is there, so [`AppService::reference_warnings_in`] can reuse it instead of asking again.
pub async fn link_references(pool: &Pool, referrer: &str, ingredients: &mut [IngredientView]) -> AppResult<KnownTargets> {
    let targets: Vec<Option<String>> = ingredients
        .iter_mut()
        .map(|i| {
            if !is_recipe_reference(&i.ingredient.name) {
                return None;
            }
            i.reference = Some(None);
            reference_target(referrer, &i.ingredient.name).ok()
        })
        .collect();
    let wanted: Vec<String> = targets.iter().flatten().cloned().collect::<HashSet<_>>().into_iter().collect();
    let found = db::recipe_links(pool, &wanted).await?;
    for (i, t) in ingredients.iter_mut().zip(targets) {
        if let Some(link) = t.and_then(|p| found.get(&p)) {
            i.reference = Some(Some(link.clone()));
        }
    }
    Ok(wanted.into_iter().map(|p| {
        let there = found.contains_key(&p);
        (p, there)
    }).collect())
}

/// Reference target paths already looked up, mapped to whether an indexed recipe is there.
pub type KnownTargets = HashMap<String, bool>;

/// One reference occurrence: name and byte offset of its token in the source.
struct Occurrence<'a> {
    name: &'a str,
    at: Option<usize>,
}

fn occurrences(recipe: &Recipe) -> Vec<Occurrence<'_>> {
    let mut out = vec![];
    for section in &recipe.sections {
        for item in &section.items {
            if let Item::Step { segments } = item {
                for seg in segments {
                    if let Segment::Ingredient { name, span, .. } = seg {
                        if is_recipe_reference(name) {
                            out.push(Occurrence { name, at: span.map(|s| s.0) });
                        }
                    }
                }
            }
        }
    }
    out
}

/// 1-based (line, column) of each byte offset in `offsets` (increasing) in `src`, in one pass.
fn positions(src: &str, offsets: &[usize]) -> Vec<(usize, usize)> {
    let (mut line, mut line_start, mut from) = (1usize, 0usize, 0usize);
    offsets
        .iter()
        .map(|&at| {
            let at = at.min(src.len());
            if at >= from {
                for (k, b) in src.as_bytes()[from..at].iter().enumerate() {
                    if *b == b'\n' {
                        line += 1;
                        line_start = from + k + 1;
                    }
                }
                from = at;
            }
            let col = src.get(line_start..at).map(|s| s.chars().count()).unwrap_or(0) + 1;
            (line, col)
        })
        .collect()
}

impl AppService {
    /// Reference warnings with line and column taken from `src`, the text `recipe` was parsed
    /// from (`None`: no positions). One warning per distinct reference, at its first use:
    ///
    /// * `reference_missing`: the path names no indexed recipe, or is not a recipe path at all
    ///   (`./`, a hidden component);
    /// * `reference_outside`: the path climbs above the repository root.
    ///
    /// A reference to the recipe itself is not reported. A database error gives no warnings.
    pub async fn reference_warnings_in(&self, src: Option<&str>, recipe: &Recipe, path: &str) -> Vec<RecipeWarning> {
        self.reference_warnings_known(src, recipe, path, None).await
    }

    /// [`Self::reference_warnings_in`], reusing `known` (from [`link_references`] on the same
    /// text and path): only targets it does not cover are looked up, so the preview, which has
    /// just resolved its references, makes no second query.
    pub(crate) async fn reference_warnings_known(
        &self,
        src: Option<&str>,
        recipe: &Recipe,
        path: &str,
        known: Option<&KnownTargets>,
    ) -> Vec<RecipeWarning> {
        let occ = occurrences(recipe);
        if occ.is_empty() {
            return vec![];
        }
        let mut seen = HashSet::new();
        let first: Vec<&Occurrence> = occ.iter().filter(|o| seen.insert(o.name)).collect();
        let targets: Vec<Result<String, BadReference>> = first.iter().map(|o| reference_target(path, o.name)).collect();
        let wanted: Vec<String> =
            targets.iter().filter_map(|t| t.as_ref().ok()).filter(|t| t.as_str() != path).cloned().collect::<HashSet<_>>().into_iter().collect();
        let empty = KnownTargets::new();
        let known = known.unwrap_or(&empty);
        let ask: Vec<String> = wanted.iter().filter(|p| !known.contains_key(*p)).cloned().collect();
        let Ok(asked) = db::recipe_links(&self.pool, &ask).await else {
            return vec![];
        };
        let found: HashSet<&str> = known
            .iter()
            .filter(|(_, there)| **there)
            .map(|(p, _)| p.as_str())
            .chain(asked.keys().map(String::as_str))
            .collect();
        let mut out = vec![];
        let mut at = vec![];
        for (o, t) in first.iter().zip(&targets) {
            let message = match t {
                Ok(p) if p == path || found.contains(p.as_str()) => continue,
                Ok(p) => (
                    "reference_missing",
                    format!(
                        "\"{}\" names no recipe in the collection (looked for {p}); correct the path, relative to this recipe's folder, or write the ingredient without \"./\".",
                        o.name
                    ),
                ),
                Err(BadReference::Outside) => (
                    "reference_outside",
                    format!("\"{}\" points outside the recipe collection; a reference is relative to this recipe's folder.", o.name),
                ),
                Err(BadReference::Invalid) => (
                    "reference_missing",
                    format!("\"{}\" is not a path to a recipe; correct the path or write the ingredient without \"./\".", o.name),
                ),
            };
            out.push(RecipeWarning { code: message.0.into(), message: message.1, line: None, column: None });
            at.push(o.at);
        }
        if let Some(src) = src {
            // occurrences come in document order, so the offsets increase
            let offs: Vec<usize> = at.iter().map(|a| a.unwrap_or(0)).collect();
            for ((w, pos), a) in out.iter_mut().zip(positions(src, &offs)).zip(&at) {
                if a.is_some() {
                    w.line = Some(pos.0);
                    w.column = Some(pos.1);
                }
            }
        }
        out
    }
}
