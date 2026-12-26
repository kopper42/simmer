//! Export backup and Import (docs/BACKUP.md): the archive format, reading an upload into the
//! staging area, and merging tag and category definitions. Nothing here touches the recipe
//! repository or the database; `src/service/backup.rs` does that.
//!
//! # The archive
//!
//! A `.zip` file:
//!
//! ```text
//! simmer-backup.json              the manifest
//! recipes/<repository path>       every .cook file, the picture files they use and
//!                                 recipe-taxonomy.json, exactly as they are in the repository
//! accounts/user-state.json        only when an administrator asked for it: the accounts of
//!                                 `simmer export-user-state` (no shopping lists)
//! shopping/user-state.json        when there is shopping-list state and the exporter may see
//!                                 the lists: the `shopping` of `simmer export-user-state`
//!                                 (no accounts); format version 2 on
//! meal-plan/user-state.json       when the plan has entries and the exporter may see it: the
//!                                 `meal_plan` of `simmer export-user-state`; version 3 on
//! ```
//!
//! Unpacked, `recipes/` is a usable folder of Cooklang files.
//!
//! # Versions
//!
//! Version 1 had the recipe and accounts parts. Version 2 added the shopping part and the
//! manifest's `shopping` field. Version 3 added the meal plan part and the manifest's
//! `meal_plan` field; an archive is written as version 3 only when it holds the plan part or a
//! shopping part of user-state version 5 (a list built from the plan), and as version 2
//! otherwise, so the release before the meal plan reads it. A reader takes every version up to
//! [`VERSION`] and refuses a newer one; a version 1 archive has no shopping part, so nothing
//! happens to the lists, and an archive older than version 3 leaves the plan alone.
//!
//! Version 4 is written when a part is a user-state document of version 6: the plan has an
//! entry on the shelf or a tick, or a list holds a recipe built from the shelf
//! (docs/MEAL_PLAN.md section 14.9). Without them the archive is written as version 3 or 2, as
//! before, so the release before reads it. The parts and the manifest are the same as in
//! version 3.
//!
//! # Reading an upload
//!
//! An upload is one or more files: `.cook` files, zip archives of them, a backup archive, or
//! the exports of other recipe apps (`src/import_formats`: Paprika, Mealie, Tandoor, Nextcloud
//! Cookbook, schema.org Recipe JSON), which are converted to `.cook` text here, after the
//! archive or tree that holds them has been read, so that the rest of Import sees only recipe
//! files and pictures.
//! [`Pending::stage`] reads them once and keeps what Import can use under names the server
//! chooses (`r/<n>`, `p/<n>`), so no name from an archive is ever used as a file name. An
//! entry with an unsafe name (absolute, `..`, a drive prefix), a symbolic link, an encrypted
//! entry and a file that is not a recipe, a picture or the definitions file are reported and
//! left out; they do not stop the rest. Too many entries, or more unpacked bytes than the
//! limit, refuse the whole upload.
//!
//! A directory tree (a git clone or a folder on the server, `src/service/backup_source.rs`)
//! is read the same way by [`Pending::stage_tree`]: every file goes through the per-entry
//! rules of the archive reader; `.git` and hidden names are passed over, links are reported.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::images::{self, PicturePath};
use crate::import_formats::{self, ConvertedRecipe};
use crate::taxonomy::{self, Definitions, TagGroup, DEFINITIONS_PATH};

/// `format` of the manifest.
pub const FORMAT: &str = "simmer-backup";
/// `version` of the manifest this server writes when the archive holds the shelf or a tick of
/// the meal plan (a part of user-state version 6), and the newest it reads.
pub const VERSION: u64 = 4;
/// `version` of an archive that holds the meal plan but no shelf entry and no tick.
pub const VERSION_WITHOUT_SHELF: u64 = 3;
/// `version` of an archive that holds nothing of the meal plan.
pub const VERSION_WITHOUT_PLAN: u64 = 2;
/// The manifest's name in the archive.
pub const MANIFEST_PATH: &str = "simmer-backup.json";
/// The directory of the recipe part in the archive.
pub const RECIPES_DIR: &str = "recipes";
/// The accounts part.
pub const ACCOUNTS_PATH: &str = "accounts/user-state.json";
/// The shopping part (format version 2 on).
pub const SHOPPING_PATH: &str = "shopping/user-state.json";
/// The meal plan part (format version 3 on).
pub const MEAL_PLAN_PATH: &str = "meal-plan/user-state.json";
/// Largest manifest read.
const MANIFEST_MAX_BYTES: usize = 64 * 1024;
/// Largest accounts part read.
const ACCOUNTS_MAX_BYTES: usize = 16 * 1024 * 1024;
/// Largest shopping part read (lists keep their removed and ticked lines and their history).
const SHOPPING_MAX_BYTES: usize = 64 * 1024 * 1024;
/// Largest meal plan part read (a year of dinners is a few hundred entries).
const MEAL_PLAN_MAX_BYTES: usize = 16 * 1024 * 1024;
/// At most this many entries that were left out are listed one by one; the rest are counted.
const MAX_NOTES: usize = 200;
/// Why a file of an upload is not taken.
const NOT_IMPORTED: &str = "not a recipe file (.cook), a picture or the definitions file";

// ----- the manifest and the writer --------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    /// `.cook` files.
    pub recipes: usize,
    /// Picture files, thumbnails included.
    pub pictures: usize,
    /// 1 when the definitions file is in the archive.
    pub definitions: usize,
}

/// `simmer-backup.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub version: u64,
    pub created_at: DateTime<Utc>,
    /// The version of the Simmer that wrote the archive.
    pub simmer_version: String,
    /// `recipes.subdir` of the server that wrote it (the folder new recipes go to; empty: the
    /// repository's top folder). Information only.
    #[serde(default)]
    pub recipes_subdir: String,
    pub counts: Counts,
    /// Whether `accounts/user-state.json` is in the archive.
    pub accounts: bool,
    /// Whether `shopping/user-state.json` is in the archive (false in a version 1 manifest).
    #[serde(default)]
    pub shopping: bool,
    /// Whether `meal-plan/user-state.json` is in the archive. Left out when false, so an
    /// archive without a plan has the manifest of version 2.
    #[serde(default, skip_serializing_if = "<&bool as std::ops::Not>::not")]
    pub meal_plan: bool,
}

/// Writes an archive. Files are added one at a time, so the caller never has to hold more
/// than one of them.
pub struct ArchiveWriter<W: Write + Seek> {
    /// Buffered: the zip writer makes many small writes (headers, deflate blocks).
    zip: zip::ZipWriter<std::io::BufWriter<W>>,
    counts: Counts,
    accounts: bool,
    shopping: bool,
    meal_plan: bool,
    /// A part is a user-state document of version 6 (the shelf, a tick).
    shelf: bool,
    /// The shopping part is a user-state document of version 5 (it has plan values).
    shopping_plan: bool,
}

fn zip_err(e: zip::result::ZipError) -> AppError {
    AppError::Internal(format!("writing the backup archive failed: {e}"))
}

/// Why an archive entry is not read, or `None` when it is a standard one: Import reads stored
/// and deflate entries without a password only (the zip crate is built without its other
/// decoders). Every zip reader asks this before it opens an entry, from the central directory
/// alone, so nothing of such an entry is decoded.
pub(crate) fn nonstandard_entry(entry: &str, method: zip::CompressionMethod, encrypted: bool) -> Option<String> {
    // the number itself: the crate's constants for the methods it is built without are all
    // `Unsupported(n)`, so a match on them could not tell bzip2 from zstd
    #[allow(deprecated)]
    let n = method.to_u16();
    let what = if n == 99 {
        "is AES-encrypted".to_string()
    } else if encrypted {
        "is encrypted with a password".to_string()
    } else {
        let name = match n {
            0 | 8 => return None,
            1 => "shrink",
            2..=5 => "reduce",
            6 => "implode",
            9 => "deflate64",
            10 => "PKWARE DCL implode",
            12 => "bzip2",
            14 => "LZMA",
            16 => "IBM z/OS CMPSC",
            18 => "IBM TERSE",
            19 => "IBM LZ77",
            20 | 93 => "zstd",
            94 => "MP3",
            95 => "xz",
            96 => "JPEG",
            97 => "WavPack",
            98 => "PPMd",
            _ => return Some(nonstandard_text(entry, &format!("uses compression method {n}, which Import does not know"))),
        };
        format!("is compressed with {name}")
    };
    Some(nonstandard_text(entry, &what))
}

fn nonstandard_text(entry: &str, what: &str) -> String {
    format!("{entry} {what}; Import reads standard zip archives only (stored or deflate entries, no password): save the archive again as a standard zip")
}

