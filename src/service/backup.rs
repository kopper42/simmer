//! Export backup and Import against the repository (docs/BACKUP.md).
//!
//! * **Export** reads the repository at the indexed commit from Git objects, a few files at
//!   a time, and hands them to an [`ArchiveWriter`] on the blocking pool, so the collection is
//!   never held in memory.
//! * **Import** is one multi-file operation ([`BulkKind::Backup`], see `service/bulk.rs`):
//!   computed from Git at one commit, previewed with a token, applied as one commit. What an
//!   imported recipe matches is decided here, with the identity rules of `src/identity.rs`
//!   and the duplicate rules of `service/duplicates.rs`:
//!
//!   1. the same id (or, for a file without an id, the same text): `identical` when the text
//!      is the same, else a `certain` match;
//!   2. no shared id, but the same title or the same source link: a `probable` match;
//!   3. anything else is `new`.
//!
//!   The preview token covers the upload and what each recipe matched (which recipe, at
//!   which revision), not the choices, so the client previews once, lets the user choose,
//!   and applies with the same token.

use std::collections::{HashMap, HashSet};
use std::io::{Seek, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::bulk::{blocking_parent, recipe_id_of, BulkKind, BulkRun, BulkSpec, Computed, Planned, PlannedContent, Snapshot};
use super::duplicates::{index_keys, recipe_links, same_title, shared_source, TitleKey};
use super::write::{indexable_problem, stem};
use super::{commit_text, ensure_newline, import_path, AppService};
use crate::config::Config;
use crate::backup::{
    merge_definitions, picture_index, ArchiveWriter, Choice, Choices, Conversion, DefinitionsReport, ExistingRecipe, ItemReport, Limits, Manifest, Origin, Pending, PictureProblem, PicturesReport,
    Source, Staged, StagedNote, StagedPicture, Staging, Summary,
};
use crate::cooklang;
use crate::db;
use crate::error::{AppError, AppResult};
use crate::git::{safe_rel_path, TreeEntry};
use crate::identity::{self, DeclaredId};
use crate::images::{self, MediaType, PicturePath};
use crate::models::{BulkOptions, Outcome};
use crate::taxonomy::{self, Definitions, FileState, DEFINITIONS_PATH};

/// The operation type in the commit trailers.
pub const OP_TYPE: &str = "import_merge";
/// Files read from Git in one go while exporting: at most this many bytes (one larger file
/// is read alone).
const EXPORT_CHUNK_BYTES: u64 = 8 * 1024 * 1024;
/// And at most this many files.
const EXPORT_CHUNK_FILES: usize = 64;

// ----- what an import is computed from --------------------------------------------------------

pub(super) struct InRecipe {
    pub index: usize,
    pub name: String,
    pub text: String,
    /// Converted from another app's export.
    pub converted: Option<Conversion>,
}

/// An upload, read from the staging area, with the choices of this step.
pub(super) struct Input {
    pub recipes: Vec<InRecipe>,
    pub notes: Vec<StagedNote>,
    pub more_notes: usize,
    /// Repository path -> the staged file.
    pub pictures: HashMap<String, PathBuf>,
    /// Picture hash -> the repository paths of its thumbnails in the upload.
    pub thumbs: HashMap<String, Vec<String>>,
    /// The thumbnails of `thumbs` the server made (not in the upload itself).
    pub generated: HashSet<String>,
    pub picture_problems: Vec<PictureProblem>,
    /// The upload's definitions file: parsed, or why it cannot be read.
    pub definitions: Option<Result<Definitions, String>>,
    /// The caller may change definitions (the `modify` group).
    pub may_define: bool,
    pub choices: Choices,
}

/// The import computed against one commit.
#[derive(Debug, Clone)]
pub(super) struct ImportComputed {
    pub items: Vec<ItemReport>,
    pub pictures: PicturesReport,
    pub definitions: DefinitionsReport,
}

struct Known {
    path: String,
    key: TitleKey,
    links: Vec<String>,
}

/// The repository's recipes for the title and source link match (rule 2 of the module
/// documentation), in path order, with lookups by the keys the index stores for the same
/// check ([`index_keys`]: one normalisation for both, so they cannot drift apart).
struct Catalogue {
    known: Vec<Known>,
    /// [`TitleKey::full`] -> positions in `known`.
    by_title: HashMap<String, Vec<usize>>,
    /// [`TitleKey::stripped`] -> positions.
    by_stripped: HashMap<String, Vec<usize>>,
    /// Every link [`index_keys`] finds in the recipe -> positions.
    by_link: HashMap<String, Vec<usize>>,
}

impl Catalogue {
    fn new(snap: &Snapshot) -> Self {
        let mut cat = Catalogue { known: vec![], by_title: HashMap::new(), by_stripped: HashMap::new(), by_link: HashMap::new() };
        for (p, f) in snap.files.iter().filter(|(p, _)| p.ends_with(".cook")) {
            let Some(text) = f.text.as_deref() else { continue };
            let parsed = cooklang::parse(text);
            let title = parsed.derive(p).title.unwrap_or_else(|| stem(p).to_string());
            let keys = index_keys(&title, None, &parsed.metadata);
            let i = cat.known.len();
            cat.by_title.entry(keys.title_norm.clone()).or_default().push(i);
            if let Some(s) = &keys.title_norm_stripped {
                cat.by_stripped.entry(s.clone()).or_default().push(i);
            }
            for l in keys.source_links {
                cat.by_link.entry(l).or_default().push(i);
            }
            // `index_keys` makes its title keys with `TitleKey::new(title)`
            let key = TitleKey { full: keys.title_norm, stripped: keys.title_norm_stripped };
            cat.known.push(Known { path: p.clone(), key, links: recipe_links(&parsed.metadata) });
        }
        cat
    }

    /// The first recipe (in path order) with the same title or the same source link as a
    /// recipe with title key `tkey` and links `links`, and why: what the scan of every
    /// recipe ([`Self::probable_match_scan`]) gives, looking only at the recipes the keys
    /// can match. They are every recipe the scan can accept:
    ///
    /// * `same_title` (never for an empty `tkey.full`): `full == full` (`by_title[full]`),
    ///   `tkey.stripped == full` (`by_title[stripped]`) or `stripped == tkey.full`
    ///   (`by_stripped[full]`);
    /// * `shared_source` (never without links): a link of `links` among the recipe's
    ///   [`recipe_links`], which [`index_keys`] also finds (it takes every value
    ///   `recipe_links` takes, and more), so the recipe is in `by_link` of that link.
    ///
    /// The candidates are tried in path order with the same two rules, so the first that
    /// passes is the scan's first, with the same reasons.
    fn probable_match(&self, tkey: &TitleKey, links: &[String]) -> Option<(usize, Vec<&'static str>)> {
        let mut cands: Vec<usize> = vec![];
        if !tkey.full.is_empty() {
            let mut add = |m: &HashMap<String, Vec<usize>>, k: &str| cands.extend(m.get(k).into_iter().flatten().copied());
            add(&self.by_title, &tkey.full);
            if let Some(s) = &tkey.stripped {
                add(&self.by_title, s);
            }
            add(&self.by_stripped, &tkey.full);
        }
        for l in links {
            cands.extend(self.by_link.get(l).into_iter().flatten().copied());
        }
        cands.sort_unstable();
        cands.dedup();
        cands.into_iter().find_map(|i| Self::why(&self.known[i], tkey, links).map(|why| (i, why)))
    }

    fn why(k: &Known, tkey: &TitleKey, links: &[String]) -> Option<Vec<&'static str>> {
        let mut why = vec![];
        if same_title(tkey, &k.key) {
            why.push("same_title");
        }
        if shared_source(tkey, links, &k.key, &k.links).is_some() {
            why.push("same_source");
        }
        (!why.is_empty()).then_some(why)
    }

    /// The scan of every recipe that [`Self::probable_match`] replaces (kept for the
    /// comparison tests).
    #[cfg(test)]
    fn probable_match_scan(&self, tkey: &TitleKey, links: &[String]) -> Option<(usize, Vec<&'static str>)> {
        self.known.iter().enumerate().find_map(|(i, k)| Self::why(k, tkey, links).map(|why| (i, why)))
    }
}

