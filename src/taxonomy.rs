//! Standalone tag and category definitions, stored in the recipes repository.
//!
//! # The definitions file
//!
//! One file at the root of the recipes repository, [`DEFINITIONS_PATH`]
//! (`recipe-taxonomy.json`). It is JSON (RFC 8259, UTF-8) holding one object:
//!
//! ```json
//! {
//!   "version": 1,
//!   "tags": ["quick", "vegetarian"],
//!   "categories": ["Dinner"]
//! }
//! ```
//!
//! * `version` (required): the format version, `1` or `2` ([`FORMAT_VERSION`] is the newest).
//!   A file with any other version is invalid (an older server never guesses at a newer
//!   format). Version 2 adds `tag_groups`; the server writes version 1 while there are no
//!   groups, so that a file without groups stays readable by the release before groups.
//! * `tags`, `categories` (optional, default empty): arrays of strings, the defined labels.
//!   Each name is non-empty, has no leading or trailing whitespace, contains no comma, slash
//!   or line break, and is at most 80 bytes (the same rule as names created through the API).
//!   Names are compared case-insensitively; the same name twice in one array is invalid.
//! * `tag_groups` (optional, version 2 only): an array of `{"name": "Cuisine", "tags":
//!   ["american", "italian"]}` objects, the menus of the Home screen. The order of the groups
//!   and of the tags inside a group is kept. A group name follows the name rule and is unique
//!   without regard to case; a tag is a member of at most one group (compared without regard
//!   to case). A member need not be listed in `tags`: ad-hoc tags can be grouped. A group may
//!   be empty.
//! * Any other key, a duplicated key, a non-string entry, a file that is not a regular file
//!   (symbolic link, submodule) or is larger than [`MAX_BYTES`] is invalid.
//!
//! The file is ignored by the recipe indexer and by Cooklang tools (it is not a `.cook`
//! file). The server writes it in a canonical layout (two-space indentation, one name per
//! line, final newline) and keeps the order of the names; hand edits are welcome, and any
//! valid layout is accepted.
//!
//! # Semantics
//!
//! A defined label exists even when no recipe uses it. A label that recipes use but the file
//! does not define is an *ad-hoc* label: it is listed (flagged `defined: false`), reported as
//! an informational diagnostic, disappears with its last use, and is never written to the file
//! by synchronization. The index of tags and categories is the union of both; the `declared`
//! column of the `tags` table is a projection of this file at the indexed commit (see
//! [`index_definitions`]), except for database-only definitions from before the file
//! existed, which are kept until `export-taxonomy` has moved them into the file
//! (docs/TAXONOMY.md). The tag groups are projected the same way, into the `repo_state` row
//! [`STATE_GROUPS`].

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::db::Conn;
use crate::error::{AppError, AppResult};

/// Repository path of the definitions file.
pub const DEFINITIONS_PATH: &str = "recipe-taxonomy.json";
/// Newest format version this server reads, and the one it writes once tag groups exist.
pub const FORMAT_VERSION: u64 = 2;
/// The version written while there are no tag groups (readable by the release before groups).
pub const BASE_FORMAT_VERSION: u64 = 1;
/// Largest definitions file read or written.
pub const MAX_BYTES: u64 = 256 * 1024;
/// The revision clients send for "the file does not exist yet" (Git's null object id).
pub const ABSENT_REVISION: &str = "0000000000000000000000000000000000000000";

/// One tag group: a named, ordered set of tags (one menu on the Home screen).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TagGroup {
    /// The menu's label, e.g. `Cuisine`. Same rule as a tag name; unique without regard to case.
    pub name: String,
    /// The member tags, in menu order. A tag is in at most one group.
    #[serde(default)]
    pub tags: Vec<String>,
}

/// The defined labels and the tag groups, in file order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Definitions {
    pub tags: Vec<String>,
    pub categories: Vec<String>,
    /// Left out of the serialized form while empty: this struct is hashed into the request
    /// hash and preview token of `taxonomy_export`, which must not change for files without
    /// groups.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tag_groups: Vec<TagGroup>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    version: serde_json::Value,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    categories: Vec<String>,
    /// `None` when the key is absent: a version 1 file must not carry it at all.
    #[serde(default, deserialize_with = "present_groups")]
    tag_groups: Option<Vec<TagGroup>>,
}