impl<W: Write + Seek> ArchiveWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            zip: zip::ZipWriter::new(std::io::BufWriter::with_capacity(64 * 1024, out)),
            counts: Counts::default(),
            accounts: false,
            shopping: false,
            meal_plan: false,
            shopping_plan: false,
            shelf: false,
        }
    }

    fn put(&mut self, name: &str, bytes: &[u8], compress: bool) -> AppResult<()> {
        let method = if compress { zip::CompressionMethod::Deflated } else { zip::CompressionMethod::Stored };
        let opts = zip::write::SimpleFileOptions::default().compression_method(method).unix_permissions(0o644);
        self.zip.start_file(name, opts).map_err(zip_err)?;
        self.zip.write_all(bytes)?;
        Ok(())
    }

    /// One file of the repository at its repository path. Counted by what it is.
    pub fn add_repo_file(&mut self, path: &str, bytes: &[u8]) -> AppResult<()> {
        let picture = PicturePath::parse(path).is_some();
        if !picture && path != DEFINITIONS_PATH {
            // a recipe file: no `..`, no hidden or empty component, ends in .cook
            crate::git::safe_rel_path(path)?;
        }
        if path == DEFINITIONS_PATH {
            self.counts.definitions = 1;
        } else if picture {
            self.counts.pictures += 1;
        } else {
            self.counts.recipes += 1;
        }
        // pictures are compressed already
        self.put(&format!("{RECIPES_DIR}/{path}"), bytes, !picture)
    }

    /// The accounts part (the document `user_state::export` returns).
    pub fn add_accounts(&mut self, doc: &Value) -> AppResult<()> {
        let text = serde_json::to_vec_pretty(doc).map_err(|e| AppError::Internal(format!("user state: {e}")))?;
        self.accounts = true;
        self.put(ACCOUNTS_PATH, &text, true)
    }

    /// The shopping part (the document `user_state::export_parts` returns with the shopping
    /// lists only).
    pub fn add_shopping(&mut self, doc: &Value) -> AppResult<()> {
        let text = serde_json::to_vec_pretty(doc).map_err(|e| AppError::Internal(format!("shopping lists: {e}")))?;
        self.shopping = true;
        self.shopping_plan = doc["version"].as_u64().is_some_and(|v| v > crate::user_state::EXPORT_VERSION_WITHOUT_PLAN);
        self.shelf |= doc["version"].as_u64().is_some_and(|v| v > crate::user_state::EXPORT_VERSION_WITHOUT_SHELF);
        self.put(SHOPPING_PATH, &text, true)
    }

    /// The meal plan part (the document `user_state::export_with` returns with the meal plan
    /// only).
    pub fn add_meal_plan(&mut self, doc: &Value) -> AppResult<()> {
        let text = serde_json::to_vec_pretty(doc).map_err(|e| AppError::Internal(format!("meal plan: {e}")))?;
        if text.len() > MEAL_PLAN_MAX_BYTES {
            return Err(AppError::BadRequest("the meal plan exceeds the 16 MiB backup part limit. Use simmer export-user-state and import-user-state for this plan".into()));
        }
        self.meal_plan = true;
        self.shelf |= doc["version"].as_u64().is_some_and(|v| v > crate::user_state::EXPORT_VERSION_WITHOUT_SHELF);
        self.put(MEAL_PLAN_PATH, &text, true)
    }

    /// Write the manifest and close the archive.
    pub fn finish(mut self, recipes_subdir: &str) -> AppResult<(Manifest, W)> {
        let manifest = Manifest {
            format: FORMAT.into(),
            version: if self.shelf {
                VERSION
            } else if self.meal_plan || self.shopping_plan {
                VERSION_WITHOUT_SHELF
            } else {
                VERSION_WITHOUT_PLAN
            },
            created_at: Utc::now(),
            simmer_version: env!("CARGO_PKG_VERSION").into(),
            recipes_subdir: recipes_subdir.into(),
            counts: self.counts.clone(),
            accounts: self.accounts,
            shopping: self.shopping,
            meal_plan: self.meal_plan,
        };
        let mut text = serde_json::to_vec_pretty(&manifest).map_err(|e| AppError::Internal(format!("manifest: {e}")))?;
        text.push(b'\n');
        self.put(MANIFEST_PATH, &text, true)?;
        let out = self.zip.finish().map_err(zip_err)?;
        let out = out.into_inner().map_err(|e| AppError::Internal(format!("writing the backup archive failed: {}", e.error())))?;
        Ok((manifest, out))
    }
}

// ----- choices ----------------------------------------------------------------------------------

/// What to do with an imported recipe that matches one in the collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    /// Leave the collection's recipe as it is; the imported one is not taken.
    KeepMine,
    /// Replace the text of the collection's recipe, at its path and with its id.
    UseImported,
    /// Add the imported recipe as a separate recipe (a free path; a new id when it shares one).
    KeepBoth,
}

impl Choice {
    pub const ALL: [Choice; 3] = [Choice::KeepMine, Choice::UseImported, Choice::KeepBoth];

    pub fn as_str(self) -> &'static str {
        match self {
            Choice::KeepMine => "keep_mine",
            Choice::UseImported => "use_imported",
            Choice::KeepBoth => "keep_both",
        }
    }

    /// `keep_mine` or `keep-mine`, and so on.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase().replace('-', "_");
        Choice::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

/// The choices of one apply (or preview) step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choices {
    /// For every certain match without its own choice. Default: keep mine.
    pub on_certain: Option<Choice>,
    /// For every probable match without its own choice. Default: keep both.
    pub on_probable: Option<Choice>,
    /// Per recipe, by its `index` in the preview.
    pub items: std::collections::BTreeMap<usize, Choice>,
}

impl Choices {
    pub fn certain(&self, index: usize) -> Choice {
        self.items.get(&index).copied().or(self.on_certain).unwrap_or(Choice::KeepMine)
    }

    pub fn probable(&self, index: usize) -> Choice {
        self.items.get(&index).copied().or(self.on_probable).unwrap_or(Choice::KeepBoth)
    }

    /// Does any choice ask for a replacement? (It needs the `modify` group.)
    pub fn replaces(&self) -> bool {
        self.on_certain == Some(Choice::UseImported) || self.on_probable == Some(Choice::UseImported) || self.items.values().any(|c| *c == Choice::UseImported)
    }

    /// A stable form for the request hash.
    pub fn canonical(&self) -> Value {
        serde_json::json!({
            "on_certain": self.on_certain.map(Choice::as_str),
            "on_probable": self.on_probable.map(Choice::as_str),
            "items": self.items.iter().map(|(i, c)| serde_json::json!([i, c.as_str()])).collect::<Vec<_>>(),
        })
    }
}

// ----- the report -------------------------------------------------------------------------------

/// The recipe of the collection an imported one matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExistingRecipe {
    pub path: String,
    pub id: Uuid,
    pub title: String,
    /// Git blob sha of its file at the commit the report was computed from.
    pub revision: String,
}

/// One line of the report: an uploaded recipe file, or an entry that was left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ItemReport {
    /// The recipe's number in this upload: the key of `choices` and of the route that returns
    /// its text. `null` for an entry that is not a readable recipe file.
    pub index: Option<usize>,
    /// The name it was uploaded under (in an archive, its path there).
    pub name: String,
    pub title: Option<String>,
    /// The id the recipe has after the import. `null` in a preview when the server will draw
    /// a new one, and for a file that was not taken.
    pub id: Option<Uuid>,
    /// `new`, `identical`, `certain` or `probable`; `null` when the file could not be read.
    #[serde(rename = "match")]
    pub kind: Option<&'static str>,
    /// Why it matches: `same_id`, `same_content`, `same_title`, `same_source`.
    pub reasons: Vec<&'static str>,
    pub existing: Option<ExistingRecipe>,
    /// The choices on offer (certain and probable matches only).
    pub choices: Vec<Choice>,
    pub default_choice: Option<Choice>,
    /// The choice this report was computed with.
    pub choice: Option<Choice>,
    /// `added`, `replaced`, `kept`, `skipped` or `failed`.
    pub result: &'static str,
    /// Where the recipe is (or would be) written; for `kept` and `skipped`, the matching
    /// recipe's path.
    pub path: Option<String>,
    /// Why, in a sentence, for everything that is not a plain `added`.
    pub reason: Option<String>,
    /// Set when the recipe was converted from another app's export (docs/BACKUP.md,
    /// "Exports from other apps").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub converted: Option<Conversion>,
}

/// How a recipe was converted from another app's export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversion {
    /// `paprika`, `mealie`, `tandoor`, `nextcloud-cookbook` or `schema-org`.
    pub format: String,
    /// The entry of the upload it was read from.
    pub entry: String,
    /// What was guessed or left out, a sentence each.
    pub warnings: Vec<String>,
}