#[cfg(test)]
thread_local! {
    /// Tests: find the copies of a path by scanning every file, as before the lookup.
    static SCAN_ALL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The files of `snap` that a copy of `path` kept under another name can be at: `<stem>.cook`
/// and `<stem>-<digits>.cook`, in path order. They all start with `<stem>`, so only that
/// range of the (sorted) file list is looked at.
fn copy_paths<'a>(snap: &'a Snapshot, path: &str) -> Vec<&'a String> {
    let stem_of = |p: &str| p.strip_suffix(".cook").unwrap_or(p).to_string();
    let base = stem_of(path);
    let is_copy = |k: &str| {
        let s = stem_of(k);
        s == base || s.strip_prefix(&format!("{base}-")).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    #[cfg(test)]
    if SCAN_ALL.get() {
        return snap.files.keys().filter(|k| is_copy(k)).collect();
    }
    snap.files.range::<str, _>((std::ops::Bound::Included(base.as_str()), std::ops::Bound::Unbounded)).map(|(k, _)| k).take_while(|k| k.starts_with(&base)).filter(|k| is_copy(k)).collect()
}

fn norm(text: &str) -> String {
    ensure_newline(text.replace("\r\n", "\n"))
}

fn title_at(path: &str, text: Option<&str>) -> String {
    text.and_then(|t| cooklang::parse(t).derive(path).title).unwrap_or_else(|| stem(path).to_string())
}

/// A regular file of the repository that `path` would have to be written below.
fn file_parent<'a>(snap: &'a Snapshot, path: &str) -> Option<&'a str> {
    let mut end = 0;
    while let Some(i) = path[end..].find('/') {
        end += i;
        if let Some((k, _)) = snap.files.get_key_value(&path[..end]) {
            return Some(k.as_str());
        }
        end += 1;
    }
    None
}

/// `path` when nothing is there, else the first of `<stem>-2.cook`, `<stem>-3.cook`, ...
fn free_path(path: &str, taken: &HashSet<String>) -> Option<String> {
    if !taken.contains(path) {
        return Some(path.to_string());
    }
    let base = path.strip_suffix(".cook").unwrap_or(path);
    (2..1000).map(|n| format!("{base}-{n}.cook")).find(|p| !taken.contains(p))
}

/// The title of a copy kept beside a recipe of the same title ("keep both").
fn copy_title(title: &str) -> String {
    format!("{} (imported)", title.trim())
}