/// A present `tag_groups` key must be an array (`null` is not "absent").
fn present_groups<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Vec<TagGroup>>, D::Error> {
    Vec::<TagGroup>::deserialize(d).map(Some)
}

#[derive(Serialize)]
struct OutFile<'a> {
    version: u64,
    tags: &'a [String],
    categories: &'a [String],
    #[serde(skip_serializing_if = "<[TagGroup]>::is_empty")]
    tag_groups: &'a [TagGroup],
}

impl Definitions {
    pub fn list(&self, kind: &str) -> &Vec<String> {
        if kind == "category" { &self.categories } else { &self.tags }
    }

    pub fn list_mut(&mut self, kind: &str) -> &mut Vec<String> {
        if kind == "category" { &mut self.categories } else { &mut self.tags }
    }

    pub fn contains(&self, kind: &str, name: &str) -> bool {
        let n = name.trim().to_lowercase();
        self.list(kind).iter().any(|x| x.to_lowercase() == n)
    }

    pub fn is_empty(&self) -> bool {
        self.tags.is_empty() && self.categories.is_empty() && self.tag_groups.is_empty()
    }

    /// The name of the group `tag` is a member of (compared without regard to case).
    pub fn group_of(&self, tag: &str) -> Option<&str> {
        let n = tag.trim().to_lowercase();
        self.tag_groups.iter().find(|g| g.tags.iter().any(|t| t.to_lowercase() == n)).map(|g| g.name.as_str())
    }
}

/// Check a whole group list (the file rule, also applied to `tag_groups_set` requests): valid
/// names, group names unique and every tag in at most one group, both without regard to case.
pub fn check_groups(groups: &[TagGroup]) -> Result<(), String> {
    let mut names = std::collections::HashSet::new();
    let mut members: std::collections::HashMap<String, &str> = std::collections::HashMap::new();
    for g in groups {
        check_name(&g.name).map_err(|e| format!("tag_groups: {e}"))?;
        if !names.insert(g.name.to_lowercase()) {
            return Err(format!("tag_groups: the group {:?} is listed more than once (names are compared case-insensitively)", g.name));
        }
        for t in &g.tags {
            check_name(t).map_err(|e| format!("tag_groups: group {:?}: {e}", g.name))?;
            if let Some(other) = members.insert(t.to_lowercase(), &g.name) {
                return Err(if other.to_lowercase() == g.name.to_lowercase() {
                    format!("tag_groups: group {:?} lists {t:?} more than once (names are compared case-insensitively)", g.name)
                } else {
                    format!("tag_groups: {t:?} is in the groups {other:?} and {:?}; a tag belongs to at most one group", g.name)
                });
            }
        }
    }
    Ok(())
}

/// Check one label name (the API rule): non-empty, trimmed, no `,` `/` or line breaks, at
/// most 80 bytes.
pub fn check_name(n: &str) -> Result<(), String> {
    if n.is_empty() {
        return Err("a name must not be empty".into());
    }
    if n.trim() != n {
        return Err(format!("{n:?}: a name must not start or end with whitespace"));
    }
    if n.contains([',', '\n', '\r', '/']) || n.len() > 80 || n.chars().any(char::is_control) {
        return Err(format!("{n:?}: names may not contain commas, slashes, line breaks or control characters (max 80 bytes)"));
    }
    Ok(())
}