impl ItemReport {
    pub fn note(name: &str, result: &'static str, reason: impl Into<String>) -> Self {
        ItemReport {
            index: None,
            name: name.to_string(),
            title: None,
            id: None,
            kind: None,
            reasons: vec![],
            existing: None,
            choices: vec![],
            default_choice: None,
            choice: None,
            result,
            path: None,
            reason: Some(reason.into()),
            converted: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub added: usize,
    pub replaced: usize,
    pub kept: usize,
    pub skipped: usize,
    pub failed: usize,
    /// Recipes converted from another app's export, by format; absent when there are none.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub formats: std::collections::BTreeMap<String, usize>,
}

impl Summary {
    pub fn of(items: &[ItemReport]) -> Self {
        let mut s = Summary::default();
        for i in items {
            if let Some(c) = &i.converted {
                *s.formats.entry(c.format.clone()).or_default() += 1;
            }
            match i.result {
                "added" => s.added += 1,
                "replaced" => s.replaced += 1,
                "kept" => s.kept += 1,
                "skipped" => s.skipped += 1,
                _ => s.failed += 1,
            }
        }
        s
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PictureProblem {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PicturesReport {
    /// Picture files (thumbnails included) written with the recipes.
    pub added: usize,
    /// Referenced pictures the collection already has.
    pub present: usize,
    /// Referenced pictures that are neither in the upload nor in the collection; the
    /// recipes keep their references.
    pub missing: usize,
    /// Picture files of the upload that were refused.
    pub failed: Vec<PictureProblem>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct GroupMember {
    pub group: String,
    pub tag: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DefinitionsReport {
    /// The upload has a definitions file.
    pub present: bool,
    /// The collection's definitions file changes (or would).
    pub changed: bool,
    pub added_tags: Vec<String>,
    pub added_categories: Vec<String>,
    pub added_groups: Vec<String>,
    pub added_group_members: Vec<GroupMember>,
    /// What the two files disagree about; the collection's side is kept every time.
    pub conflicts: Vec<String>,
    /// Why the definitions were not taken at all.
    pub skipped: Option<String>,
}

/// Add what `theirs` defines and `mine` does not. Nothing of `mine` is removed, renamed or
/// moved: a name that exists in another spelling, and a tag that is in another group, stay
/// as they are and are reported.
pub fn merge_definitions(mine: &Definitions, theirs: &Definitions) -> (Definitions, DefinitionsReport) {
    let mut out = mine.clone();
    let mut rep = DefinitionsReport { present: true, ..Default::default() };
    let key = |s: &str| s.trim().to_lowercase();
    for kind in ["tag", "category"] {
        for name in theirs.list(kind) {
            if out.list(kind).iter().any(|x| x == name) {
                continue;
            }
            if let Some(have) = out.list(kind).iter().find(|x| key(x) == key(name)) {
                rep.conflicts.push(format!("the {kind} {name:?} is written {have:?} in this collection; kept as {have:?}"));
                continue;
            }
            if let Err(e) = taxonomy::check_name(name) {
                rep.conflicts.push(format!("the {kind} {name:?} cannot be defined ({e}); left out"));
                continue;
            }
            out.list_mut(kind).push(name.clone());
            if kind == "tag" { rep.added_tags.push(name.clone()) } else { rep.added_categories.push(name.clone()) }
        }
    }
    let mut groups = out.tag_groups.clone();
    let mut added_groups = vec![];
    let mut added_members = vec![];
    let mut conflicts = vec![];
    for g in &theirs.tag_groups {
        if taxonomy::check_name(&g.name).is_err() {
            conflicts.push(format!("the tag group {:?} has a name that cannot be used; left out", g.name));
            continue;
        }
        let at = match groups.iter().position(|x| key(&x.name) == key(&g.name)) {
            Some(i) => i,
            None => {
                groups.push(TagGroup { name: g.name.clone(), tags: vec![] });
                added_groups.push(g.name.clone());
                groups.len() - 1
            }
        };
        for t in &g.tags {
            let owner = groups.iter().position(|x| x.tags.iter().any(|m| key(m) == key(t)));
            match owner {
                Some(o) if o == at => {}
                Some(o) => conflicts.push(format!(
                    "the tag {t:?} is in the group {:?} in this collection and in {:?} in the import; left in {:?}",
                    groups[o].name, g.name, groups[o].name
                )),
                None if taxonomy::check_name(t).is_err() => conflicts.push(format!("the tag {t:?} of the group {:?} has a name that cannot be used; left out", g.name)),
                None => {
                    groups[at].tags.push(t.clone());
                    added_members.push(GroupMember { group: groups[at].name.clone(), tag: t.clone() });
                }
            }
        }
    }
    match taxonomy::check_groups(&groups) {
        Ok(()) => {
            out.tag_groups = groups;
            rep.added_groups = added_groups;
            rep.added_group_members = added_members;
            rep.conflicts.extend(conflicts);
        }
        Err(e) => rep.conflicts.push(format!("the imported tag groups cannot be combined with this collection's ({e}); the groups were left as they are")),
    }
    rep.changed = out != *mine;
    (out, rep)
}

// ----- the staging area -------------------------------------------------------------------------

/// The limits of one upload.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Entries in one archive.
    pub max_entries: usize,
    /// Bytes read out of the archives of one upload.
    pub unpacked_max_bytes: u64,
    /// Recipe files in one upload (`IMPORT_MAX_FILES`).
    pub max_recipes: usize,
    /// One recipe file (`IMPORT_MAX_FILE_BYTES` / `MAX_RECIPE_BYTES`).
    pub recipe_max_bytes: usize,
    /// All recipe files together (`IMPORT_MAX_TOTAL_BYTES`).
    pub recipes_total_max_bytes: usize,
    /// One picture (`IMAGE_MAX_BYTES`).
    pub picture_max_bytes: usize,
    /// One thumbnail (`IMAGE_THUMB_MAX_BYTES`).
    pub thumb_max_bytes: usize,
}

/// One file of an upload, as it arrived.
#[derive(Debug, Clone)]
pub struct Source {
    /// The name it was sent under.
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedRecipe {
    pub index: usize,
    pub name: String,
    /// File name inside the upload's directory.
    pub file: String,
    pub bytes: usize,
    /// Converted from another app's export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub converted: Option<Conversion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedPicture {
    /// Repository path (`images/ab/<hash>.jpg`).
    pub path: String,
    pub file: String,
    /// A thumbnail the server made for a full picture of the upload that came without one
    /// (`AppService::add_staged_thumbnails`); not part of the upload, so not held by its limits
    /// and not in its digest. Never written beside a thumbnail the repository already has.
    #[serde(default, skip_serializing_if = "<&bool as std::ops::Not>::not")]
    pub generated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedNote {
    pub name: String,
    /// `skipped` or `failed`.
    pub result: String,
    pub reason: String,
}

/// Where an import that was not uploaded came from: a git repository or a folder on the
/// server. Never holds a user name, password or token.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// The repository's address as it may be logged: no user info, no query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The folder on the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The branch or tag that was asked for (`null`: the repository's default branch).
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    /// The folder inside the repository or the folder that was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
    /// The full commit sha that was read (a git repository, or a folder that is a git
    /// working tree).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Import from web addresses: how many addresses were read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub urls: Option<usize>,
}

impl Origin {
    /// `<url or path>[ (<ref>)][ (folder <subdir>)]`, or `<n> web addresses`.
    pub fn place(&self) -> String {
        if let (None, None, Some(n)) = (&self.url, &self.path, self.urls) {
            return format!("{n} web address{}", if n == 1 { "" } else { "es" });
        }
        let mut s = self.url.clone().or_else(|| self.path.clone()).unwrap_or_default();
        if let Some(r) = &self.git_ref {
            s.push_str(&format!(" ({r})"));
        }
        if let Some(d) = &self.subdir {
            s.push_str(&format!(" (folder {d})"));
        }
        s
    }

    /// The commit, shortened to 12 characters.
    pub fn short_commit(&self) -> Option<&str> {
        self.commit.as_deref().map(|c| &c[..c.len().min(12)])
    }
}

/// An upload in the staging area (`upload.json` in its directory).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Staged {
    pub id: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    /// Who uploaded it; only they may use it.
    pub principal: String,
    /// `backup` (an archive with a manifest), `files`, `git` (a git repository),
    /// `directory` (a folder on the server) or `urls` (web addresses).
    pub kind: String,
    pub manifest: Option<Manifest>,
    /// Where a `git` or `directory` import came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    /// sha256 over everything that was kept: the upload's identity in request hashes.
    pub digest: String,
    pub recipes: Vec<StagedRecipe>,
    pub pictures: Vec<StagedPicture>,
    pub picture_problems: Vec<PictureProblem>,
    /// File name of the definitions file, when the upload has one.
    pub definitions: Option<String>,
    /// File name of the accounts part, when the upload has one.
    pub accounts: Option<String>,
    /// File name of the shopping part, when the upload has one.
    #[serde(default)]
    pub shopping: Option<String>,
    /// File name of the meal plan part, when the upload has one.
    #[serde(default)]
    pub meal_plan: Option<String>,
    /// Entries that were left out.
    pub notes: Vec<StagedNote>,
    /// Entries left out beyond the ones listed in `notes`.
    pub more_notes: usize,
    /// The thumbnails missing from the upload were made (`AppService::add_staged_thumbnails`).
    #[serde(default, skip_serializing_if = "<&bool as std::ops::Not>::not")]
    pub thumbnails_made: bool,
}

/// The staging area: one directory per upload below `dir`.
#[derive(Debug, Clone)]
pub struct Staging {
    dir: PathBuf,
    ttl: Duration,
    max_total: u64,
}

/// An upload being received: its directory exists, `upload.json` does not yet.
#[derive(Debug)]
pub struct Pending {
    pub id: String,
    dir: PathBuf,
    ttl: Duration,
}

/// The progress of a batch of web addresses, in its upload's directory.
pub const PROGRESS_FILE: &str = "progress.json";
/// A batch of web addresses whose reader is not known to this process is removed by the
/// sweep only when its `progress.json` has not been touched for this long. The reader
/// touches it every [`READER_HEARTBEAT`] while it works, so another process (the CLI's
/// `simmer import`, which sweeps too and knows no reader) does not remove a live batch.
pub const READER_GRACE: Duration = Duration::from_secs(5 * 60);
/// How often the reader of a batch touches `progress.json` (see [`READER_GRACE`]).
pub const READER_HEARTBEAT: Duration = Duration::from_secs(30);

/// `started_at` of a batch's progress file, when it has one.
fn batch_started(p: &Path) -> Option<DateTime<Utc>> {
    let v: Value = serde_json::from_slice(&std::fs::read(p).ok()?).ok()?;
    v.get("started_at")?.as_str()?.parse().ok()
}

/// Write `bytes` to `p` as one step (a private temporary file renamed over it).
pub fn replace_private(p: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = p.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    drop(f);
    std::fs::rename(&tmp, p)
}

/// One web address of a batch, as it was read (docs/BACKUP.md, "From web addresses").
#[derive(Debug, Clone)]
pub enum WebItem {
    Read(WebRecipe),
    /// The address could not be read; reported as a failed item.
    Failed { url: String, reason: String },
    /// Left out (the same address twice); reported as a skipped item.
    Skipped { url: String, reason: String },
}

/// A recipe read from a web page, already written as Cooklang.
#[derive(Debug, Clone)]
pub struct WebRecipe {
    pub url: String,
    pub title: String,
    pub text: String,
    /// The page's picture: its repository path (`images/<hh>/<sha256>.<ext>`) and the file
    /// that holds it until the batch is staged (in the upload's `raw/`).
    pub picture: Option<(String, PathBuf)>,
    pub warnings: Vec<String>,
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn create_private_dir(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p)
}

fn write_private(p: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(p)?;
    f.write_all(bytes)
}

fn dir_bytes(p: &Path) -> u64 {
    let mut n = 0;
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    for e in rd.flatten() {
        match e.file_type() {
            Ok(t) if t.is_dir() => n += dir_bytes(&e.path()),
            Ok(t) if t.is_file() => n += e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => {}
        }
    }
    n
}

impl Staging {
    pub fn new(dir: PathBuf, ttl: Duration, max_total: u64) -> Self {
        Self { dir, ttl, max_total }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The cap of the area (bytes).
    pub fn max_total(&self) -> u64 {
        self.max_total
    }

    /// Bytes waiting in the area.
    pub fn total_bytes(&self) -> u64 {
        dir_bytes(&self.dir)
    }

    /// Refuse a new upload of `incoming` bytes when the area would grow beyond its cap.
    pub fn check_room(&self, incoming: u64) -> AppResult<()> {
        if self.total_bytes().saturating_add(incoming) > self.max_total {
            return Err(AppError::Unavailable(
                "too many imports are waiting on this server right now; finish or discard one, or try again later (an upload that is not applied is removed by itself)".into(),
            ));
        }
        Ok(())
    }

    /// Remove every upload past its expiry (and directories left by an interrupted upload).
    /// A batch of web addresses that is still being read (a `progress.json` and no
    /// `upload.json`) is removed once the TTL has passed since it started. Returns how many
    /// were removed.
    pub fn sweep(&self) -> usize {
        self.sweep_with(|_| true).len()
    }

    /// [`Self::sweep`], and also every batch of web addresses still being read for which
    /// `live(id)` is false (its reader is gone: the server restarted) and whose
    /// `progress.json` has not been touched for [`READER_GRACE`] (the reader may belong to
    /// another process). Returns the ids of the removed directories.
    pub fn sweep_with(&self, live: impl Fn(&str) -> bool) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return vec![] };
        let now = Utc::now();
        let mut removed = vec![];
        for e in rd.flatten() {
            let p = e.path();
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_string();
            let expired = match std::fs::read(p.join("upload.json")).ok().and_then(|b| serde_json::from_slice::<Staged>(&b).ok()) {
                Some(s) => s.expires_at <= now,
                None => match batch_started(&p.join(PROGRESS_FILE)) {
                    Some(started) => {
                        let untouched = std::fs::metadata(p.join(PROGRESS_FILE))
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| SystemTime::now().duration_since(t).ok())
                            .is_none_or(|age| age > READER_GRACE);
                        (!live(&name) && untouched) || started + chrono::Duration::from_std(self.ttl).unwrap_or_else(|_| chrono::Duration::hours(1)) <= now
                    }
                    None => e.metadata().and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_none_or(|age| age > self.ttl),
                },
            };
            if expired && std::fs::remove_dir_all(&p).is_ok() {
                removed.push(name);
            }
        }
        removed
    }

    /// Where the progress of a batch of web addresses is kept (`id` checked).
    pub fn progress_path(&self, id: &str) -> Option<PathBuf> {
        valid_id(id).then(|| self.dir.join(id).join(PROGRESS_FILE))
    }

    /// Start an upload: a new private directory.
    pub fn begin(&self) -> AppResult<Pending> {
        create_private_dir(&self.dir)?;
        let id = Uuid::new_v4().simple().to_string();
        let dir = self.dir.join(&id);
        create_private_dir(&dir)?;
        create_private_dir(&dir.join("raw"))?;
        Ok(Pending { id, dir, ttl: self.ttl })
    }

    fn not_found() -> AppError {
        AppError::NotFound("no such upload: it was applied and removed, discarded, or it expired; upload the file again".into())
    }

    /// The upload `id`, for its uploader only. Expired uploads are gone.
    pub fn load(&self, id: &str, principal: &str) -> AppResult<Staged> {
        if !valid_id(id) {
            return Err(Self::not_found());
        }
        let bytes = std::fs::read(self.dir.join(id).join("upload.json")).map_err(|_| Self::not_found())?;
        let s: Staged = serde_json::from_slice(&bytes).map_err(|_| Self::not_found())?;
        if s.expires_at <= Utc::now() {
            self.remove(id);
            return Err(Self::not_found());
        }
        if s.principal != principal {
            return Err(Self::not_found());
        }
        Ok(s)
    }

    /// Where a file of an upload is (`file` comes from [`Staged`], never from a request).
    pub fn file(&self, id: &str, file: &str) -> PathBuf {
        self.dir.join(id).join(file)
    }

    /// Write a file the server made for the upload `id` (a thumbnail): private, in one step
    /// (an earlier copy of the same name is replaced). `file` is chosen by the server.
    pub fn put_file(&self, id: &str, file: &str, bytes: &[u8]) -> AppResult<()> {
        if !valid_id(id) {
            return Err(Self::not_found());
        }
        replace_private(&self.file(id, file), bytes)?;
        Ok(())
    }

    /// Write `upload.json` of `staged` again, in one step (after files were added to it).
    pub fn save(&self, staged: &Staged) -> AppResult<()> {
        if !valid_id(&staged.id) || !self.dir.join(&staged.id).is_dir() {
            return Err(Self::not_found());
        }
        let text = serde_json::to_vec(staged).map_err(|e| AppError::Internal(format!("upload index: {e}")))?;
        replace_private(&self.dir.join(&staged.id).join("upload.json"), &text)?;
        Ok(())
    }

    pub fn remove(&self, id: &str) {
        if valid_id(id) {
            let _ = std::fs::remove_dir_all(self.dir.join(id));
        }
    }

    /// [`Self::remove`] on the blocking pool, for async callers (a staged upload can be
    /// thousands of files). Not bounded by a lane: each is one request's own directory.
    pub async fn remove_async(&self, id: &str) {
        let (staging, id) = (self.clone(), id.to_string());
        let _ = crate::blocking::unbounded(move || staging.remove(&id)).await;
    }

    /// [`Self::load`] on the blocking pool under a permit of [`crate::blocking::ARCHIVE`]
    /// (`upload.json` lists every file of an upload).
    pub async fn load_async(&self, id: &str, principal: &str) -> AppResult<Staged> {
        let (staging, id, principal) = (self.clone(), id.to_string(), principal.to_string());
        crate::blocking::run(&crate::blocking::ARCHIVE, move || staging.load(&id, &principal)).await?
    }
}

/// Why an archive entry's name cannot be used, or the name with `/` separators and no
/// leading `./`.
pub fn clean_entry_name(name: &str) -> Result<String, String> {
    if name.contains('\0') {
        return Err("the name contains a NUL byte".into());
    }
    let mut n = name.replace('\\', "/");
    if n.starts_with('/') {
        return Err("absolute path".into());
    }
    if n.split('/').next().is_some_and(|c| c.contains(':')) {
        return Err("drive or scheme prefix".into());
    }
    while let Some(r) = n.strip_prefix("./") {
        n = r.to_string();
    }
    if n.is_empty() {
        return Err("empty name".into());
    }
    if n.split('/').any(|c| c == "..") {
        return Err("the path leaves the archive (`..`)".into());
    }
    if n.split('/').any(|c| c.is_empty() || c == ".") {
        return Err("empty path component".into());
    }
    Ok(n)
}

/// A message as a sentence of a note: capitalised, with a full stop.
fn sentence_end(s: &str) -> String {
    let mut c = s.chars();
    let mut out: String = match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    };
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

/// Read at most `cap` bytes; `None` when there are more.
fn read_capped<R: Read + ?Sized>(r: &mut R, cap: usize) -> std::io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    r.take(cap as u64 + 1).read_to_end(&mut buf)?;
    Ok((buf.len() <= cap).then_some(buf))
}

/// Does the file start (after a byte order mark and white space) with `{` or `[`? The file
/// is read from its start again afterwards.
fn starts_like_json(f: &mut std::fs::File) -> std::io::Result<bool> {
    let mut head = Vec::new();
    f.rewind()?;
    (&mut *f).take(4096).read_to_end(&mut head)?;
    f.rewind()?;
    let t = head.strip_prefix(b"\xef\xbb\xbf".as_slice()).unwrap_or(&head);
    Ok(matches!(t.iter().find(|b| !b.is_ascii_whitespace()), Some(b'{') | Some(b'[')))
}

struct Stager<'a> {
    dir: &'a Path,
    limits: &'a Limits,
    kind: &'static str,
    manifest: Option<Manifest>,
    /// A backup made by Export was read: held only by the archive limits.
    whole_backup: bool,
    /// Reading a tree (a clone or a folder): an over-limit tree is 413, not 400.
    tree: bool,
    /// Entries of the trees read so far.
    tree_entries: usize,
    recipes: Vec<StagedRecipe>,
    recipe_bytes: usize,
    pictures: Vec<StagedPicture>,
    picture_paths: HashSet<String>,
    picture_problems: Vec<PictureProblem>,
    definitions: Option<String>,
    accounts: Option<String>,
    shopping: Option<String>,
    meal_plan: Option<String>,
    notes: Vec<StagedNote>,
    more_notes: usize,
    unpacked: u64,
    digest: Vec<String>,
    /// Entries of the archive or tree being read, nested Tandoor archives included.
    nest_entries: usize,
    /// Files of other apps' exports found in the archive or tree being read, converted when
    /// it has been read (`raw/` of the upload holds them until then).
    convert: Vec<ToConvert>,
    /// Picture files of other apps' exports in the archive or tree being read, by lowercased
    /// entry name: the entry name, and where the file was put or why it could not be read.
    format_pictures: HashMap<String, (String, Result<PathBuf, String>)>,
    /// Files left out of the archive or tree being read that a converted recipe may explain
    /// (thumbnails beside it): noted after the conversion, unless they lie beside one.
    deferred: Vec<(String, String)>,
    /// Lowercased names of the recipes staged so far (converted ones get free names).
    names: HashSet<String>,
    /// Files written to `raw/` so far.
    raw_files: usize,
}

/// What a file of another app's export is, by its name or content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConvertKind {
    /// JSON: schema.org, Nextcloud Cookbook, Mealie, Tandoor or Paprika (detected by content).
    Json,
    /// A gzipped Paprika recipe.
    Paprika,
    /// An archive inside the archive: one Tandoor recipe.
    Nested,
}

struct ToConvert {
    name: String,
    kind: ConvertKind,
    file: PathBuf,
}

enum Entry {
    Recipe(String),
    Picture(String),
    Definitions,
    Accounts,
    Shopping,
    MealPlan,
    Convert(ConvertKind),
    FormatPicture,
}

impl Stager<'_> {
    fn note(&mut self, name: &str, result: &str, reason: impl Into<String>) {
        if self.notes.len() < MAX_NOTES {
            // a hostile name is data here, never a path: shown as text, cut to a sane length
            let name: String = name.chars().filter(|c| !c.is_control()).take(300).collect();
            self.notes.push(StagedNote { name, result: result.into(), reason: reason.into() });
        } else {
            self.more_notes += 1;
        }
    }