impl AppService {
    /// Compute an import at one commit. See the module documentation for the rules.
    /// CPU only (it runs on the blocking pool, `bulk::offload`).
    pub(super) fn compute_backup(cfg: &Config, c: &mut Computed, snap: &Snapshot, defs: &FileState, tree_pictures: &HashMap<String, TreeEntry>, input: &Input) {
        c.found = true;
        let max = cfg.security.index_max_file_bytes;
        let file_limit = cfg.security.import_file_limit();
        // the recipes of the repository: ids and content keys (text without the id)
        let mut repo_ids: HashMap<Uuid, String> = HashMap::new();
        let mut keys: HashMap<String, String> = HashMap::new();
        for (p, f) in snap.files.iter().filter(|(p, _)| p.ends_with(".cook")) {
            repo_ids.insert(recipe_id_of(p, f.text.as_deref()), p.clone());
            if let Some(t) = &f.text {
                keys.entry(db::content_hash(&identity::without_id(&norm(t)))).or_insert_with(|| p.clone());
            }
        }
        let mut used_ids: HashSet<Uuid> = repo_ids.keys().copied().collect();
        let mut taken: HashSet<String> = snap.files.keys().chain(snap.blocked.keys()).cloned().collect();
        // titles and source links of the repository's recipes, parsed when first needed
        let mut catalogue: Option<Catalogue> = None;
        let mut seen_names: HashSet<String> = HashSet::new();
        let mut seen_keys: HashSet<String> = HashSet::new();
        let mut replaced: HashSet<String> = HashSet::new();
        let mut refs: Vec<String> = vec![];
        let mut items: Vec<ItemReport> = vec![];
        let mut basis: Vec<Value> = vec![];

        for r in &input.recipes {
            let mut item = ItemReport { index: Some(r.index), ..ItemReport::note(&r.name, "failed", "") };
            item.reason = None;
            item.converted = r.converted.clone();
            let mut matched: Value = Value::Null;
            let outcome: Result<(), String> = (|| {
                let path = import_path(&r.name, &cfg.recipes_subdir).map_err(|e| e.to_string())?;
                if !seen_names.insert(path.clone()) {
                    return Err(format!("{path} appears more than once in this upload"));
                }
                let text = &r.text;
                if text.len() > file_limit {
                    return Err(format!("the file is {} bytes; the limit is {file_limit} (IMPORT_MAX_FILE_BYTES / MAX_RECIPE_BYTES)", text.len()));
                }
                if text.trim().is_empty() {
                    return Err("the file is empty".into());
                }
                let declared = identity::declared_id(text);
                if let DeclaredId::Invalid(why) = &declared {
                    return Err(format!("the `id` key cannot be used as a recipe id ({why}); fix it, or remove the line to import the file as a new recipe with a new id"));
                }
                if let Some(why) = indexable_problem(text, max) {
                    return Err(format!("{why}; the file was not imported"));
                }
                let parsed = cooklang::parse(text);
                let title = parsed.derive(&path).title.unwrap_or_else(|| stem(&path).to_string());
                item.title = Some(title.clone());
                let normed = norm(text);
                let key = db::content_hash(&identity::without_id(&normed));
                if !seen_keys.insert(key.clone()) {
                    item.result = "skipped";
                    item.reason = Some("the same recipe text appears earlier in this upload".into());
                    return Ok(());
                }

                // 1. what it matches
                let mut found: Option<(String, &'static str, Vec<&'static str>)> = None;
                if let DeclaredId::Valid(id) = &declared
                    && let Some(q) = repo_ids.get(id)
                {
                    let same = snap.files.get(q).and_then(|f| f.text.as_deref()).is_some_and(|old| norm(old) == normed);
                    found = Some((q.clone(), if same { "identical" } else { "certain" }, vec!["same_id"]));
                }
                if found.is_none()
                    && let Some(q) = keys.get(&key)
                {
                    found = Some((q.clone(), "identical", vec!["same_content"]));
                }
                if found.is_none() {
                    let cat = catalogue.get_or_insert_with(|| Catalogue::new(snap));
                    let tkey = TitleKey::new(&title);
                    let links = recipe_links(&parsed.metadata);
                    if let Some((i, why)) = cat.probable_match(&tkey, &links) {
                        found = Some((cat.known[i].path.clone(), "probable", why));
                    }
                }

                // A file without an id that is in the collection already, with the id the
                // server wrote into it (which can also mean its `>>` lines became front matter).
                if declared == DeclaredId::Absent {
                    let mut candidates: Vec<&String> = found.iter().filter(|f| f.1 == "probable").map(|f| &f.0).collect();
                    candidates.extend(snap.files.get_key_value(&path).map(|(k, _)| k));
                    // ... or with the title an earlier "keep both" gave the copy, so importing
                    // the same file again does not add a second copy
                    let as_copy = crate::metadata_edit::set(text, "title", &copy_title(&title)).ok();
                    let candidates_of_copy: Vec<&String> = if as_copy.is_some() { copy_paths(snap, &path) } else { vec![] };
                    let is = |q: &String, text: &str| {
                        snap.files.get(q).and_then(|f| f.text.as_deref()).is_some_and(|old| {
                            matches!(identity::declared_id(old), DeclaredId::Valid(u)
                                if identity::assign_text(text, &u, true, false).is_ok_and(|(t, _)| norm(&t) == norm(old)))
                        })
                    };
                    let same = candidates
                        .into_iter()
                        .find(|q| is(q, text))
                        .or_else(|| as_copy.as_deref().and_then(|copy| candidates_of_copy.into_iter().find(|q| is(q, copy))));
                    if let Some(q) = same {
                        found = Some((q.clone(), "identical", vec!["same_content"]));
                    }
                }

                // 2. what happens to it
                let mut new_id = false;
                // "keep both": the title the copy gets when it would otherwise share the kept recipe's title
                let mut distinct_title: Option<String> = None;
                if let Some((q, kind, reasons)) = found {
                    let old = &snap.files[&q];
                    let ex = ExistingRecipe { path: q.clone(), id: recipe_id_of(&q, old.text.as_deref()), title: title_at(&q, old.text.as_deref()), revision: old.sha.clone() };
                    matched = json!([kind, ex.path, ex.revision]);
                    item.kind = Some(kind);
                    item.reasons = reasons;
                    item.existing = Some(ex.clone());
                    if kind == "identical" {
                        item.result = "skipped";
                        item.id = Some(ex.id);
                        item.path = Some(q.clone());
                        item.reason = Some(format!("already present as {q}"));
                        return Ok(());
                    }
                    let certain = kind == "certain";
                    let (default, choice) = if certain { (Choice::KeepMine, input.choices.certain(r.index)) } else { (Choice::KeepBoth, input.choices.probable(r.index)) };
                    item.choices = Choice::ALL.to_vec();
                    item.default_choice = Some(default);
                    item.choice = Some(choice);
                    match choice {
                        Choice::KeepMine => {
                            item.result = "kept";
                            item.id = Some(ex.id);
                            item.path = Some(q.clone());
                            item.reason = Some(format!("the collection's recipe at {q} was kept; the imported one was not taken"));
                            return Ok(());
                        }
                        Choice::UseImported => {
                            if !replaced.insert(q.clone()) {
                                return Err(format!("another file of this upload already replaces {q}"));
                            }
                            let new_text = if declared == DeclaredId::Valid(ex.id) {
                                text.clone()
                            } else {
                                identity::assign_text(text, &ex.id, true, true).map_err(|why| format!("cannot keep the id of {q} in the imported text: {why}"))?.0
                            };
                            if let Some(why) = indexable_problem(&new_text, max) {
                                return Err(format!("{why}; the recipe was not replaced"));
                            }
                            item.id = Some(ex.id);
                            item.path = Some(q.clone());
                            if old.text.as_deref() == Some(new_text.as_str()) {
                                item.result = "skipped";
                                item.reason = Some(format!("the imported text is the text of {q} already"));
                                return Ok(());
                            }
                            refs.extend(images::pictures_of_text(&new_text).all());
                            c.targets.push(Planned {
                                path: q.clone(),
                                id: Some(ex.id),
                                revision: Some(old.sha.clone()),
                                action: "modify",
                                occurrences: 1,
                                summary: format!("replace {} with the imported version", commit_text(&ex.title)),
                                content: PlannedContent::Text(new_text),
                            });
                            item.result = "replaced";
                            item.reason = Some(format!("the text of {q} was replaced; the recipe keeps its id"));
                            return Ok(());
                        }
                        // a certain match shares the id, so the copy needs its own
                        Choice::KeepBoth => {
                            new_id = certain;
                            if title.trim().to_lowercase() == ex.title.trim().to_lowercase() {
                                distinct_title = Some(copy_title(&title));
                            }
                        }
                    }
                } else {
                    item.kind = Some("new");
                    matched = json!(["new"]);
                }

                // 3. added as a recipe of its own
                // kept beside a recipe of the same title: the copy says in its title which one it is
                let retitled;
                let (text, title) = match distinct_title {
                    Some(t) => {
                        retitled = crate::metadata_edit::set(text, "title", &t).map_err(|why| format!("cannot give the imported copy its own title: {why}"))?;
                        item.title = Some(t.clone());
                        (&retitled, t)
                    }
                    None => (text, title),
                };
                if let Some((dir, what)) = blocking_parent(&snap.blocked, &path) {
                    return Err(format!("{path} lies inside {dir}, which is {what} in the repository; nothing is written through it: import under another name"));
                }
                if let Some(file) = file_parent(snap, &path) {
                    return Err(format!("{path} lies below {file}, which is a file in the repository: import under another name"));
                }
                let (id, final_text, generated) = match &declared {
                    DeclaredId::Valid(id) if !new_id => {
                        if used_ids.contains(id) {
                            return Err(format!("recipe id {id} is used by an earlier file of this upload; remove the `id` line to import it as a new recipe"));
                        }
                        (*id, text.clone(), false)
                    }
                    _ => {
                        let id = identity::fresh_id(&used_ids);
                        let force = matches!(declared, DeclaredId::Valid(_));
                        let (t, _) = identity::assign_text(text, &id, true, force).map_err(|why| format!("cannot give the imported recipe its id: {why}"))?;
                        (id, t, true)
                    }
                };
                if let Some(why) = indexable_problem(&final_text, max) {
                    return Err(format!("{why}; the file was not imported"));
                }
                let dest = free_path(&path, &taken).ok_or_else(|| format!("no free file name next to {path}"))?;
                safe_rel_path(&dest).map_err(|e| e.to_string())?;
                if dest != path {
                    item.reason = Some(format!("{path} is another recipe in this collection; the imported one is saved as {dest}"));
                }
                taken.insert(dest.clone());
                used_ids.insert(id);
                if generated {
                    c.generated_ids.insert(dest.clone());
                }
                refs.extend(images::pictures_of_text(&final_text).all());
                c.targets.push(Planned {
                    path: dest.clone(),
                    id: Some(id),
                    revision: None,
                    action: "create",
                    occurrences: 1,
                    summary: format!("create {}", commit_text(&title)),
                    content: PlannedContent::Text(final_text),
                });
                item.result = "added";
                item.id = Some(id);
                item.path = Some(dest);
                Ok(())
            })();
            if let Err(e) = outcome {
                item.result = "failed";
                item.reason = Some(e);
            }
            basis.push(json!([r.index, matched]));
            items.push(item);
        }
        for n in &input.notes {
            items.push(ItemReport::note(&n.name, if n.result == "skipped" { "skipped" } else { "failed" }, n.reason.clone()));
        }
        if input.more_notes > 0 {
            items.push(ItemReport::note("(more entries)", "skipped", format!("{} more entries of the upload were left out and are not listed", input.more_notes)));
        }

        // the pictures of the recipes that are written
        let mut pictures = PicturesReport { failed: input.picture_problems.clone(), ..Default::default() };
        let mut planned: HashSet<String> = HashSet::new();
        refs.sort();
        refs.dedup();
        for r in &refs {
            let Some(pp) = PicturePath::parse(r).filter(|pp| !pp.thumb) else { continue };
            let mut wanted: Vec<&String> = vec![r];
            // a thumbnail the server made is written only where the repository has none (one
            // thumbnail per picture); one that came with the upload is written as before
            let tree_has_thumb = MediaType::ALL.iter().any(|mt| tree_pictures.contains_key(&PicturePath::thumbnail(&pp.hash, *mt).repo_path()));
            wanted.extend(input.thumbs.get(&pp.hash).into_iter().flatten().filter(|t| !(tree_has_thumb && input.generated.contains(*t))));
            for (i, p) in wanted.into_iter().enumerate() {
                match (tree_pictures.get(p), input.pictures.get(p)) {
                    (Some(e), _) if e.is_regular_file() => {
                        if i == 0 {
                            pictures.present += 1;
                        }
                    }
                    (Some(e), _) => pictures.failed.push(PictureProblem { path: p.clone(), reason: format!("the repository has {} at this path; the picture was not written", e.describe()) }),
                    (None, Some(file)) => {
                        if planned.insert(p.clone()) {
                            c.targets.push(Planned {
                                path: p.clone(),
                                id: None,
                                revision: None,
                                action: "picture",
                                occurrences: 1,
                                summary: "add picture".into(),
                                content: PlannedContent::File(file.clone()),
                            });
                        }
                    }
                    (None, None) if i == 0 => {
                        pictures.missing += 1;
                        break; // no thumbnails without the picture
                    }
                    (None, None) => {}
                }
            }
        }
        pictures.added = planned.len();

        // tag and category definitions: add, never change
        let mut definitions = DefinitionsReport::default();
        match &input.definitions {
            None => {}
            Some(Err(e)) => {
                definitions.present = true;
                definitions.skipped = Some(format!("the imported definitions file cannot be read ({e}); no definitions were taken"));
            }
            Some(Ok(theirs)) => {
                basis.push(json!(["definitions", defs.revision()]));
                let mine = match defs {
                    FileState::Valid { defs, .. } => Some(defs.clone()),
                    FileState::Absent => Some(Definitions::default()),
                    FileState::Invalid { .. } => None,
                };
                match mine {
                    None => {
                        definitions.present = true;
                        definitions.skipped = Some(format!("{DEFINITIONS_PATH} of this collection is invalid; fix it first (docs/TAXONOMY.md). No definitions were taken"));
                    }
                    Some(mine) => {
                        let (merged, rep) = merge_definitions(&mine, theirs);
                        definitions = rep;
                        if definitions.changed && !input.may_define {
                            definitions.changed = false;
                            definitions.skipped =
                                Some("defining tags and categories needs the right to change recipes (the `modify` group); the definitions were left as they are".into());
                        } else if definitions.changed {
                            match taxonomy::parse(taxonomy::render(&merged).as_bytes()) {
                                Ok(_) => c.targets.push(Planned {
                                    path: DEFINITIONS_PATH.into(),
                                    id: None,
                                    revision: defs.blob(),
                                    action: "definitions",
                                    occurrences: 1,
                                    summary: "add the imported tag and category definitions".into(),
                                    content: PlannedContent::Definitions(merged),
                                }),
                                Err(e) => {
                                    definitions.changed = false;
                                    definitions.skipped = Some(format!("the combined definitions would not be a valid file ({e}); the definitions were left as they are"));
                                }
                            }
                        }
                    }
                }
            }
        }

        c.basis = Some(basis);
        c.backup = Some(ImportComputed { items, pictures, definitions });
    }
}