/// Parse and validate the file content. The error is a human-readable reason.
pub fn parse(bytes: &[u8]) -> Result<Definitions, String> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("the file is {} bytes; the limit is {MAX_BYTES}", bytes.len()));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| format!("not valid UTF-8 (first invalid byte at offset {})", e.valid_up_to()))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let raw: RawFile = serde_json::from_str(text).map_err(|e| format!("not a valid definitions file: {e}"))?;
    let version = match raw.version.as_u64() {
        Some(v @ BASE_FORMAT_VERSION..=FORMAT_VERSION) => v,
        _ => {
            return Err(format!(
                "unsupported format version {} (this server reads versions {BASE_FORMAT_VERSION} to {FORMAT_VERSION})",
                raw.version
            ))
        }
    };
    if version < 2 && raw.tag_groups.is_some() {
        return Err("`tag_groups` needs format version 2 (the file says version 1)".into());
    }
    for (kind, list) in [("tags", &raw.tags), ("categories", &raw.categories)] {
        let mut seen = std::collections::HashSet::new();
        for n in list {
            check_name(n).map_err(|e| format!("{kind}: {e}"))?;
            if !seen.insert(n.to_lowercase()) {
                return Err(format!("{kind}: {n:?} is listed more than once (names are compared case-insensitively)"));
            }
        }
    }
    let tag_groups = raw.tag_groups.unwrap_or_default();
    check_groups(&tag_groups)?;
    Ok(Definitions { tags: raw.tags, categories: raw.categories, tag_groups })
}

/// The canonical text of a definitions file: version 1 without groups, version 2 with them.
pub fn render(d: &Definitions) -> String {
    let version = if d.tag_groups.is_empty() { BASE_FORMAT_VERSION } else { FORMAT_VERSION };
    let out = OutFile { version, tags: &d.tags, categories: &d.categories, tag_groups: &d.tag_groups };
    let mut s = serde_json::to_string_pretty(&out).unwrap_or_default();
    s.push('\n');
    s
}

/// The definitions file as found at one commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    Absent,
    Valid { revision: String, defs: Definitions },
    Invalid { revision: String, error: String },
}

impl FileState {
    /// Blob sha, or [`ABSENT_REVISION`].
    pub fn revision(&self) -> String {
        match self {
            FileState::Absent => ABSENT_REVISION.to_string(),
            FileState::Valid { revision, .. } | FileState::Invalid { revision, .. } => revision.clone(),
        }
    }

    /// The blob sha (`None` when absent): the value used in preview target sets.
    pub fn blob(&self) -> Option<String> {
        match self {
            FileState::Absent => None,
            FileState::Valid { revision, .. } | FileState::Invalid { revision, .. } => Some(revision.clone()),
        }
    }
}

async fn git(dir: &Path, args: &[&str]) -> AppResult<(bool, Vec<u8>)> {
    crate::git::note_git_spawn(dir, args.iter().find(|a| !a.starts_with('-')).copied().unwrap_or(""));
    let out = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new("git").arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| AppError::Git("git timed out reading the definitions file".into()))?
    .map_err(|e| AppError::Git(format!("cannot run git: {e}")))?;
    Ok((out.status.success(), out.stdout))
}