    fn keep(&mut self, kind: &str, name: &str, file: &str, bytes: &[u8]) -> AppResult<()> {
        self.keep_hashed(kind, name, file, bytes, None)
    }

    /// [`Self::keep`] with the SHA-256 of `bytes` (lowercase hex) when the caller has already
    /// computed it from these bytes (a picture's content check), so it is not computed again.
    fn keep_hashed(&mut self, kind: &str, name: &str, file: &str, bytes: &[u8], sha256: Option<String>) -> AppResult<()> {
        write_private(&self.dir.join(file), bytes)?;
        let sha256 = sha256.unwrap_or_else(|| hex::encode(Sha256::digest(bytes)));
        self.digest.push(format!("{kind}\0{name}\0{sha256}"));
        Ok(())
    }

    fn add_recipe(&mut self, name: &str, bytes: Vec<u8>) -> AppResult<()> {
        // A backup made by Export is a whole collection: it is held only by the limits on
        // archives (entries, unpacked size), so that what was exported can be restored.
        let backup = self.whole_backup;
        if !backup && self.recipes.len() >= self.limits.max_recipes {
            return Err(AppError::BadRequest(format!("more than {} recipe files in one import (IMPORT_MAX_FILES)", self.limits.max_recipes)));
        }
        if std::str::from_utf8(&bytes).is_err() {
            self.note(name, "failed", "not UTF-8 text; this is not a Cooklang file");
            return Ok(());
        }
        self.recipe_bytes += bytes.len();
        if !backup && self.recipe_bytes > self.limits.recipes_total_max_bytes {
            return Err(AppError::BadRequest(format!(
                "the recipe files of this import are larger than {} bytes together (IMPORT_MAX_TOTAL_BYTES)",
                self.limits.recipes_total_max_bytes
            )));
        }
        let index = self.recipes.len();
        let file = format!("r{index}");
        self.keep("recipe", name, &file, &bytes)?;
        self.names.insert(name.to_lowercase());
        self.recipes.push(StagedRecipe { index, name: name.to_string(), file, bytes: bytes.len(), converted: None });
        Ok(())
    }