// ----- the public operations ------------------------------------------------------------------

/// What the caller may do beyond adding recipes (the route's rule is `add`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ImportRights {
    /// The `modify` group: "use imported", and tag and category definitions.
    pub modify: bool,
    /// The accounts part: the administrator role (not only the level of the `admin` group,
    /// which `admin = "user"` gives every user), with `admin` not off.
    pub accounts: bool,
    /// Administrator role or local operator, independent of the accounts switch.
    pub admin: bool,
}

impl ImportRights {
    /// Trusted in-process callers (the command line).
    pub fn all() -> Self {
        Self { modify: true, accounts: true, admin: true }
    }
}

/// The choices of a preview or apply step.
#[derive(Debug, Clone, Default)]
pub struct ImportRequest {
    pub choices: Choices,
    /// Take in the accounts part (apply only; needs `admin`).
    pub accounts: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UploadInfo {
    pub id: String,
    /// `backup`, `files`, `git`, `directory` or `urls`.
    pub kind: String,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    /// The manifest of a backup archive.
    pub manifest: Option<Manifest>,
    /// Where a `git` or `directory` import came from (`url` or `path`, `ref`, `subdir`,
    /// `commit`); absent for an upload.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Can {
    /// "Use imported" may be chosen.
    pub use_imported: bool,
    /// Definitions are taken.
    pub definitions: bool,
    /// The accounts part may be taken.
    pub accounts: bool,
    /// The shopping part is taken (it is there, and the visitor may change the shopping lists).
    pub shopping: bool,
    /// The meal plan part is taken (it is there, and the visitor may change the plan).
    pub meal_plan: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountsReport {
    /// The upload has an accounts part.
    pub present: bool,
    /// `absent`, `not_allowed` (present; needs an administrator), `available` (present, not
    /// asked for), `imported` or `failed`.
    pub status: &'static str,
    /// What the user-state import did (accounts, accounts_inserted, accounts_updated).
    pub report: Option<Value>,
    pub error: Option<String>,
}

/// The shopping part or the meal plan part of an upload (docs/BACKUP.md, "The shopping part"
/// and "The meal plan part").
#[derive(Debug, Clone, Serialize)]
pub struct PartReport {
    /// The upload has the part.
    pub present: bool,
    /// `absent`, `not_allowed` (present; needs `shopping_write`, or `meal_plan_write`, or an
    /// administrator; the part is skipped), `available` (present; taken when the import is
    /// applied), `imported` or `failed`.
    pub status: &'static str,
    /// What the user-state import did (`shopping` or `meal_plan` of its report: rows per
    /// table, skipped rows, the default list kept, ...).
    pub report: Option<Value>,
    pub error: Option<String>,
}

impl PartReport {
    /// Before anything is taken: is the part there, and may the visitor take it?
    fn of(present: bool, allowed: bool) -> Self {
        let status = match (present, allowed) {
            (false, _) => "absent",
            (true, false) => "not_allowed",
            (true, true) => "available",
        };
        Self { present, status, report: None, error: None }
    }
}

/// The one report of Import: the preview and the result have the same shape.
#[derive(Debug, Clone, Serialize)]
pub struct ImportReport {
    pub upload: UploadInfo,
    /// True: nothing was changed.
    pub preview: bool,
    /// Preview only: send it back to apply exactly what was previewed.
    pub preview_token: Option<String>,
    /// Preview only: the repository commit the preview was computed from.
    pub base_commit: Option<String>,
    /// The commit of the import (`null` in a preview and when nothing had to be written).
    pub commit: Option<String>,
    pub operation_id: Option<String>,
    pub outcome: Option<Outcome>,
    pub changed: bool,
    pub replayed: bool,
    pub indexed: bool,
    pub can: Can,
    pub summary: Summary,
    pub items: Vec<ItemReport>,
    pub pictures: PicturesReport,
    pub definitions: DefinitionsReport,
    pub accounts: AccountsReport,
    pub shopping: PartReport,
    pub meal_plan: PartReport,
}

impl AppService {
    /// Where uploads wait between the preview and the apply step.
    pub fn import_staging(&self) -> Staging {
        let sec = &self.cfg.security;
        Staging::new(self.cfg.import_staging_dir(), Duration::from_secs(sec.import_staging_ttl_secs), sec.import_unpacked_max_bytes.saturating_mul(2))
    }

    /// Remove expired uploads, and batches of web addresses past their time or without a
    /// reader (their reader is stopped). Returns how many.
    pub fn sweep_import_staging(&self) -> usize {
        let jobs = self.url_jobs.clone();
        let removed = self.import_staging().sweep_with(|id| jobs.is_live(id));
        for id in &removed {
            jobs.abort(id);
        }
        removed.len()
    }

    pub fn import_limits(&self) -> Limits {
        let sec = &self.cfg.security;
        Limits {
            max_entries: sec.import_archive_max_entries,
            unpacked_max_bytes: sec.import_unpacked_max_bytes,
            max_recipes: sec.import_max_files,
            recipe_max_bytes: sec.import_file_limit(),
            recipes_total_max_bytes: sec.import_max_total_bytes,
            picture_max_bytes: self.cfg.images.max_bytes,
            thumb_max_bytes: self.cfg.images.max_thumb_bytes,
        }
    }

    /// Read received files into the staging area (for this caller only).
    pub async fn stage_import(&self, pending: Pending, sources: Vec<Source>) -> AppResult<Staged> {
        let limits = self.import_limits();
        let principal = self.caller.principal.clone();
        // unpacking and checking every file: on the blocking pool under a permit of the
        // archive lane (at most two archives read or written at once). No lock is held. A
        // dropped request does not stop it; the upload is staged (and expires unless used) or
        // its directory removed, as when the request completes.
        crate::blocking::run_or(&crate::blocking::ARCHIVE, move || pending.stage(&sources, &principal, &limits), |e| AppError::Internal(format!("reading the upload: {e}"))).await?
    }

    /// Forget an upload; a batch of web addresses still being read is stopped.
    pub fn discard_import(&self, id: &str) -> AppResult<()> {
        let staging = self.import_staging();
        if let Err(e) = staging.load(id, &self.caller.principal)
            && !self.owns_url_batch(id)
        {
            return Err(e);
        }
        self.url_jobs.abort(id);
        staging.remove(id);
        Ok(())
    }

    /// The text of one uploaded recipe file, as it was uploaded.
    pub fn staged_recipe_text(&self, id: &str, index: usize) -> AppResult<(String, String)> {
        let staging = self.import_staging();
        let staged = staging.load(id, &self.caller.principal)?;
        let r = staged.recipes.get(index).ok_or_else(|| AppError::NotFound(format!("this upload has no recipe number {index}")))?;
        Ok((r.name.clone(), std::fs::read_to_string(staging.file(id, &r.file))?))
    }

    fn read_input(staging: &Staging, staged: &Staged, choices: Choices, may_define: bool) -> AppResult<Input> {
        let mut recipes = Vec::with_capacity(staged.recipes.len());
        for r in &staged.recipes {
            recipes.push(InRecipe { index: r.index, name: r.name.clone(), text: std::fs::read_to_string(staging.file(&staged.id, &r.file))?, converted: r.converted.clone() });
        }
        let (by_path, thumbs) = picture_index(staged);
        let definitions = match &staged.definitions {
            Some(file) => Some(taxonomy::parse(&std::fs::read(staging.file(&staged.id, file))?)),
            None => None,
        };
        Ok(Input {
            recipes,
            notes: staged.notes.clone(),
            more_notes: staged.more_notes,
            pictures: by_path.iter().map(|(p, s)| (p.to_string(), staging.file(&staged.id, &s.file))).collect(),
            thumbs: thumbs.into_iter().map(|(h, v)| (h, v.into_iter().map(|s| s.path.clone()).collect())).collect(),
            generated: staged.pictures.iter().filter(|p| p.generated).map(|p| p.path.clone()).collect(),
            picture_problems: staged.picture_problems.clone(),
            definitions,
            may_define,
            choices,
        })
    }

    /// [`Self::backup_import_with`] where the shopping and meal plan parts are taken with
    /// `rights.admin` (the command line and in-process callers, which pass
    /// [`ImportRights::all`]).
    pub async fn backup_import(&self, id: &str, req: ImportRequest, rights: ImportRights, opts: BulkOptions) -> AppResult<ImportReport> {
        self.backup_import_with(id, req, rights, rights.admin, rights.admin, opts).await
    }

    /// Preview (`opts.preview`) or apply the upload `id` with these choices: one commit.
    ///
    /// The route's rule gave the caller `add`. "Use imported" also needs `rights.modify`
    /// and the accounts part `rights.accounts`: asking for either without the right is refused
    /// before anything is read. Definitions are merged only with `rights.modify` and are
    /// reported as left alone otherwise. The shopping part is taken on apply when
    /// `shopping_write` (the `shopping_write` group, or an administrator); otherwise it is
    /// skipped and reported as `not_allowed`. The meal plan part likewise with
    /// `meal_plan_write` (the `meal_plan_write` group, or an administrator). Accounts, shopping
    /// lists and the plan are written in one transaction, after the recipes are committed.
    pub async fn backup_import_with(&self, id: &str, req: ImportRequest, rights: ImportRights, shopping_write: bool, meal_plan_write: bool, opts: BulkOptions) -> AppResult<ImportReport> {
        if req.choices.replaces() && !rights.modify {
            return Err(AppError::Forbidden("\"use imported\" replaces a recipe, which you may not do on this server (the `modify` group); choose \"keep mine\" or \"keep both\"".into()));
        }
        if req.accounts && !rights.accounts {
            return Err(AppError::Forbidden("only an administrator may take in accounts".into()));
        }
        let staging = self.import_staging();
        let staged = staging.load_async(id, &self.caller.principal).await?;
        let staged = self.add_staged_thumbnails(&staging, staged).await?;
        if let Some(i) = req.choices.items.keys().find(|i| **i >= staged.recipes.len()) {
            return Err(AppError::BadRequest(format!("choices names recipe number {i}, which this upload does not have")));
        }
        if req.accounts && staged.accounts.is_none() {
            return Err(AppError::BadRequest("this upload has no accounts part".into()));
        }
        // the accounts part (when it is taken in) and every staged file are read and parsed on
        // the blocking pool under a permit of the archive lane, in the order they were read
        // before (the accounts part first). No lock is held yet.
        let take_accounts = req.accounts && !opts.preview;
        let take_shopping = shopping_write && !opts.preview;
        // the plan part is read in a preview too, to check it (security wave 3)
        let take_plan = meal_plan_write;
        let (accounts_doc, shopping_doc, plan_read, input) = {
            let (staging, staged, choices, id) = (staging.clone(), staged.clone(), req.choices.clone(), id.to_string());
            crate::blocking::run_or(&crate::blocking::ARCHIVE, move || -> AppResult<(Option<Value>, Option<Value>, AppResult<Option<Value>>, Input)> {
                let part = |file: &Option<String>, take: bool, what: &str| -> AppResult<Option<Value>> {
                    match (file, take) {
                        (Some(file), true) => {
                            let bytes = std::fs::read(staging.file(&id, file))?;
                            Ok(Some(serde_json::from_slice(&bytes).map_err(|_| AppError::BadRequest(format!("the {what} part of this upload is not a JSON document")))?))
                        }
                        _ => Ok(None),
                    }
                };
                let accounts_doc = part(&staged.accounts, take_accounts, "accounts")?;
                let shopping_doc = part(&staged.shopping, take_shopping, "shopping")?;
                // a plan part that does not read fails that part only (below)
                let plan_read = part(&staged.meal_plan, take_plan, "meal plan");
                Ok((accounts_doc, shopping_doc, plan_read, Self::read_input(&staging, &staged, choices, rights.modify)?))
            }, |e| AppError::Internal(format!("reading the upload: {e}")))
            .await??
        };
        let mut choices = req.choices.canonical();
        choices["accounts"] = json!(req.accounts);
        // "choices" is left out of the preview token (see `BulkSpec::token_params`)
        let params = json!({ "upload": staged.digest, "subdir": self.cfg.recipes_subdir, "define": rights.modify, "choices": choices });
        let n = staged.recipes.len();
        let mut subject = match (staged.manifest.is_some(), n) {
            (true, _) => format!("Import from a backup ({n} recipe file{})", if n == 1 { "" } else { "s" }),
            (_, 1) => format!("Import recipe: {}", commit_text(&staged.recipes[0].name)),
            _ => format!("Import {n} recipe files"),
        };
        // a repository or a folder: where it came from, as a paragraph after the subject
        if let Some(o) = &staged.origin {
            subject.push_str(&format!("\n\nImported from {}", commit_text(&o.place())));
            if let Some(c) = o.short_commit() {
                subject.push_str(&format!(" at {c}"));
            }
        }
        let spec = BulkSpec { op_type: OP_TYPE.into(), params, kind: BulkKind::Backup(Arc::new(input)), subject };

        let present = staged.accounts.is_some();
        let mut accounts = AccountsReport {
            present,
            status: match (present, rights.accounts) {
                (false, _) => "absent",
                (true, false) => "not_allowed",
                (true, true) => "available",
            },
            report: None,
            error: None,
        };
        let upload = UploadInfo { id: staged.id.clone(), kind: staged.kind.clone(), expires_at: staged.expires_at, manifest: staged.manifest.clone(), origin: staged.origin.clone() };
        let mut shopping = PartReport::of(staged.shopping.is_some(), shopping_write);
        let mut meal_plan = PartReport::of(staged.meal_plan.is_some(), meal_plan_write);
        // the plan part meets the rules of the web API, or it is refused as a whole and the
        // other parts go on (docs/BACKUP.md, "The meal plan part"): the preview checks the file,
        // the apply also against the stored plan (a merge that is rolled back). Only an
        // administrator's import keeps the names in `added_by`; anyone else's entries are theirs.
        let plan_by = (!rights.admin).then(|| self.meal_plan_by());
        let (mut plan_doc, read_failed) = match plan_read {
            Ok(d) => (d, None),
            Err(e) => (None, Some(e)),
        };
        let checked = match (&plan_doc, read_failed) {
            (_, Some(e)) => Err(e),
            (Some(doc), None) if opts.preview => crate::user_state::check_meal_plan_file(doc, rights.admin),
            (Some(doc), None) => crate::user_state::check_meal_plan_part(&self.pool, doc, plan_by.as_deref()).await,
            (None, None) => Ok(()),
        };
        if let Err(e) = checked {
            tracing::info!(caller = %self.caller.principal, error = %e, "the meal plan part of an import was refused");
            meal_plan.status = "failed";
            meal_plan.error = Some(e.to_string());
            plan_doc = None;
        }
        let can = Can {
            use_imported: rights.modify,
            definitions: rights.modify,
            accounts: rights.accounts && present,
            shopping: shopping_write && shopping.present,
            meal_plan: meal_plan_write && meal_plan.present && meal_plan.status != "failed",
        };
        let report = |preview: bool, c: &Computed| {
            let r = c.backup.clone().unwrap_or(ImportComputed { items: vec![], pictures: Default::default(), definitions: Default::default() });
            let mut items = r.items;
            if preview {
                // the server draws these ids when it applies
                for i in items.iter_mut().filter(|i| i.path.as_ref().is_some_and(|p| c.generated_ids.contains(p))) {
                    i.id = None;
                }
            }
            ImportReport {
                upload: upload.clone(),
                preview,
                preview_token: None,
                base_commit: None,
                commit: None,
                operation_id: None,
                outcome: None,
                changed: false,
                replayed: false,
                indexed: false,
                can: can.clone(),
                summary: Summary::of(&items),
                items,
                pictures: r.pictures,
                definitions: r.definitions,
                accounts: accounts.clone(),
                shopping: shopping.clone(),
                meal_plan: meal_plan.clone(),
            }
        };
        if opts.preview {
            let c = self.preview_computed(&spec).await?;
            let mut rep = report(true, &c);
            rep.preview_token = Some(c.token(&spec));
            rep.base_commit = Some(c.rev.clone());
            return Ok(rep);
        }
        let done = match self.run_bulk(spec, opts).await? {
            BulkRun::Done(d) => d,
            BulkRun::Preview(_) => unreachable!("a preview was not requested"),
        };
        let mut rep = report(false, &done.computed);
        rep.commit = done.commit.clone();
        rep.operation_id = Some(done.op_id.clone());
        rep.outcome = done.commit.as_ref().map(|_| if done.indexed { Outcome::SavedIndexed } else { Outcome::SavedIndexPending });
        rep.changed = done.changed;
        rep.replayed = done.replayed;
        rep.indexed = done.indexed;
        if accounts_doc.is_some() || shopping_doc.is_some() || plan_doc.is_some() {
            // the import-user-state rules: every account replaces the stored one of the same
            // name, a list, line, staple, aisle, plan entry ... the stored one of the same key,
            // others are kept; accounts, shopping lists and the plan together, all or nothing
            match crate::user_state::import_parts_by(&self.pool, accounts_doc.as_ref(), shopping_doc.as_ref(), plan_doc.as_ref(), plan_by.as_deref()).await {
                Ok(mut r) => {
                    let shop = r.shopping.take();
                    let plan = r.meal_plan.take();
                    if accounts_doc.is_some() {
                        accounts.status = "imported";
                        accounts.report = serde_json::to_value(&r).ok();
                        tracing::info!(caller = %self.caller.principal, accounts = r.accounts, "accounts taken in from an import");
                    }
                    if shopping_doc.is_some() {
                        shopping.status = "imported";
                        if let Some(s) = &shop {
                            tracing::info!(caller = %self.caller.principal, lists = s.lists_touched, skipped = s.skipped, "shopping lists taken in from an import");
                        }
                        shopping.report = Some(shop.map(|s| serde_json::to_value(&s).unwrap_or(Value::Null)).unwrap_or(Value::Null));
                    }
                    if plan_doc.is_some() {
                        meal_plan.status = "imported";
                        if let Some(p) = &plan {
                            tracing::info!(caller = %self.caller.principal, entries = p.entries.in_file, "meal plan taken in from an import");
                        }
                        meal_plan.report = Some(plan.map(|p| serde_json::to_value(&p).unwrap_or(Value::Null)).unwrap_or(Value::Null));
                    }
                }
                Err(e) => {
                    if accounts_doc.is_some() {
                        accounts.status = "failed";
                        accounts.error = Some(e.to_string());
                    }
                    if shopping_doc.is_some() {
                        shopping.status = "failed";
                        shopping.error = Some(e.to_string());
                    }
                    if plan_doc.is_some() {
                        meal_plan.status = "failed";
                        meal_plan.error = Some(e.to_string());
                    }
                }
            }
            rep.accounts = accounts;
            rep.shopping = shopping;
        }
        rep.meal_plan = meal_plan;
        Ok(rep)
    }

    /// Make the thumbnails an upload lacks, once per upload (`thumbnails_made`): every full
    /// picture in it without a thumbnail beside it, and without one in the index, gets one made
    /// from it ([`crate::imagegen::thumbnail`]; the picture itself is not changed), written to
    /// the upload's directory and listed as a `generated` staged picture, so the import writes it
    /// in the same commit as the picture. This covers every kind of import (backup, files,
    /// other apps' exports, git, folder, web addresses, samples), which all end in
    /// [`Self::backup_import_with`].
    ///
    /// The made thumbnails are not part of the upload: they are not held by the import limits
    /// (entries, unpacked bytes, files; each is at most `IMAGE_THUMB_MAX_BYTES`), so they never
    /// make a valid import fail, and they are not in its digest. A picture that is its own
    /// thumbnail gets none; one that cannot be decoded is imported without one (an `info` log
    /// line; also one larger than the server decodes, which is imported as it is). One picture
    /// at a time, each on the picture lane ([`crate::blocking::run_picture`]; a large picture
    /// alone); no lock is held. Two requests on the same upload at once
    /// write the same files (the same names and bytes, each in one step), and a request that
    /// ended half-way leaves the thumbnails it made for the next one.
    async fn add_staged_thumbnails(&self, staging: &Staging, mut staged: Staged) -> AppResult<Staged> {
        if staged.thumbnails_made {
            return Ok(staged);
        }
        let with_thumb: HashSet<String> = staged.pictures.iter().filter_map(|p| PicturePath::parse(&p.path).filter(|pp| pp.thumb).map(|pp| pp.hash)).collect();
        let want: Vec<(String, String, String)> = staged
            .pictures
            .iter()
            .filter_map(|p| PicturePath::parse(&p.path).filter(|pp| !pp.thumb && !with_thumb.contains(&pp.hash)).map(|pp| (p.path.clone(), p.file.clone(), pp.hash)))
            .collect();
        if !want.is_empty() {
            let paths: Vec<String> = want.iter().map(|(p, _, _)| p.clone()).collect();
            let known = db::picture_info(&self.pool, &paths).await?;
            let max_thumb = self.cfg.images.max_thumb_bytes;
            for (path, file, hash) in want {
                if known.get(&path).is_some_and(|i| i.thumb.is_some()) {
                    continue;
                }
                let name = format!("t{hash}");
                let (staging2, id, name2) = (staging.clone(), staged.id.clone(), name.clone());
                // made by an earlier request on this upload that ended before `upload.json` was
                // saved (written in one step, so a file that is there is whole); else the picture
                // is read first, so that its header says how it is admitted to the picture lane
                // (a large picture alone)
                let bytes = crate::blocking::unbounded(move || -> std::io::Result<Option<Vec<u8>>> {
                    if staging2.file(&id, &name2).is_file() {
                        return Ok(None);
                    }
                    std::fs::read(staging2.file(&id, &file)).map(Some)
                })
                .await??;
                let (staging2, id, name2) = (staging.clone(), staged.id.clone(), name.clone());
                let gate = bytes.as_deref().map(crate::imagegen::gate_for).unwrap_or(crate::blocking::PictureGate::Ordinary);
                let made = crate::blocking::run_picture(gate, move || -> AppResult<Result<bool, String>> {
                    let Some(bytes) = bytes else { return Ok(Ok(true)) };
                    Ok(match crate::imagegen::thumbnail(&bytes, max_thumb) {
                        Ok(Some(t)) => {
                            drop(bytes);
                            staging2.put_file(&id, &name2, &t.bytes)?;
                            Ok(true)
                        }
                        Ok(None) => Ok(false),
                        Err(why) => Err(why),
                    })
                })
                .await??;
                match made {
                    Ok(true) => staged.pictures.push(StagedPicture { path: PicturePath::thumbnail(&hash, MediaType::Jpeg).repo_path(), file: name, generated: true }),
                    Ok(false) => {}
                    Err(why) => tracing::info!(path = %path, why = %why, "import: no thumbnail was made for the picture"),
                }
            }
        }
        staged.thumbnails_made = true;
        let (staging2, saved) = (staging.clone(), staged.clone());
        crate::blocking::unbounded(move || staging2.save(&saved)).await??;
        Ok(staged)
    }

    /// Import one file from the server's disk (the `simmer import` command): a backup
    /// archive, a zip of recipe files, one `.cook` file or another app's export
    /// (`src/import_formats`). With `dry_run` nothing changes.
    pub async fn import_file(&self, file: &std::path::Path, req: ImportRequest, dry_run: bool) -> AppResult<ImportReport> {
        let staging = self.import_staging();
        let pending = staging.begin()?;
        let id = pending.id.clone();
        let name = file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "import".into());
        let staged = self.stage_import(pending, vec![Source { name, path: file.to_path_buf() }]).await?;
        if req.accounts && staged.accounts.is_none() {
            staging.remove_async(&id).await;
            return Err(AppError::BadRequest("--with-accounts: this file has no accounts part".into()));
        }
        let opts = if dry_run { BulkOptions { preview: true, ..Default::default() } } else { BulkOptions::latest() };
        let res = self.backup_import(&id, req, ImportRights::all(), opts).await;
        staging.remove_async(&id).await;
        res
    }

    /// Write a backup archive of the collection at the indexed commit into `out`: every
    /// `.cook` file, the pictures they use (with their thumbnails), the definitions file, the
    /// shopping lists when there is any shopping-list state, the meal plan when it has entries
    /// and, with `with_accounts`, the accounts. Reads Git objects only; the clone is neither
    /// fetched nor locked.
    pub async fn export_backup<W: Write + Seek + Send + 'static>(&self, out: W, with_accounts: bool) -> AppResult<(Manifest, W)> {
        self.export_backup_with(out, with_accounts, true, true).await
    }