/// Read the definitions file at `rev` from Git objects (never the work tree, so a symlink
/// in the work tree cannot redirect it). Needs no repository lock. Fails only when Git
/// itself fails (unknown `rev`); every problem with the file is [`FileState::Invalid`].
pub async fn read_at(dir: &Path, rev: &str) -> AppResult<FileState> {
    if rev.starts_with('-') {
        return Err(AppError::Git(format!("invalid revision {rev:?}")));
    }
    let spec = format!("{rev}^{{commit}}");
    let (ok, out) = git(dir, &["rev-parse", "--verify", "--quiet", &spec]).await?;
    if !ok {
        return Err(AppError::Git(format!("unknown revision {rev:?}")));
    }
    let commit = String::from_utf8_lossy(&out).trim().to_string();
    let (ok, out) = git(dir, &["--literal-pathspecs", "ls-tree", "-z", "--long", "--full-tree", &commit, "--", DEFINITIONS_PATH]).await?;
    if !ok {
        return Err(AppError::Git(format!("cannot list {DEFINITIONS_PATH} at {commit}")));
    }
    let listing = String::from_utf8_lossy(&out).to_string();
    let Some(entry) = listing.split('\0').find_map(|e| {
        let (meta, path) = e.split_once('\t')?;
        (path == DEFINITIONS_PATH).then(|| meta.split_whitespace().map(str::to_string).collect::<Vec<_>>())
    }) else {
        return Ok(FileState::Absent);
    };
    let (mode, kind, sha, size) = (entry[0].as_str(), entry.get(1).map(String::as_str).unwrap_or(""), entry.get(2).cloned().unwrap_or_default(), entry.get(3));
    if kind != "blob" || !(mode == "100644" || mode == "100755") {
        let what = match mode {
            "120000" => "a symbolic link".to_string(),
            "160000" => "a submodule".to_string(),
            "040000" => "a directory".to_string(),
            m => format!("an entry with mode {m}"),
        };
        return Ok(FileState::Invalid { revision: sha, error: format!("{DEFINITIONS_PATH} is {what}, not a regular file") });
    }
    if let Some(n) = size.and_then(|s| s.parse::<u64>().ok()).filter(|n| *n > MAX_BYTES) {
        return Ok(FileState::Invalid { revision: sha, error: format!("the file is {n} bytes; the limit is {MAX_BYTES}") });
    }
    let (ok, bytes) = git(dir, &["cat-file", "blob", &sha]).await?;
    if !ok {
        return Err(AppError::Git(format!("cannot read blob {sha} of {DEFINITIONS_PATH}")));
    }
    Ok(match parse(&bytes) {
        Ok(defs) => FileState::Valid { revision: sha, defs },
        Err(error) => FileState::Invalid { revision: sha, error },
    })
}

/// Write the definitions file into the work tree of the clone at `dir` (the caller holds the
/// repository lock and commits it). Same protections as recipe writes: the file must be a
/// regular file or absent (a symbolic link, directory or other entry is refused, never
/// followed), it lives directly in the clone's root, and the text is size-limited.
pub async fn write(dir: &Path, defs: &Definitions) -> AppResult<()> {
    let text = render(defs);
    if text.len() as u64 > MAX_BYTES {
        return Err(AppError::BadRequest(format!("the definitions would be {} bytes; the limit is {MAX_BYTES}", text.len())));
    }
    let root = tokio::fs::canonicalize(dir).await?;
    let p = root.join(DEFINITIONS_PATH);
    match tokio::fs::symlink_metadata(&p).await {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(AppError::BadRequest(format!("refusing to write {DEFINITIONS_PATH}: it is a symbolic link in the repository work tree")));
        }
        Ok(m) if !m.is_file() => {
            return Err(AppError::BadRequest(format!("refusing to write {DEFINITIONS_PATH}: it is not a regular file in the repository work tree")));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    // write a sibling temporary file and rename it over the target: a rename replaces a
    // symlink created in between instead of following it
    let tmp = root.join(format!(".{DEFINITIONS_PATH}.tmp"));
    let _ = tokio::fs::remove_file(&tmp).await;
    {
        use tokio::io::AsyncWriteExt;
        let mut f = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&tmp).await?;
        f.write_all(text.as_bytes()).await?;
        f.flush().await?;
    }
    tokio::fs::rename(&tmp, &p).await?;
    Ok(())
}

// ----- the index hook ---------------------------------------------------------------------

/// `repo_state` key: `file` once the `declared` flags are a pure projection of the file.
pub const STATE_SOURCE: &str = "taxonomy_source";
/// `repo_state` keys describing the last read of the file by the indexer.
pub const STATE_REVISION: &str = "taxonomy_revision";
pub const STATE_STALE: &str = "taxonomy_stale";
pub const STATE_ERROR: &str = "taxonomy_error";
/// `repo_state` key holding the tag groups of the last valid file, as a JSON array of
/// [`TagGroup`] in file order: the index's projection of `tag_groups`, written by
/// [`index_definitions`] in the indexing transaction, so a rebuild from an empty database
/// reproduces it. A missing row means no groups.
pub const STATE_GROUPS: &str = "taxonomy_groups";