    fn add_picture(&mut self, path: &str, bytes: Vec<u8>) -> AppResult<()> {
        self.add_picture_hashed(path, bytes, None)
    }

    /// [`Self::add_picture`]; `sha256` is the SHA-256 of `bytes` when the caller computed it
    /// from them (a converted recipe's picture is named by it). A full picture's hash is
    /// computed once and serves both the check against its name and the upload's digest.
    fn add_picture_hashed(&mut self, path: &str, bytes: Vec<u8>, sha256: Option<String>) -> AppResult<()> {
        let Some(pp) = PicturePath::parse(path) else {
            return Ok(());
        };
        if !self.picture_paths.insert(path.to_string()) {
            return Ok(());
        }
        let mut hash = sha256;
        let problem = if images::sniff(&bytes) != Some(pp.media_type) {
            Some(format!("the file is not a {} picture", pp.media_type.ext()))
        } else if !pp.thumb && hash.get_or_insert_with(|| images::content_hash(&bytes)).as_str() != pp.hash {
            Some("the file's content does not match the hash in its name".to_string())
        } else {
            None
        };
        if let Some(reason) = problem {
            self.picture_problems.push(PictureProblem { path: path.to_string(), reason });
            return Ok(());
        }
        let file = format!("p{}", self.pictures.len());
        self.keep_hashed("picture", path, &file, &bytes, hash)?;
        self.pictures.push(StagedPicture { path: path.to_string(), file, generated: false });
        Ok(())
    }

    fn add_definitions(&mut self, name: &str, bytes: Vec<u8>) -> AppResult<()> {
        if self.definitions.is_some() {
            self.note(name, "skipped", "a second definitions file; the first one is used");
            return Ok(());
        }
        self.keep("definitions", DEFINITIONS_PATH, "definitions.json", &bytes)?;
        self.definitions = Some("definitions.json".into());
        Ok(())
    }

    fn add_accounts(&mut self, name: &str, bytes: Vec<u8>) -> AppResult<()> {
        if self.accounts.is_some() {
            self.note(name, "skipped", "a second accounts part; the first one is used");
            return Ok(());
        }
        if !serde_json::from_slice::<Value>(&bytes).is_ok_and(|v| v.is_object()) {
            self.note(name, "failed", "the accounts part is not a JSON document");
            return Ok(());
        }
        self.keep("accounts", ACCOUNTS_PATH, "accounts.json", &bytes)?;
        self.accounts = Some("accounts.json".into());
        Ok(())
    }

    fn add_shopping(&mut self, name: &str, bytes: Vec<u8>) -> AppResult<()> {
        if self.shopping.is_some() {
            self.note(name, "skipped", "a second shopping part; the first one is used");
            return Ok(());
        }
        if !serde_json::from_slice::<Value>(&bytes).is_ok_and(|v| v.is_object()) {
            self.note(name, "failed", "the shopping part is not a JSON document");
            return Ok(());
        }
        self.keep("shopping", SHOPPING_PATH, "shopping.json", &bytes)?;
        self.shopping = Some("shopping.json".into());
        Ok(())
    }

    fn add_meal_plan(&mut self, name: &str, bytes: Vec<u8>) -> AppResult<()> {
        if self.meal_plan.is_some() {
            self.note(name, "skipped", "a second meal plan part; the first one is used");
            return Ok(());
        }
        if !serde_json::from_slice::<Value>(&bytes).is_ok_and(|v| v.is_object()) {
            self.note(name, "failed", "the meal plan part is not a JSON document");
            return Ok(());
        }
        self.keep("meal_plan", MEAL_PLAN_PATH, "meal-plan.json", &bytes)?;
        self.meal_plan = Some("meal-plan.json".into());
        Ok(())
    }

    /// What an archive entry is, by its name. `Err`: left out, with the reason.
    fn classify(&self, name: &str, backup: bool) -> Result<Option<Entry>, (&'static str, String)> {
        let inner = if backup {
            if name == MANIFEST_PATH {
                return Ok(None);
            }
            if name == ACCOUNTS_PATH {
                return Ok(Some(Entry::Accounts));
            }
            if name == SHOPPING_PATH {
                return Ok(Some(Entry::Shopping));
            }
            if name == MEAL_PLAN_PATH {
                return Ok(Some(Entry::MealPlan));
            }
            match name.strip_prefix("recipes/") {
                Some(rest) => rest,
                None => return Err(("skipped", "not part of a Simmer backup".into())),
            }
        } else {
            name
        };
        if inner == DEFINITIONS_PATH {
            return Ok(Some(Entry::Definitions));
        }
        if inner.starts_with("images/") {
            return match PicturePath::parse(inner) {
                Some(_) => Ok(Some(Entry::Picture(inner.to_string()))),
                None => Err(("skipped", "not a picture file name (images/<hh>/<sha256>.<jpg|png|webp>)".into())),
            };
        }
        let lower = inner.to_ascii_lowercase();
        if lower.ends_with(".cook") {
            return Ok(Some(Entry::Recipe(inner.to_string())));
        }
        // the exports of other apps (src/import_formats); never inside a Simmer backup
        if !backup {
            if lower.ends_with(".json") {
                return Ok(Some(Entry::Convert(ConvertKind::Json)));
            }
            if lower.ends_with(".paprikarecipe") {
                return Ok(Some(Entry::Convert(ConvertKind::Paprika)));
            }
            if lower.ends_with(".zip") {
                return Ok(Some(Entry::Convert(ConvertKind::Nested)));
            }
            if import_formats::is_format_picture(inner) {
                return Ok(Some(Entry::FormatPicture));
            }
        }
        Err(("skipped", NOT_IMPORTED.into()))
    }

    /// A limit of the whole upload was passed: 400 for an archive, 413 for a tree.
    fn over_limit(&self, msg: String) -> AppError {
        if self.tree { AppError::PayloadTooLarge(msg) } else { AppError::BadRequest(msg) }
    }

    /// The manifest of a backup (`bytes`: its text, `None` when it was too large).
    fn take_manifest(&mut self, bytes: Option<Vec<u8>>, source: &str) -> AppResult<()> {
        let manifest: Option<Manifest> = bytes.as_deref().and_then(|b| serde_json::from_slice(b).ok());
        let Some(m) = manifest.filter(|m| m.format == FORMAT) else {
            return Err(AppError::BadRequest(format!("{source}: {MANIFEST_PATH} is not the manifest of a Simmer backup")));
        };
        if m.version > VERSION {
            return Err(AppError::BadRequest(format!(
                "{source} is a backup in format version {}, written by Simmer {}; this server reads up to version {VERSION}. Update this server first",
                m.version, m.simmer_version
            )));
        }
        self.whole_backup = true;
        if self.kind == "files" {
            self.kind = "backup";
        }
        self.manifest.get_or_insert(m);
        Ok(())
    }

    /// One file of an archive or a tree, by its cleaned name: what it is, read with the cap
    /// of its kind (`size` is only a hint), counted against the unpacked limit, and kept or
    /// reported.
    fn take_entry(&mut self, source: &str, name: &str, backup: bool, size: u64, r: &mut dyn Read) -> AppResult<()> {
        let entry = match self.classify(name, backup) {
            Ok(Some(entry)) => entry,
            Ok(None) => return Ok(()),
            Err((result, why)) if result == "skipped" && !backup => {
                self.deferred.push((name.to_string(), why));
                return Ok(());
            }
            Err((result, why)) => {
                self.note(name, result, why);
                return Ok(());
            }
        };
        let cap = match &entry {
            Entry::Recipe(_) => self.limits.recipe_max_bytes,
            Entry::Convert(kind) => self.convert_cap(*kind),
            Entry::FormatPicture => self.limits.picture_max_bytes,
            Entry::Picture(p) if p.contains(".thumb.") => self.limits.thumb_max_bytes,
            Entry::Picture(_) => self.limits.picture_max_bytes,
            Entry::Definitions => taxonomy::MAX_BYTES as usize,
            Entry::Accounts => ACCOUNTS_MAX_BYTES,
            Entry::Shopping => SHOPPING_MAX_BYTES,
            Entry::MealPlan => MEAL_PLAN_MAX_BYTES,
        };
        let too_large = format!("larger than {cap} bytes; not imported");
        // the size in the header is only a hint: the read below is capped whatever it says
        let bytes = if size > cap as u64 { None } else { read_capped(r, cap).map_err(|err| AppError::BadRequest(format!("{source}: {name} cannot be read ({err})")))? };
        self.unpacked += bytes.as_ref().map_or(cap as u64, |b| b.len() as u64);
        if self.unpacked > self.limits.unpacked_max_bytes {
            return Err(self.over_limit(format!(
                "{source} unpacks to more than {} bytes (IMPORT_UNPACKED_MAX_BYTES); nothing was imported",
                self.limits.unpacked_max_bytes
            )));
        }
        let Some(bytes) = bytes else {
            match entry {
                Entry::Picture(p) => self.picture_problems.push(PictureProblem { path: p, reason: too_large }),
                Entry::FormatPicture => {
                    self.format_pictures.insert(name.to_lowercase(), (name.to_string(), Err(format!("the picture is larger than {cap} bytes (IMAGE_MAX_BYTES); it was left out"))));
                }
                _ => self.note(name, "failed", too_large),
            }
            return Ok(());
        };
        match entry {
            Entry::Recipe(n) => self.add_recipe(&n, bytes),
            Entry::Picture(p) => self.add_picture(&p, bytes),
            Entry::Definitions => self.add_definitions(name, bytes),
            Entry::Accounts => self.add_accounts(name, bytes),
            Entry::Shopping => self.add_shopping(name, bytes),
            Entry::MealPlan => self.add_meal_plan(name, bytes),
            Entry::Convert(kind) => {
                let file = self.put_raw(&bytes)?;
                self.convert.push(ToConvert { name: name.to_string(), kind, file });
                Ok(())
            }
            Entry::FormatPicture => {
                let file = self.put_raw(&bytes)?;
                self.format_pictures.insert(name.to_lowercase(), (name.to_string(), Ok(file)));
                Ok(())
            }
        }
    }