    /// [`Self::export_backup`]; `with_shopping` false leaves the shopping part out (a visitor
    /// who may not see the shopping lists), `with_plan` false the meal plan part (a visitor who
    /// may not see the plan). The feature switches do not matter: the lists and the plan are
    /// kept while they are off, and so is their backup.
    pub async fn export_backup_with<W: Write + Seek + Send + 'static>(&self, out: W, with_accounts: bool, with_shopping: bool, with_plan: bool) -> AppResult<(Manifest, W)> {
        self.export_archive(out, with_accounts, with_shopping, with_plan, None).await
    }

    /// A backup archive of the recipes `refs` names (ids, slugs or paths) only: those `.cook`
    /// files and the pictures they use (with their thumbnails), in the same format as the
    /// whole backup, without the definitions file and never with accounts. It goes back in
    /// through Import like any backup. An unknown reference refuses the whole request.
    pub async fn export_selection<W: Write + Seek + Send + 'static>(&self, out: W, refs: &[String]) -> AppResult<(Manifest, W)> {
        let paths: HashSet<String> = self.resolve_selection(refs).await?.into_iter().collect();
        self.export_archive(out, false, false, false, Some(paths)).await
    }

    /// The archive writer behind [`Self::export_backup`] and [`Self::export_selection`]:
    /// `selection` limits the recipes to these paths (and leaves out the definitions file).
    async fn export_archive<W: Write + Seek + Send + 'static>(&self, out: W, with_accounts: bool, with_shopping: bool, with_plan: bool, selection: Option<HashSet<String>>) -> AppResult<(Manifest, W)> {
        let head = db::get_state(&self.pool, "indexed_head")
            .await?
            .ok_or_else(|| AppError::Unavailable("the collection is not indexed yet; try again when the server is ready".into()))?;
        let dir = self.cfg.repo_dir.clone();
        let (ok, listing) = super::git_output(&dir, &["ls-tree", "-r", "-z", "--long", "--full-tree", &head]).await?;
        if !ok {
            return Err(AppError::Git(format!("cannot list the repository at {head}")));
        }
        let listing = String::from_utf8_lossy(&listing);
        let mut files: Vec<(String, TreeEntry)> = listing
            .split('\0')
            .filter(|s| !s.is_empty())
            .filter_map(crate::git::parse_ls_tree_long)
            .filter(|(p, e)| e.is_regular_file() && (safe_rel_path(p).is_ok() || p == DEFINITIONS_PATH || PicturePath::parse(p).is_some()))
            .collect();
        files.sort_by(|a, b| a.0.cmp(&b.0));
        let too_big = |p: &str, e: &TreeEntry| {
            let big = e.size.is_some_and(|n| n > images::MAX_PICTURE_BLOB_BYTES);
            if big {
                tracing::warn!(path = %p, size = ?e.size, "export: a file larger than 32 MiB is left out of the backup");
            }
            big
        };
        let chosen = |p: &str| match &selection {
            Some(paths) => p.ends_with(".cook") && paths.contains(p),
            None => p.ends_with(".cook") || p == DEFINITIONS_PATH,
        };
        let recipes: Vec<(String, TreeEntry)> = files.iter().filter(|(p, e)| chosen(p) && !too_big(p, e)).cloned().collect();
        if let Some(paths) = &selection
            && let Some(gone) = paths.iter().find(|p| !recipes.iter().any(|(r, _)| r == *p))
        {
            return Err(AppError::NotFound(format!("recipe {gone} is not in the collection any more (or too large to export); reload and try again")));
        }
        let accounts = if with_accounts { Some(crate::user_state::export_parts(&self.pool, true, false).await?) } else { None };
        // the shopping part: only when there is something in it
        let shopping = match with_shopping {
            true => Some(crate::user_state::export_parts(&self.pool, false, true).await?).filter(|d| !crate::user_state::shopping_is_empty(&d["shopping"])),
            false => None,
        };
        // the meal plan part: only when the plan has entries
        let plan = match with_plan {
            true => Some(crate::user_state::export_with(&self.pool, crate::user_state::Parts { meal_plan: true, ..Default::default() }).await?).filter(|d| d.get("meal_plan").is_some()),
            false => None,
        };

        let (tx, mut rx) = tokio::sync::mpsc::channel::<Feed>(8);
        let (refs_tx, refs_rx) = tokio::sync::oneshot::channel::<HashSet<String>>();
        let subdir = self.cfg.recipes_subdir.clone();
        // the archive writer: on the blocking pool under a permit of the archive lane (at most
        // two archives written at once, zip exports included). No lock is held. It also parses
        // the recipe texts for their picture references and hands them back when the recipes
        // are done. A dropped request stops the feeding; the writer then finishes what it has
        // and its result is thrown away. A panic in it is raised again here.
        let writer = crate::blocking::start(&crate::blocking::ARCHIVE, move || -> AppResult<(Manifest, W)> {
            let mut w = ArchiveWriter::new(out);
            let mut refs: HashSet<String> = HashSet::new();
            let mut refs_tx = Some(refs_tx);
            while let Some(item) = rx.blocking_recv() {
                match item {
                    Feed::File(path, bytes) => {
                        if refs_tx.is_some()
                            && let Ok(t) = std::str::from_utf8(&bytes)
                        {
                            refs.extend(images::pictures_of_text(t).all());
                        }
                        w.add_repo_file(&path, &bytes)?;
                    }
                    Feed::RecipesDone => {
                        if let Some(t) = refs_tx.take() {
                            let _ = t.send(std::mem::take(&mut refs));
                        }
                    }
                }
            }
            if let Some(doc) = &accounts {
                w.add_accounts(doc)?;
            }
            if let Some(doc) = &shopping {
                w.add_shopping(doc)?;
            }
            if let Some(doc) = &plan {
                w.add_meal_plan(doc)?;
            }
            w.finish(&subdir)
        })
        .await?;
        let feed = async {
            for batch in chunks(&recipes) {
                if !send_batch(&dir, &tx, batch).await? {
                    return Ok(());
                }
            }
            if tx.send(Feed::RecipesDone).await.is_err() {
                return Ok(());
            }
            // every referenced picture and the thumbnails of its hash
            let Ok(refs) = refs_rx.await else { return Ok(()) }; // the writer stopped
            let hashes: HashSet<String> = refs.iter().filter_map(|r| PicturePath::parse(r).map(|p| p.hash)).collect();
            let pictures: Vec<(String, TreeEntry)> = files
                .iter()
                .filter(|(p, e)| PicturePath::parse(p).is_some_and(|pp| hashes.contains(&pp.hash) && (pp.thumb || refs.contains(p))) && !too_big(p, e))
                .cloned()
                .collect();
            for batch in chunks(&pictures) {
                if !send_batch(&dir, &tx, batch).await? {
                    return Ok(());
                }
            }
            Ok::<(), AppError>(())
        };
        let fed = feed.await;
        drop(tx);
        let written = writer.join_or(|e| AppError::Internal(format!("writing the backup archive: {e}"))).await?;
        fed?;
        written
    }

    /// `simmer export-backup FILE`: the archive is written next to `file` and renamed into
    /// place when it is complete, readable by its owner only.
    pub async fn export_backup_to_file(&self, file: &std::path::Path, with_accounts: bool) -> AppResult<Manifest> {
        use std::os::unix::fs::OpenOptionsExt;
        let name = file.file_name().ok_or_else(|| AppError::BadRequest(format!("{} is not a file name", file.display())))?;
        let tmp = file.with_file_name(format!(".{}.part", name.to_string_lossy()));
        let _ = std::fs::remove_file(&tmp);
        let out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|e| AppError::BadRequest(format!("cannot write {}: {e}", tmp.display())))?;
        let res = self.export_backup(out, with_accounts).await.and_then(|(m, f)| {
            f.sync_all()?;
            std::fs::rename(&tmp, file)?;
            Ok(m)
        });
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res
    }
}