/// The projected tag groups from the stored `repo_state` value (missing or unreadable: none).
pub fn groups_from_state(value: Option<&str>) -> Vec<TagGroup> {
    value.and_then(|v| serde_json::from_str(v).ok()).unwrap_or_default()
}
/// Diagnostic class for a definitions file problem.
pub const DIAG_TAXONOMY: &str = "taxonomy";

/// Index hook, called by the indexer inside its transaction for the commit `head` being
/// indexed (after the recipe rows are written, before orphan tags are cleaned up).
///
/// * Valid file: the `declared` flags become exactly the file's definitions (rows are
///   created for definitions nobody uses). While database-only definitions from before the
///   file existed are still missing from the file (`export-taxonomy` not run yet), they are
///   kept declared and a warning diagnostic says so; nothing is discarded.
/// * No file: once the projection is active the definitions are empty; before that (legacy
///   mode) the database-only definitions are left alone. Either way there are no tag groups.
/// * The tag groups of a valid file are stored in [`STATE_GROUPS`]; an invalid file keeps the
///   last valid ones, like the definitions.
/// * Invalid file: an error diagnostic is recorded, the last valid definitions stay
///   (`taxonomy_stale` = true), and indexing continues.
///
/// Never fails the run for a problem with the file itself; only Git or database failures
/// are errors.
///
/// Afterwards every label's display name is chosen ([`crate::db::refresh_label_names`]):
/// the file's spelling for a defined label, otherwise the spelling most recipes use.
pub async fn index_definitions(tx: &mut Conn, dir: &Path, head: &str) -> AppResult<()> {
    let state = read_at(dir, head).await?;
    index_definitions_read(tx, dir, head, Some(state), true).await
}

/// What [`index_definitions_read`] is given about the definitions file of an index run.
///
/// `state`: the file at `head`, read before the index transaction ([`read_at`], so no git
/// process runs inside it), or `None` when the run did not change the file (an incremental
/// step whose diff does not name [`DEFINITIONS_PATH`]). `labels_changed`: whether the run
/// may have changed any recipe's labels (the spellings the display names are chosen from).
///
/// * `state` given: exactly [`index_definitions`].
/// * `state` `None` while the `declared` flags are a projection of the file (`file` mode):
///   the projection made at the indexed commit still holds (the same file), so nothing is
///   projected; the display names are chosen again only when `labels_changed` (with the
///   file's names protected by their `declared` rows, as in `file` mode they always are).
/// * `state` `None` in legacy mode: the file is read here, and everything runs as in
///   [`index_definitions`] (the database-only definitions can change without the file).
pub async fn index_definitions_read(tx: &mut Conn, dir: &Path, head: &str, state: Option<FileState>, labels_changed: bool) -> AppResult<()> {
    let file_mode_before = crate::db::get_state_conn(tx, STATE_SOURCE).await?.as_deref() == Some("file");
    let state = match state {
        Some(s) => Some(s),
        None if file_mode_before => None,
        None => Some(read_at(dir, head).await?),
    };
    let Some(state) = state else {
        if !labels_changed {
            return Ok(());
        }
        // in `file` mode every defined name has a declared row, which the refresh protects
        // already: the lists add nothing
        return crate::db::refresh_label_names(tx, true, &[], &[]).await;
    };
    let defined = project_file(tx, head, state).await?.unwrap_or_default();
    let file_mode = crate::db::get_state_conn(tx, STATE_SOURCE).await?.as_deref() == Some("file");
    crate::db::refresh_label_names(tx, file_mode, &defined.tags, &defined.categories).await
}