    // ----- the exports of other apps (src/import_formats) ----------------------------------------

    /// The largest file of another app's export read: a JSON file may hold many recipes
    /// (with pictures as `data:` links), a Paprika entry and a Tandoor recipe archive one
    /// recipe and its picture.
    fn convert_cap(&self, kind: ConvertKind) -> usize {
        let one = self.limits.recipe_max_bytes.saturating_add(self.limits.picture_max_bytes.saturating_mul(4) / 3 + 4096);
        match kind {
            ConvertKind::Json => one.max(self.limits.recipes_total_max_bytes),
            ConvertKind::Paprika | ConvertKind::Nested => one,
        }
    }

    /// Keep a file of an export in `raw/` until it is converted.
    fn put_raw(&mut self, bytes: &[u8]) -> AppResult<PathBuf> {
        let p = self.dir.join("raw").join(format!("x{}", self.raw_files));
        self.raw_files += 1;
        create_private_dir(&self.dir.join("raw"))?;
        write_private(&p, bytes)?;
        Ok(p)
    }

    /// Convert what the archive or tree just read held of other apps' exports, then note the
    /// files that were left out (but not the thumbnails beside a converted recipe).
    fn convert_formats(&mut self, source: &str) -> AppResult<()> {
        let todo = std::mem::take(&mut self.convert);
        // folders that held a converted recipe: what else is in them is the app's own
        let mut beside: Vec<String> = vec![];
        for t in todo {
            let bytes = std::fs::read(&t.file)?;
            let _ = std::fs::remove_file(&t.file);
            let dir = t.name.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
            let found = match t.kind {
                ConvertKind::Json => match serde_json::from_slice::<Value>(&bytes) {
                    Ok(v) => import_formats::from_json(&v, &t.name).map_err(|why| ("skipped", why)),
                    Err(e) => Err(("failed", format!("not readable JSON ({e})"))),
                },
                ConvertKind::Paprika => self.paprika(source, &t.name, &bytes)?,
                ConvertKind::Nested => self.nested(source, &t.name, &bytes)?,
            };
            match found {
                Ok(recipes) => {
                    if !dir.is_empty() && t.kind == ConvertKind::Json {
                        beside.push(format!("{dir}/"));
                    }
                    for c in recipes {
                        self.stage_converted(c, &dir)?;
                    }
                }
                Err((result, why)) => self.note(&t.name, result, why),
            }
        }
        let mut left: Vec<(String, String)> = std::mem::take(&mut self.deferred);
        for (_, (name, p)) in std::mem::take(&mut self.format_pictures) {
            if let Ok(file) = p {
                let _ = std::fs::remove_file(file);
            }
            left.push((name, NOT_IMPORTED.into()));
        }
        left.sort();
        for (name, why) in left {
            if !beside.iter().any(|d| name.starts_with(d.as_str())) {
                self.note(&name, "skipped", why);
            }
        }
        Ok(())
    }

    /// A gzipped Paprika recipe.
    fn paprika(&mut self, source: &str, name: &str, bytes: &[u8]) -> AppResult<Result<Vec<ConvertedRecipe>, (&'static str, String)>> {
        let cap = self.convert_cap(ConvertKind::Paprika);
        let json = match import_formats::paprika::gunzip(bytes, cap) {
            Ok(j) => j,
            Err(why) => return Ok(Err(("failed", why))),
        };
        self.unpacked += json.len() as u64;
        if self.unpacked > self.limits.unpacked_max_bytes {
            return Err(self.over_limit(format!("{source} unpacks to more than {} bytes (IMPORT_UNPACKED_MAX_BYTES); nothing was imported", self.limits.unpacked_max_bytes)));
        }
        Ok(match serde_json::from_slice::<Value>(&json) {
            Ok(v) if v.is_object() => Ok(vec![import_formats::paprika::convert(&v, name)]),
            Ok(_) => Err(("failed", "not a Paprika recipe (the content is not a JSON object)".into())),
            Err(e) => Err(("failed", format!("not a Paprika recipe (the content is not JSON: {e})"))),
        })
    }