/// What the export hands to its archive writer: a file, or the end of the recipe files (whose
/// texts name the pictures).
enum Feed {
    File(String, Vec<u8>),
    RecipesDone,
}

/// Read one run of files from Git and hand them to the archive writer. `false`: the writer
/// stopped (its error is reported by the caller).
async fn send_batch(dir: &std::path::Path, tx: &tokio::sync::mpsc::Sender<Feed>, batch: &[(String, TreeEntry)]) -> AppResult<bool> {
    let mut shas: Vec<String> = batch.iter().map(|(_, e)| e.sha.clone()).collect();
    shas.sort();
    shas.dedup();
    let mut blobs = super::read_blobs(dir, &shas).await?;
    // how many files of the batch still need each blob: the last one takes it, the others
    // get a copy (files with the same content)
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for (_, e) in batch {
        *uses.entry(e.sha.as_str()).or_default() += 1;
    }
    for (p, e) in batch {
        let left = uses.get_mut(e.sha.as_str()).expect("counted above");
        *left -= 1;
        let b = if *left == 0 { blobs.remove(&e.sha) } else { blobs.get(&e.sha).cloned() };
        let Some(b) = b else { continue };
        if tx.send(Feed::File(p.clone(), b)).await.is_err() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Split `files` into runs of at most [`EXPORT_CHUNK_FILES`] files and [`EXPORT_CHUNK_BYTES`]
/// bytes (a larger file is a run of its own).
fn chunks(files: &[(String, TreeEntry)]) -> Vec<&[(String, TreeEntry)]> {
    let mut out = vec![];
    let (mut start, mut bytes) = (0, 0u64);
    for (i, (_, e)) in files.iter().enumerate() {
        let size = e.size.unwrap_or(0);
        if i > start && (i - start >= EXPORT_CHUNK_FILES || bytes + size > EXPORT_CHUNK_BYTES) {
            out.push(&files[start..i]);
            start = i;
            bytes = 0;
        }
        bytes += size;
    }
    if start < files.len() {
        out.push(&files[start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    //! The lookups that replaced the scan of every recipe give the same matches: compared on
    //! generated collections with many ties (several recipes with one title or one link).
    use std::collections::BTreeMap;

    use super::*;
    use crate::service::bulk::SnapFile;

    /// A small deterministic generator (no seed from the clock: a failure reproduces).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
            xs[(self.next() as usize) % xs.len()]
        }
        fn chance(&mut self, pct: u64) -> bool {
            self.next() % 100 < pct
        }
    }

    const DISHES: &[&str] = &["Pulled Pork", "Garlic Confit", "Easy Garlic Confit", "Pie", "Pierogi", "Danish Dough", "Plum Galette", "Mac & Cheese", "Mac and Cheese", "Chef's Salad", "Soup", "!!!"];
    const MARKERS: &[&str] = &["", "", "", " 2", " (2)", " copy", " Copy 2", " Recipe", " 1", " 12", " 123"];
    const LINKS: &[&str] = &[
        "https://www.example.com/recipes/pulled-pork/",
        "http://example.com/recipes/pulled-pork?utm_source=x",
        "https://example.com/garlic",
        "Half Baked Harvest, https://www.halfbakedharvest.com/plum-galette/",
        "https://www.instagram.com/halfbakedharvest/",
        "https://youtu.be/abc?si=1",
        "https://www.youtube.com/watch?v=abc&t=42s",
        "https://www.seriouseats.com/",
        "Grandma",
    ];
    const LINK_KEYS: &[&str] = &["source", "Source URL", "url", "source-url", "source.url", "link"];

    fn recipe(g: &mut Lcg, id: Option<Uuid>) -> String {
        let mut front = String::new();
        if let Some(id) = id {
            front.push_str(&format!("id: {id}\n"));
        }
        if !g.chance(10) {
            let copy_of = if g.chance(10) { "Copy of " } else { "" };
            front.push_str(&format!("title: \"{copy_of}{}{}\"\n", g.pick(DISHES), g.pick(MARKERS)));
        }
        for _ in 0..(g.next() % 3) {
            front.push_str(&format!("{}: \"{}\"\n", g.pick(LINK_KEYS), g.pick(LINKS)));
        }
        format!("---\n{front}---\n\nCook @thing{{{}%g}}.\n", g.next() % 1000)
    }

    fn snapshot(g: &mut Lcg, n: usize) -> Snapshot {
        let mut files = BTreeMap::new();
        for i in 0..n {
            let id = Uuid::from_u128(0x1000 + i as u128);
            let keep_id = g.chance(70);
            let text = recipe(g, keep_id.then_some(id));
            // stems that collide with the uploads' names, with copies beside them
            let path = match g.next() % 4 {
                0 => format!("recipes/r{}.cook", i % 7),
                1 => format!("recipes/r{}-{}.cook", i % 7, i),
                2 => format!("recipes/r{}-x{}.cook", i % 7, i),
                _ => format!("recipes/other{i}.cook"),
            };
            files.insert(path, SnapFile { sha: format!("{i:040x}"), text: Some(text) });
        }
        Snapshot { files, blocked: BTreeMap::new() }
    }

    #[test]
    fn candidate_lookup_finds_what_the_scan_finds() {
        for seed in 0..40u64 {
            let mut g = Lcg(seed);
            let snap = snapshot(&mut g, 120);
            let cat = Catalogue::new(&snap);
            let mut probable = 0;
            for _ in 0..200 {
                let text = recipe(&mut g, None);
                let parsed = cooklang::parse(&text);
                let title = parsed.derive("recipes/in.cook").title.unwrap_or_else(|| "in".into());
                let (tkey, links) = (TitleKey::new(&title), recipe_links(&parsed.metadata));
                let want = cat.probable_match_scan(&tkey, &links);
                assert_eq!(cat.probable_match(&tkey, &links), want, "seed {seed}: {text}");
                probable += want.is_some() as usize;
            }
            assert!(probable > 20, "seed {seed}: the corpus should produce matches ({probable})");
        }
    }

    #[test]
    fn copy_paths_are_those_the_scan_finds() {
        let mut g = Lcg(7);
        let snap = snapshot(&mut g, 300);
        for name in ["recipes/r1.cook", "recipes/r3.cook", "recipes/r-1.cook", "recipes/other4.cook", "recipes/zz.cook", "recipes/r.cook"] {
            let fast = copy_paths(&snap, name);
            SCAN_ALL.set(true);
            let slow = copy_paths(&snap, name);
            SCAN_ALL.set(false);
            assert_eq!(fast, slow, "{name}");
        }
    }
}