/// The projection part of [`index_definitions`], for the file as read at `head`. Returns
/// the definitions of a valid file.
async fn project_file(tx: &mut Conn, head: &str, state: FileState) -> AppResult<Option<Definitions>> {
    let source = crate::db::get_state_conn(tx, STATE_SOURCE).await?;
    let projecting = source.as_deref() == Some("file");
    match &state {
        FileState::Invalid { revision, error } => {
            let msg = format!(
                "{error}. The last valid tag and category definitions are kept (marked stale) until the file is fixed; recipes and their labels are not affected. See docs/TAXONOMY.md for the format"
            );
            crate::db::record_taxonomy_diagnostic(tx, revision, head, "error", &msg).await?;
            crate::db::set_state(tx, STATE_STALE, "true").await?;
            crate::db::set_state(tx, STATE_ERROR, error).await?;
            crate::db::set_state(tx, STATE_REVISION, revision).await?;
            return Ok(None);
        }
        FileState::Absent if !projecting => {
            // legacy mode: the database-only definitions stay as they are
            crate::db::delete_diagnostic(tx, DEFINITIONS_PATH).await?;
            crate::db::set_state(tx, STATE_STALE, "false").await?;
            crate::db::set_state(tx, STATE_ERROR, "").await?;
            crate::db::set_state(tx, STATE_REVISION, ABSENT_REVISION).await?;
            crate::db::set_state(tx, STATE_GROUPS, "[]").await?;
            return Ok(None);
        }
        _ => {}
    }
    let defs = match &state {
        FileState::Valid { defs, .. } => defs.clone(),
        _ => Definitions::default(),
    };
    let missing = if projecting { vec![] } else { crate::db::declared_not_in(tx, &defs).await? };
    crate::db::project_definitions(tx, &defs, missing.is_empty()).await?;
    if missing.is_empty() {
        crate::db::set_state(tx, STATE_SOURCE, "file").await?;
        crate::db::delete_diagnostic(tx, DEFINITIONS_PATH).await?;
    } else {
        let names: Vec<String> = missing.iter().map(|(k, n)| format!("{k} {n:?}")).collect();
        let msg = format!(
            "{} database-only definition(s) are not in {DEFINITIONS_PATH} yet ({}); they are kept until `simmer export-taxonomy` (or POST /api/taxonomy/export) moves them into the file",
            missing.len(),
            names.join(", ")
        );
        crate::db::record_taxonomy_diagnostic(tx, &state.revision(), head, "warning", &msg).await?;
    }
    crate::db::set_state(tx, STATE_STALE, "false").await?;
    crate::db::set_state(tx, STATE_ERROR, "").await?;
    crate::db::set_state(tx, STATE_REVISION, &state.revision()).await?;
    crate::db::set_state(tx, STATE_GROUPS, &serde_json::to_string(&defs.tag_groups).unwrap_or_else(|_| "[]".into())).await?;
    Ok(match state {
        FileState::Valid { defs, .. } => Some(defs),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_render_round_trip() {
        let d = parse(b"{\"version\": 1, \"tags\": [\"Quick\", \"vegan\"]}").unwrap();
        assert_eq!(d.tags, ["Quick", "vegan"]);
        assert!(d.categories.is_empty());
        assert_eq!(parse(render(&d).as_bytes()).unwrap(), d);
        assert!(render(&d).ends_with("]\n}\n"));
    }

    #[test]
    fn invalid_files_are_refused() {
        assert!(parse(b"{\"tags\": []}").is_err(), "version is required");
        assert!(parse(b"{\"version\": 3}").unwrap_err().contains("version"));
        assert!(parse(b"{\"version\": 0}").unwrap_err().contains("version"));
        assert!(parse(b"{\"version\": \"1\"}").is_err());
        assert!(parse(b"{\"version\": 1, \"tags\": [\"a\", \"A\"]}").unwrap_err().contains("more than once"));
        assert!(parse(b"{\"version\": 1, \"tag\": [\"a\"]}").is_err(), "unknown keys are refused");
        assert!(parse(b"{\"version\": 1, \"tags\": [\"a\"], \"tags\": [\"b\"]}").is_err(), "duplicate keys");
        assert!(parse(b"{\"version\": 1, \"tags\": [\" a\"]}").is_err());
        assert!(parse(b"{\"version\": 1, \"tags\": [\"a,b\"]}").is_err());
        assert!(parse(b"{\"version\": 1, \"tags\": [1]}").is_err());
        assert!(parse(b"{\"version\": 1,").is_err());
        assert!(parse(&vec![b' '; MAX_BYTES as usize + 1]).unwrap_err().contains("limit"));
    }

    fn groups(d: &Definitions) -> Vec<(&str, Vec<&str>)> {
        d.tag_groups.iter().map(|g| (g.name.as_str(), g.tags.iter().map(String::as_str).collect())).collect()
    }

    #[test]
    fn version_2_round_trips_groups_in_order() {
        let src = br#"{"version": 2, "tags": ["italian"], "categories": ["Dinner"],
            "tag_groups": [{"name": "Diet", "tags": ["vegetarian", "Vegan"]}, {"name": "Cuisine", "tags": ["italian", "american"]}, {"name": "Empty", "tags": []}, {"name": "Bare"}]}"#;
        let d = parse(src).unwrap();
        assert_eq!(groups(&d), [("Diet", vec!["vegetarian", "Vegan"]), ("Cuisine", vec!["italian", "american"]), ("Empty", vec![]), ("Bare", vec![])]);
        assert_eq!(d.tags, ["italian"], "a member need not be a defined tag");
        let text = render(&d);
        assert!(text.starts_with("{\n  \"version\": 2,"), "{text}");
        assert_eq!(parse(text.as_bytes()).unwrap(), d);
        assert_eq!(d.group_of("VEGAN"), Some("Diet"));
        assert_eq!(d.group_of("quick"), None);
        // version 2 without the key, or with an empty list, is valid and has no groups
        assert!(parse(b"{\"version\": 2}").unwrap().tag_groups.is_empty());
        assert!(parse(b"{\"version\": 2, \"tag_groups\": []}").unwrap().tag_groups.is_empty());
    }

    #[test]
    fn version_1_is_written_while_there_are_no_groups() {
        let d = parse(b"{\"version\": 2, \"tags\": [\"a\"], \"tag_groups\": []}").unwrap();
        let text = render(&d);
        assert_eq!(text, "{\n  \"version\": 1,\n  \"tags\": [\n    \"a\"\n  ],\n  \"categories\": []\n}\n");
        assert!(!text.contains("tag_groups"));
        // the serialized struct (hashed into taxonomy_export requests) is unchanged without groups
        assert_eq!(serde_json::to_string(&d).unwrap(), "{\"tags\":[\"a\"],\"categories\":[]}");
    }

    #[test]
    fn invalid_groups_are_refused() {
        let bad = |groups: &str| parse(format!("{{\"version\": 2, \"tag_groups\": {groups}}}").as_bytes()).unwrap_err();
        assert!(parse(b"{\"version\": 1, \"tag_groups\": []}").unwrap_err().contains("version 2"), "version 1 has no groups key");
        assert!(bad(r#"[{"name": "A"}, {"name": "a"}]"#).contains("more than once"), "group names are unique without regard to case");
        assert!(bad(r#"[{"name": "A", "tags": ["x"]}, {"name": "B", "tags": ["X"]}]"#).contains("at most one group"));
        assert!(bad(r#"[{"name": "A", "tags": ["x", "X"]}]"#).contains("more than once"));
        assert!(bad(r#"[{"name": "", "tags": []}]"#).contains("empty"));
        assert!(bad(r#"[{"name": "A/B"}]"#).contains("slashes"));
        assert!(bad(r#"[{"name": "A", "tags": ["x,y"]}]"#).contains("commas"));
        assert!(bad(r#"[{"name": "A", "tags": [" x"]}]"#).contains("whitespace"));
        assert!(bad(r#"[{"tags": ["x"]}]"#).contains("name"), "a group needs a name");
        assert!(bad(r#"[{"name": "A", "tags": [1]}]"#).contains("not a valid definitions file"));
        assert!(bad(r#"[{"name": "A", "colour": "red"}]"#).contains("not a valid definitions file"), "unknown keys in a group");
        assert!(bad(r#"{"name": "A"}"#).contains("not a valid definitions file"), "tag_groups is an array");
        assert!(bad("null").contains("not a valid definitions file"));
    }
}