    /// An archive inside the archive: one Tandoor recipe (`recipe.json`, `image.<ext>`).
    /// Its entries count against the limits of the whole upload; archives inside it are not
    /// opened.
    fn nested(&mut self, source: &str, name: &str, bytes: &[u8]) -> AppResult<Result<Vec<ConvertedRecipe>, (&'static str, String)>> {
        let mut zip = match zip::ZipArchive::new(std::io::Cursor::new(bytes)) {
            Ok(z) => z,
            Err(e) => return Ok(Err(("failed", format!("not a readable zip archive ({e})")))),
        };
        self.nest_entries += zip.len();
        if self.nest_entries > self.limits.max_entries {
            return Err(self.over_limit(format!(
                "{source} has more than {} entries, counting the archives inside it (IMPORT_ARCHIVE_MAX_ENTRIES); nothing was imported",
                self.limits.max_entries
            )));
        }
        let json_cap = self.convert_cap(ConvertKind::Json);
        let pic_cap = self.limits.picture_max_bytes;
        let mut read = |st: &mut Self, entry: &str, cap: usize| -> AppResult<Option<Result<Vec<u8>, String>>> {
            let Some(i) = zip.index_for_name(entry) else { return Ok(None) };
            if let Ok(m) = zip.by_index_data(i)
                && let Some(why) = nonstandard_entry(&format!("{name}: {entry}"), m.compression(), m.encrypted())
            {
                return Ok(Some(Err(why)));
            }
            let mut e = match zip.by_index(i) {
                Ok(e) if !e.encrypted() && !e.is_symlink() && e.is_file() => e,
                Ok(_) => return Ok(Some(Err(format!("{entry} is encrypted, a link or a folder")))),
                Err(err) => return Ok(Some(Err(format!("{entry} cannot be read ({err})")))),
            };
            let got = if e.size() > cap as u64 { None } else { read_capped(&mut e, cap).ok().flatten() };
            st.unpacked += got.as_ref().map_or(cap as u64, |b| b.len() as u64);
            if st.unpacked > st.limits.unpacked_max_bytes {
                return Err(st.over_limit(format!("{source} unpacks to more than {} bytes (IMPORT_UNPACKED_MAX_BYTES); nothing was imported", st.limits.unpacked_max_bytes)));
            }
            Ok(Some(got.ok_or_else(|| format!("{entry} is larger than {cap} bytes"))))
        };
        let json = match read(self, "recipe.json", json_cap)? {
            None => return Ok(Err(("skipped", "an archive inside the archive without a recipe.json (a Tandoor recipe); other archives inside archives are not read".into()))),
            Some(Err(why)) => return Ok(Err(("failed", why))),
            Some(Ok(b)) => b,
        };
        let v: Value = match serde_json::from_slice(&json) {
            Ok(v) => v,
            Err(e) => return Ok(Err(("failed", format!("recipe.json is not readable JSON ({e})")))),
        };
        let mut recipes = match import_formats::from_json(&v, &format!("{name}: recipe.json")) {
            Ok(r) => r,
            Err(why) => return Ok(Err(("skipped", why))),
        };
        // the picture beside it, by the names the format gives
        if let [c] = recipes.as_mut_slice()
            && c.picture.is_none()
        {
            'pic: for stem in c.picture_files.clone() {
                for ext in import_formats::PICTURE_EXTS {
                    match read(self, &format!("{stem}.{ext}"), pic_cap)? {
                        None => continue,
                        Some(Ok(b)) => c.picture = Some(b),
                        Some(Err(why)) => c.notes.push(format!("The picture was left out: {why}.")),
                    }
                    break 'pic;
                }
            }
        }
        Ok(Ok(recipes))
    }

    /// The picture of a converted recipe: given in its file, or a file beside it (`dir`).
    /// Returns its repository path once staged; a picture that cannot be used is a note.
    fn converted_picture(&mut self, c: &mut ConvertedRecipe, dir: &str) -> AppResult<Option<String>> {
        let mut bytes = c.picture.take();
        if bytes.is_none() {
            let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
            'found: for stem in &c.picture_files {
                for ext in import_formats::PICTURE_EXTS {
                    match self.format_pictures.remove(&format!("{prefix}{stem}.{ext}").to_lowercase()) {
                        None => continue,
                        Some((_, Ok(file))) => {
                            bytes = Some(std::fs::read(&file)?);
                            let _ = std::fs::remove_file(file);
                        }
                        Some((_, Err(why))) => c.notes.push(sentence_end(&why)),
                    }
                    break 'found;
                }
            }
        }
        let Some(bytes) = bytes else {
            if let Some(n) = c.picture_link_note() {
                c.notes.push(n);
            }
            return Ok(None);
        };
        if bytes.len() > self.limits.picture_max_bytes {
            c.notes.push(format!("The picture is larger than {} bytes (IMAGE_MAX_BYTES); it was left out.", self.limits.picture_max_bytes));
            return Ok(None);
        }
        let Some(mt) = images::sniff(&bytes) else {
            c.notes.push("The picture is not a JPEG, PNG or WebP picture; it was left out.".into());
            return Ok(None);
        };
        // like an upload: stored without its hidden data, named after the cleaned file
        let bytes = match images::without_hidden_data(bytes, "picture") {
            Ok(b) => b,
            Err(_) => {
                c.notes.push("The picture's hidden data cannot be removed; it was left out.".into());
                return Ok(None);
            }
        };
        let hash = images::content_hash(&bytes);
        let path = PicturePath::full(&hash, mt).repo_path();
        self.add_picture_hashed(&path, bytes, Some(hash))?;
        Ok(Some(path))
    }

    /// Convert one recipe of another app to Cooklang and stage it like an uploaded `.cook`
    /// file, under a name made from its title.
    fn stage_converted(&mut self, mut c: ConvertedRecipe, dir: &str) -> AppResult<()> {
        let picture = self.converted_picture(&mut c, dir)?;
        let cooked = match import_formats::to_cook(&c, picture.as_deref()) {
            Ok(x) => x,
            Err(why) => {
                self.note(&c.origin_name, "failed", why);
                return Ok(());
            }
        };
        let name = import_formats::file_name(&cooked.title, &mut self.names);
        self.names.remove(&name.to_lowercase());
        let before = self.recipes.len();
        self.add_recipe(&name, cooked.text.into_bytes())?;
        if let Some(r) = self.recipes.get_mut(before) {
            r.converted = Some(Conversion { format: c.format.as_str().into(), entry: c.origin_name.clone(), warnings: cooked.warnings });
        }
        Ok(())
    }

    /// One address of a batch of web addresses: its recipe staged like a converted one
    /// (`converted.format` `web-page`), or a note.
    fn stage_web(&mut self, item: WebItem) -> AppResult<()> {
        let r = match item {
            WebItem::Failed { url, reason } => {
                self.note(&url, "failed", reason);
                return Ok(());
            }
            WebItem::Skipped { url, reason } => {
                self.note(&url, "skipped", reason);
                return Ok(());
            }
            WebItem::Read(r) => r,
        };
        if r.text.len() > self.limits.recipe_max_bytes {
            self.note(&r.url, "failed", format!("the recipe is larger than {} bytes (IMPORT_MAX_FILE_BYTES / MAX_RECIPE_BYTES)", self.limits.recipe_max_bytes));
            return Ok(());
        }
        if let Some((path, file)) = r.picture {
            let bytes = std::fs::read(&file)?;
            let _ = std::fs::remove_file(&file);
            self.add_picture(&path, bytes)?;
        }
        let name = import_formats::file_name(&r.title, &mut self.names);
        self.names.remove(&name.to_lowercase());
        let before = self.recipes.len();
        self.add_recipe(&name, r.text.into_bytes())?;
        if let Some(x) = self.recipes.get_mut(before) {
            x.converted = Some(Conversion { format: "web-page".into(), entry: r.url, warnings: r.warnings });
        }
        Ok(())
    }

    fn read_zip(&mut self, file: std::fs::File, source: &str) -> AppResult<()> {
        let bad = |e: zip::result::ZipError| AppError::BadRequest(format!("{source} is not a readable zip archive ({e})"));
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(bad)?;
        if zip.len() > self.limits.max_entries {
            return Err(AppError::BadRequest(format!(
                "{source} has {} entries; the limit is {} (IMPORT_ARCHIVE_MAX_ENTRIES)",
                zip.len(),
                self.limits.max_entries
            )));
        }
        self.nest_entries = zip.len();
        let mut backup = false;
        if let Some(i) = zip.index_for_name(MANIFEST_PATH) {
            // a manifest Import cannot read refuses the whole archive, as an unreadable one does
            let m = zip.by_index_data(i).map_err(bad)?;
            if let Some(why) = nonstandard_entry(MANIFEST_PATH, m.compression(), m.encrypted()) {
                return Err(AppError::BadRequest(format!("{source}: {why}")));
            }
            let mut e = zip.by_index(i).map_err(bad)?;
            let bytes = read_capped(&mut e, MANIFEST_MAX_BYTES).ok().flatten();
            drop(e);
            self.take_manifest(bytes, source)?;
            backup = true;
        }
        for i in 0..zip.len() {
            // another compression method or a password: that entry is reported and left out,
            // like any entry that cannot be read, before anything of it is decoded
            if let Ok(m) = zip.by_index_data(i)
                && !m.is_dir()
            {
                let shown = m.name().map_or_else(|_| format!("{source}: entry {}", i + 1), |n| n.to_string());
                if let Some(why) = nonstandard_entry(&shown, m.compression(), m.encrypted()) {
                    self.note(&shown, "failed", why);
                    continue;
                }
            }
            let mut e = match zip.by_index(i) {
                Ok(e) => e,
                Err(err) => {
                    self.note(&format!("{source}: entry {}", i + 1), "failed", format!("cannot be read ({err})"));
                    continue;
                }
            };
            let raw = match e.name() {
                Ok(n) => n.to_string(),
                Err(_) => {
                    self.note(&format!("{source}: entry {}", i + 1), "failed", "its name is not valid text");
                    continue;
                }
            };
            if e.is_dir() {
                continue;
            }
            if e.is_symlink() {
                self.note(&raw, "failed", "a symbolic link; links are never imported");
                continue;
            }
            if e.encrypted() {
                self.note(&raw, "failed", "the entry is encrypted");
                continue;
            }
            let name = match clean_entry_name(&raw) {
                Ok(n) => n,
                Err(why) => {
                    self.note(&raw, "failed", format!("unsafe name ({why}); not imported"));
                    continue;
                }
            };
            let size = e.size();
            self.take_entry(source, &name, backup, size, &mut e)?;
        }
        self.convert_formats(source)
    }

    /// A directory tree (a clone or a folder on the server), read in place the way an archive
    /// is read: `.git` and other hidden names are passed over, symbolic links are reported and
    /// never followed, every directory is checked to be inside `root` before it is read.
    /// `simmer-backup.json` at the top makes it a backup layout (`recipes/...`).
    fn read_tree(&mut self, root: &Path, source: &str) -> AppResult<()> {
        use std::os::unix::fs::OpenOptionsExt;
        let root = std::fs::canonicalize(root).map_err(|e| AppError::BadRequest(format!("cannot read {source}: {e}")))?;
        let open = |p: &Path| std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(p);
        let mut backup = false;
        let manifest = root.join(MANIFEST_PATH);
        if std::fs::symlink_metadata(&manifest).is_ok_and(|m| m.file_type().is_file()) {
            let mut f = open(&manifest).map_err(|e| AppError::BadRequest(format!("{source}: cannot read {MANIFEST_PATH}: {e}")))?;
            let bytes = read_capped(&mut f, MANIFEST_MAX_BYTES).ok().flatten();
            self.take_manifest(bytes, source)?;
            backup = true;
        }
        // (directory, its name relative to the root)
        let mut stack: Vec<(PathBuf, String)> = vec![(root.clone(), String::new())];
        while let Some((dir, rel)) = stack.pop() {
            // a directory swapped for a link to elsewhere after it was listed is not read
            match std::fs::canonicalize(&dir) {
                Ok(c) if c.starts_with(&root) => {}
                _ => {
                    self.note(&rel, "failed", "changed while it was read, or leads outside the folder; not imported");
                    continue;
                }
            }
            let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(&dir)
                .map_err(|e| AppError::BadRequest(format!("{source}: cannot read the folder {}: {e}", if rel.is_empty() { "." } else { &rel })))?
                .collect::<Result<_, _>>()?;
            entries.sort_by_key(|e| e.file_name());
            // directories are pushed in reverse so that they are read in name order
            let mut subdirs = vec![];
            for e in entries {
                let fname = e.file_name();
                let shown = fname.to_string_lossy().to_string();
                let joined = if rel.is_empty() { shown.clone() } else { format!("{rel}/{shown}") };
                if shown.starts_with('.') {
                    continue;
                }
                self.tree_entries += 1;
                if self.tree_entries > self.limits.max_entries {
                    return Err(self.over_limit(format!("{source} has more than {} files and folders (IMPORT_ARCHIVE_MAX_ENTRIES); nothing was imported", self.limits.max_entries)));
                }
                let Some(fname) = fname.to_str() else {
                    self.note(&joined, "failed", "its name is not valid text");
                    continue;
                };
                let ft = e.file_type()?; // does not follow links
                if ft.is_symlink() {
                    self.note(&joined, "failed", "a symbolic link; links are never imported");
                    continue;
                }
                if ft.is_dir() {
                    subdirs.push((e.path(), joined));
                    continue;
                }
                if !ft.is_file() {
                    self.note(&joined, "skipped", "not a regular file");
                    continue;
                }
                let name = match clean_entry_name(&joined) {
                    Ok(n) if n == joined => n,
                    Ok(_) => {
                        self.note(&joined, "failed", format!("unsafe name ({fname:?} has a backslash); not imported"));
                        continue;
                    }
                    Err(why) => {
                        self.note(&joined, "failed", format!("unsafe name ({why}); not imported"));
                        continue;
                    }
                };
                if backup && name == MANIFEST_PATH {
                    continue;
                }
                let mut f = match open(&e.path()) {
                    Ok(f) => f,
                    Err(err) => {
                        self.note(&name, "failed", format!("cannot be read ({err})"));
                        continue;
                    }
                };
                let size = f.metadata().map(|m| m.len()).unwrap_or(0);
                self.take_entry(source, &name, backup, size, &mut f)?;
            }
            stack.extend(subdirs.into_iter().rev());
        }
        self.nest_entries = self.tree_entries;
        self.convert_formats(source)
    }

    fn read_source(&mut self, src: &Source) -> AppResult<()> {
        let mut f = std::fs::File::open(&src.path).map_err(|e| AppError::BadRequest(format!("cannot read {}: {e}", src.name)))?;
        let mut magic = [0u8; 4];
        let n = f.read(&mut magic)?;
        f.rewind()?;
        let is_zip = n == 4 && (magic == *b"PK\x03\x04" || magic == *b"PK\x05\x06");
        if is_zip {
            return self.read_zip(f, &src.name);
        }
        let cook = src.name.to_ascii_lowercase().ends_with(".cook");
        // another app's file, by its content: a gzipped Paprika recipe, or JSON
        let kind = if !cook && n >= 2 && magic[..2] == [0x1f, 0x8b] {
            Some(ConvertKind::Paprika)
        } else if !cook && starts_like_json(&mut f)? {
            Some(ConvertKind::Json)
        } else {
            None
        };
        if let Some(kind) = kind {
            let cap = self.convert_cap(kind);
            let Some(bytes) = read_capped(&mut f, cap)? else {
                self.note(&src.name, "failed", format!("larger than {cap} bytes; not imported"));
                return Ok(());
            };
            self.nest_entries = 1;
            self.unpacked += bytes.len() as u64;
            let file = self.put_raw(&bytes)?;
            self.convert.push(ToConvert { name: src.name.clone(), kind, file });
            return self.convert_formats(&src.name);
        }
        if !cook {
            self.note(&src.name, "skipped", "not a .cook file, a zip archive or the export of another recipe app");
            return Ok(());
        }
        match read_capped(&mut f, self.limits.recipe_max_bytes)? {
            Some(bytes) => self.add_recipe(&src.name, bytes),
            None => {
                self.note(&src.name, "failed", format!("larger than {} bytes (IMPORT_MAX_FILE_BYTES / MAX_RECIPE_BYTES)", self.limits.recipe_max_bytes));
                Ok(())
            }
        }
    }
}

impl Pending {
    /// Where the `n`th file of the upload is received.
    pub fn raw_path(&self, n: usize) -> PathBuf {
        self.dir.join("raw").join(n.to_string())
    }

    /// Give the upload up.
    pub fn discard(self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    /// [`Self::discard`] on the blocking pool, for async callers.
    pub async fn discard_async(self) {
        let _ = crate::blocking::unbounded(move || self.discard()).await;
    }

    /// Where a git repository is cloned before it is read (inside the upload's directory;
    /// removed with the rest of `raw/` once the upload is read).
    pub fn clone_dir(&self) -> PathBuf {
        self.dir.join("raw").join("clone")
    }

    /// The upload's directory.
    pub fn path(&self) -> &Path {
        &self.dir
    }

    /// Stage the recipes read from a batch of web addresses (kind `urls`); `total` is the
    /// number of addresses (the origin's `urls`).
    pub fn stage_web(self, items: Vec<WebItem>, total: usize, principal: &str, limits: &Limits) -> AppResult<Staged> {
        let origin = Origin { urls: Some(total), ..Default::default() };
        self.stage_with("urls", Some(origin), principal, limits, |st| items.into_iter().try_for_each(|i| st.stage_web(i)))
    }

    /// Read `sources` into the upload's directory and write `upload.json`. On an error the
    /// directory is removed.
    pub fn stage(self, sources: &[Source], principal: &str, limits: &Limits) -> AppResult<Staged> {
        self.stage_with("files", None, principal, limits, |st| sources.iter().try_for_each(|s| st.read_source(s)))
    }

    /// Read a directory tree in place (a clone below [`Self::clone_dir`], or a folder on
    /// the server) as an upload of `kind` (`git` or `directory`). `source` names it in
    /// messages. On an error the upload's directory is removed; the tree itself is only
    /// removed when it is inside the upload's directory.
    pub fn stage_tree(self, root: &Path, source: &str, kind: &'static str, origin: Origin, principal: &str, limits: &Limits) -> AppResult<Staged> {
        self.stage_with(kind, Some(origin), principal, limits, |st| {
            st.tree = true;
            st.read_tree(root, source)
        })
    }

    fn stage_with(self, kind: &'static str, origin: Option<Origin>, principal: &str, limits: &Limits, read: impl FnOnce(&mut Stager) -> AppResult<()>) -> AppResult<Staged> {
        let mut st = Stager {
            dir: &self.dir,
            limits,
            kind,
            manifest: None,
            whole_backup: false,
            tree: false,
            tree_entries: 0,
            recipes: vec![],
            recipe_bytes: 0,
            pictures: vec![],
            picture_paths: HashSet::new(),
            picture_problems: vec![],
            definitions: None,
            accounts: None,
            shopping: None,
            meal_plan: None,
            notes: vec![],
            more_notes: 0,
            unpacked: 0,
            digest: vec![],
            nest_entries: 0,
            convert: vec![],
            format_pictures: HashMap::new(),
            deferred: vec![],
            names: HashSet::new(),
            raw_files: 0,
        };
        let work = read(&mut st);
        let staged = work.and_then(|()| {
            let now = Utc::now();
            st.digest.sort();
            let staged = Staged {
                id: self.id.clone(),
                created_at: now,
                expires_at: now + chrono::Duration::from_std(self.ttl).unwrap_or_else(|_| chrono::Duration::hours(1)),
                principal: principal.to_string(),
                kind: st.kind.into(),
                manifest: st.manifest.take(),
                origin,
                digest: hex::encode(Sha256::digest(st.digest.join("\n").as_bytes())),
                recipes: std::mem::take(&mut st.recipes),
                pictures: std::mem::take(&mut st.pictures),
                picture_problems: std::mem::take(&mut st.picture_problems),
                definitions: st.definitions.take(),
                accounts: st.accounts.take(),
                shopping: st.shopping.take(),
                meal_plan: st.meal_plan.take(),
                notes: std::mem::take(&mut st.notes),
                more_notes: st.more_notes,
                thumbnails_made: false,
            };
            let _ = std::fs::remove_dir_all(self.dir.join("raw"));
            let text = serde_json::to_vec(&staged).map_err(|e| AppError::Internal(format!("upload index: {e}")))?;
            write_private(&self.dir.join("upload.json"), &text)?;
            Ok(staged)
        });
        if staged.is_err() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
        staged
    }
}

/// Files (and folders) in a tree and their bytes, without `.git` and without following links.
pub fn tree_size(root: &Path) -> std::io::Result<(usize, u64)> {
    let (mut n, mut bytes) = (0usize, 0u64);
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)? {
            let e = e?;
            if e.file_name() == ".git" {
                continue;
            }
            n += 1;
            let ft = e.file_type()?;
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() {
                bytes += e.metadata()?.len();
            }
        }
    }
    Ok((n, bytes))
}

/// The pictures of an upload by repository path, and the thumbnails of each picture hash.
pub fn picture_index(staged: &Staged) -> (HashMap<&str, &StagedPicture>, HashMap<String, Vec<&StagedPicture>>) {
    let by_path: HashMap<&str, &StagedPicture> = staged.pictures.iter().map(|p| (p.path.as_str(), p)).collect();
    let mut thumbs: HashMap<String, Vec<&StagedPicture>> = HashMap::new();
    for p in &staged.pictures {
        if let Some(pp) = PicturePath::parse(&p.path).filter(|pp| pp.thumb) {
            thumbs.entry(pp.hash).or_default().push(p);
        }
    }
    (by_path, thumbs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defs(tags: &[&str], cats: &[&str], groups: &[(&str, &[&str])]) -> Definitions {
        Definitions {
            tags: tags.iter().map(|s| s.to_string()).collect(),
            categories: cats.iter().map(|s| s.to_string()).collect(),
            tag_groups: groups.iter().map(|(n, t)| TagGroup { name: n.to_string(), tags: t.iter().map(|s| s.to_string()).collect() }).collect(),
        }
    }

    #[test]
    fn definitions_are_added_and_never_changed() {
        let mine = defs(&["quick", "Vegan"], &["Dinner"], &[("Diet", &["Vegan"])]);
        let theirs = defs(&["vegan", "spicy", "quick"], &["dinner", "Lunch"], &[("diet", &["spicy", "Vegan"]), ("Speed", &["quick"])]);
        let (out, rep) = merge_definitions(&mine, &theirs);
        assert_eq!(out.tags, ["quick", "Vegan", "spicy"]);
        assert_eq!(out.categories, ["Dinner", "Lunch"]);
        assert_eq!(out.tag_groups, defs(&[], &[], &[("Diet", &["Vegan", "spicy"]), ("Speed", &["quick"])]).tag_groups);
        assert_eq!(rep.added_tags, ["spicy"]);
        assert_eq!(rep.added_categories, ["Lunch"]);
        assert_eq!(rep.added_groups, ["Speed"]);
        assert_eq!(rep.added_group_members.len(), 2);
        assert_eq!(rep.conflicts.len(), 2, "{:?}", rep.conflicts);
        assert!(rep.changed);

        // a tag that is in another group here stays there
        let theirs = defs(&[], &[], &[("Other", &["vegan"])]);
        let (out, rep) = merge_definitions(&mine, &theirs);
        assert_eq!(out.tag_groups[0], mine.tag_groups[0]);
        assert_eq!(out.tag_groups[1].tags, Vec::<String>::new());
        assert_eq!(rep.conflicts.len(), 1);

        // the same definitions change nothing
        let (out, rep) = merge_definitions(&mine, &mine);
        assert_eq!(out, mine);
        assert!(!rep.changed && rep.conflicts.is_empty());
    }

    #[test]
    fn entry_names() {
        for ok in ["a.cook", "./a.cook", "dir/a.cook", "dir\\a.cook", "recipes/images/ab/x.jpg"] {
            assert!(clean_entry_name(ok).is_ok(), "{ok}");
        }
        for bad in ["/etc/passwd", "../a.cook", "a/../../b.cook", "C:\\a.cook", "c:/a.cook", "", "a//b.cook", "a\0.cook", "\\\\host\\share\\a.cook"] {
            assert!(clean_entry_name(bad).is_err(), "{bad}");
        }
        assert_eq!(clean_entry_name("./dir\\a.cook").unwrap(), "dir/a.cook");
    }

    #[test]
    fn choices() {
        assert_eq!(Choice::parse("keep-mine"), Some(Choice::KeepMine));
        assert_eq!(Choice::parse("USE_IMPORTED"), Some(Choice::UseImported));
        assert_eq!(Choice::parse("replace"), None);
        let mut c = Choices::default();
        assert_eq!((c.certain(0), c.probable(0)), (Choice::KeepMine, Choice::KeepBoth));
        assert!(!c.replaces());
        c.on_probable = Some(Choice::KeepMine);
        c.items.insert(3, Choice::UseImported);
        assert_eq!((c.probable(0), c.probable(3), c.certain(3)), (Choice::KeepMine, Choice::UseImported, Choice::UseImported));
        assert!(c.replaces());
    }
}
