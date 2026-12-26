//! Request/response types shared by the REST API and the MCP tools.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::cooklang::{CookwareRef, IngredientRef, Section, Segment, StepView, TimerRef};

/// How many ingredient names a summary carries (`RecipeSummary::ingredient_names`; the
/// `LIMIT` of `SUMMARY_COLS` in `db` says the same).
pub const SUMMARY_INGREDIENTS: usize = 6;

/// The first [`SUMMARY_INGREDIENTS`] names, each once (compared trimmed and in lower case, as
/// the index's `name_key`), in the order given.
pub fn first_ingredient_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    names.filter(|n| seen.insert(n.trim().to_lowercase())).take(SUMMARY_INGREDIENTS).map(str::to_string).collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct RecipeSummary {
    /// The recipe id: the persistent `id` from the file's metadata, or (for an un-normalised
    /// file) the UUID v5 of its path. See `id_source` and `id_status`.
    pub id: Uuid,
    /// `persistent` (an `id` in the file's front matter; survives renames) or `path`
    /// (un-normalised: derived from the path, changes when the file moves).
    pub id_source: String,
    /// `unique` (the id resolves to this recipe), `winner` (another file carries the same id;
    /// this one carried it first and keeps it for reads, but id-addressed writes are refused),
    /// `loser` / `ambiguous` (another file carries the same id; address this one by path), or
    /// `shadowed` (its path-derived id is another recipe's persistent id; path only).
    pub id_status: String,
    /// Other files that carry the same persistent id (empty normally).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub id_conflict_paths: Vec<String>,
    pub path: String,
    pub slug: String,
    pub title: String,
    pub description: Option<String>,
    pub servings: Option<i32>,
    pub prep_minutes: Option<i32>,
    pub cook_minutes: Option<i32>,
    pub total_minutes: Option<i32>,
    pub source: Option<String>,
    /// Front matter `author` (the person and/or site or book the recipe is credited to);
    /// read from the `author` key only.
    pub author: Option<String>,
    pub tags: Vec<String>,
    pub categories: Vec<String>,
    /// The names of the first few ingredients (at most six, each once, in the order the
    /// recipe uses them): what a list shows for a recipe without a description.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ingredient_names: Vec<String>,
    pub blob_sha: String,
    pub commit_sha: Option<String>,
    pub updated_at: DateTime<Utc>,
    /// True when the current file in Git could not be indexed: the parsed fields above are
    /// the last-known-good version (from `blob_sha`), not the current file. See `diagnostic`.
    pub stale: bool,
    /// Why the current file could not be indexed (present when `stale`).
    pub diagnostic: Option<IndexDiagnostic>,
    /// The main picture (front matter `image`), docs/IMAGES.md.
    pub image: Option<crate::images::ImageRef>,
    /// True when the recipe is a variation: its front matter key `adapted_from` names another
    /// recipe's id (`recipes.adapted_from`, docs/DRAFTS.md). Also true when that recipe no
    /// longer exists.
    pub variation: bool,
    /// The id `adapted_from` names (the index column; see `variation`). Not serialised in
    /// summaries: the detail carries it as `adapted_from_id`.
    #[serde(skip)]
    pub adapted_from_id: Option<Uuid>,
}

/// An identity finding (see `identity_diagnostics`), recomputed by every index run.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IdentityDiagnostic {
    pub path: String,
    /// `id_conflict` (error: several files carry the same persistent id; `paths` names them
    /// all, `winner` is the one that keeps the id for reads, if history decides),
    /// `id_shadowed` (warning), `id_invalid` (warning) or `moved_unnormalised` (info).
    pub class: String,
    pub severity: String,
    pub recipe_id: Option<Uuid>,
    pub paths: Vec<String>,
    pub winner: Option<String>,
    pub message: String,
    pub commit_sha: Option<String>,
}

/// One file in an id normalisation or repair.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IdChange {
    pub path: String,
    /// The id the file has now and where it comes from (`persistent` or `path`).
    pub current_id: Uuid,
    pub current_id_source: String,
    /// The id written (or, in a dry run, that would be written).
    pub new_id: Option<Uuid>,
    /// `assign_path_id` (the current path-derived id, so links keep working),
    /// `assign_random_id` (the path-derived id is already held by another file, or a repair),
    /// `already_persistent` (nothing to do) or `skip` (see `reason`).
    pub action: String,
    pub reason: Option<String>,
    /// The file's `>>` metadata lines were moved into front matter first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub converted_meta_lines: bool,
    /// The file's revision (blob sha) after the change, for single-recipe operations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

/// Result of normalising recipe ids (one recipe or all of them) or repairing one.
#[derive(Debug, Clone, Serialize)]
pub struct IdAssignReport {
    pub dry_run: bool,
    pub operation_id: Option<String>,
    /// `saved_indexed` / `saved_index_pending` when a commit was made.
    pub outcome: Option<Outcome>,
    pub commit: Option<String>,
    /// True when this answers a retry of an operation that already completed; `files` is
    /// then empty (the commit is the record).
    pub replayed: bool,
    pub assigned: usize,
    /// Of `assigned`, how many got a random id instead of their path-derived id.
    pub random: usize,
    pub already_persistent: usize,
    pub skipped: usize,
    pub files: Vec<IdChange>,
}

/// A file that could not be indexed, recorded per path until it indexes cleanly or is deleted.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IndexDiagnostic {
    pub path: String,
    /// Git blob that was processed and failed (the current file).
    pub blob_sha: String,
    /// Commit at which the failure was recorded (the commit being indexed).
    pub commit_sha: Option<String>,
    /// Commit that last changed this file (where to look to fix it), when known.
    pub file_commit: Option<String>,
    /// Machine-readable class: `rejected_path`, `not_regular_file`, `too_large`,
    /// `invalid_utf8`, `nul_byte`, `parse`, `database` or `search_truncated`.
    pub class: String,
    /// `error` (not indexed, or a stale last-known-good row is served) or `warning`
    /// (indexed, with a caveat).
    pub severity: String,
    pub message: String,
    /// When this blob first failed.
    pub recorded_at: DateTime<Utc>,
    /// A last-known-good row is still served for this path, marked `stale`.
    pub has_stale_row: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecipeList {
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
    pub recipes: Vec<RecipeSummary>,
}

/// The recipe a reference ingredient (`@./danish-dough{1%batch}`) points to.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RecipeLink {
    /// Repository path of the target, e.g. `pastry/danish-dough.cook`.
    pub path: String,
    pub id: Uuid,
    pub slug: String,
    pub title: String,
}

/// One ingredient occurrence as the recipe detail and the preview return it: the parser's
/// [`IngredientRef`] fields unchanged (`name` stays the text as written, `./danish-dough` for a
/// reference, so scaling anchors, renames and the ingredient index keep working), plus
/// `reference` for recipe references only (docs/RECIPE_WARNINGS.md, "References"):
/// absent on an ordinary ingredient, the target recipe when the path names an indexed recipe,
/// `null` when it names none (or points outside the repository).
#[derive(Debug, Clone, Serialize)]
pub struct IngredientView {
    #[serde(flatten)]
    pub ingredient: IngredientRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<Option<RecipeLink>>,
}

impl From<IngredientRef> for IngredientView {
    fn from(ingredient: IngredientRef) -> Self {
        IngredientView { ingredient, reference: None }
    }
}

impl std::ops::Deref for IngredientView {
    type Target = IngredientRef;
    fn deref(&self) -> &IngredientRef {
        &self.ingredient
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RecipeDetail {
    #[serde(flatten)]
    pub summary: RecipeSummary,
    pub servings_text: Option<String>,
    pub created_at: DateTime<Utc>,
    pub metadata: Map<String, Value>,
    /// Structure of the recipe: sections containing steps (with ordered segments), notes, comments.
    pub sections: Vec<Section>,
    /// Flat list of steps (same data as in `sections`), with plain text and timer totals.
    pub steps: Vec<StepView>,
    /// Every ingredient occurrence in order; segments reference these by `index`. A recipe
    /// reference (`@./other{}`) also carries `reference` (see [`IngredientView`]).
    pub ingredients: Vec<IngredientView>,
    pub cookware: Vec<CookwareRef>,
    pub timers: Vec<TimerRef>,
    /// Gallery pictures (front matter `images`, without the main picture).
    pub images: Vec<crate::images::ImageRef>,
    /// Values of `image` / `images` that are not repository pictures (kept, never fetched).
    pub external_images: Vec<String>,
    /// Original pictures (front matter `source_images`): the photographed recipe card or
    /// cookbook page the recipe was read from, in display order; `[]` when there are none.
    /// Not the main picture and not the gallery (docs/IMAGES.md).
    pub source_images: Vec<crate::images::ImageRef>,
    /// The current `.cook` text from Git. When `stale` is true this is the text that failed
    /// to index (lossy UTF-8), while the parsed fields are the last-known-good version.
    pub cook_source: String,
    /// The recipe this one was adapted from (front matter `adapted_from: <id>`, written by a
    /// saved variation draft, docs/DRAFTS.md), when that id names an indexed recipe; null
    /// when the key is absent or names no recipe (any more).
    pub adapted_from: Option<RecipeLink>,
    /// The id the front matter key `adapted_from` names, also when it names no recipe any more
    /// (then `adapted_from` is null and `variation` true); null when the key is absent, is not
    /// an id or names the recipe itself.
    pub adapted_from_id: Option<Uuid>,
    /// True when showing the amounts by weight (`POST /api/recipes/{id}/scale` with
    /// `weights: all` and no target) could show some amount differently: an ingredient, not
    /// fixed, with an amount that can be read, in a mass unit other than grams that comes to at
    /// least 1 g, or a volume of at least one tablespoon that is not a reference to another
    /// recipe. Worked out from the ingredients as written; the density table and cache are not
    /// consulted, so an ingredient no density is known for counts. Not stored.
    pub weighable: bool,
    /// The same with `small_amounts: true`: also a volume below one tablespoon (not a pinch or
    /// a dash) or a mass below 1 g. Always true when `weighable` is. Not stored.
    pub weighable_small: bool,
}

// ----- writes: caller, options, outcomes ----------------------------------------------------

/// Who is writing. Every commit the application makes carries `principal` in the
/// `Recipe-Server-Caller` trailer, and idempotency keys are bound to it.
///
/// | transport | principal | `Created-by` trailer |
/// |---|---|---|
/// | web session | `user:<uid>` (lowercased) | `<uid>` |
/// | HTTP bearer token (REST and `/mcp`) | `bearer` | none |
/// | OIDC access token at `/mcp` | `oidc:<sub>`, or `oidc:<username_claim>` ([`Caller::oidc`]) | none |
/// | `simmer mcp-stdio` | `MCP_STDIO_ACTOR`, default `stdio:<unix user>` | none |
/// | CLI subcommands (`import-dir`, ...) | `cli:<unix user>` | none |
/// | library callers that pass none (tests) | `internal` | none |
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Caller {
    pub principal: String,
    /// LDAP uid for the `Created-by` attribution trailer (web sessions only).
    pub uid: Option<String>,
}

impl Caller {
    pub fn user(uid: &str) -> Self {
        let uid = uid.trim();
        Self { principal: format!("user:{}", uid.to_ascii_lowercase()), uid: Some(uid.to_string()) }
    }
    pub fn bearer() -> Self {
        Self { principal: "bearer".into(), uid: None }
    }
    /// The stdio MCP transport, attributed to `actor` (`AppService::stdio_actor()`:
    /// `MCP_STDIO_ACTOR`, default `stdio:<unix user>`). Reduced to one line of at most 200
    /// bytes; an empty value falls back to `stdio`.
    pub fn stdio(actor: &str) -> Self {
        let a = clean_principal(actor);
        Self { principal: if a.is_empty() { "stdio".into() } else { a }, uid: None }
    }
    /// The holder of an OIDC access token at `/mcp`: `oidc:<name>`, where `name` is the
    /// token's `sub` or the claim named by `mcp.oidc.username_claim`.
    ///
    /// `None` when the cleaning rules of the other principals would change `name` (control
    /// characters, runs of whitespace, whitespace at either end, an empty name) or when the
    /// whole principal is longer than 200 bytes. The name is refused rather than cleaned:
    /// idempotency keys and jobs belong to the principal, so two different subjects must
    /// never end up with the same one.
    pub fn oidc(name: &str) -> Option<Self> {
        let principal = format!("oidc:{name}");
        (!name.is_empty() && principal.len() <= 200 && clean_principal(name) == name).then_some(Self { principal, uid: None })
    }
    /// A CLI subcommand run by the effective unix user: `cli:<user>`.
    pub fn cli() -> Self {
        let user = crate::config::unix_user_name().unwrap_or_else(|| "unknown".into());
        Self { principal: clean_principal(&format!("cli:{user}")), uid: None }
    }
    /// Someone who is not logged in, where the access settings let them write (`anyone`).
    pub fn visitor() -> Self {
        Self { principal: "visitor".into(), uid: None }
    }
    pub fn internal() -> Self {
        Self { principal: "internal".into(), uid: None }
    }
}

/// One line, no control characters, at most 200 bytes (on a char boundary).
fn clean_principal(s: &str) -> String {
    let one: String = s.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect();
    let mut out = one.split_whitespace().collect::<Vec<_>>().join(" ");
    while out.len() > 200 {
        out.pop();
    }
    out
}

impl Default for Caller {
    fn default() -> Self {
        Self::internal()
    }
}

/// Per-request write options shared by HTTP and MCP.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteOptions {
    /// Client-chosen idempotency key (HTTP `Idempotency-Key`, MCP `idempotency_key`). When
    /// absent the server generates an operation id and returns it.
    pub idempotency_key: Option<String>,
    /// The recipe revision (`blob_sha`) the caller last read. Required for update and
    /// delete while `REQUIRE_REVISION` is on; optional (but checked) for tag assignment.
    pub expected_revision: Option<String>,
}

/// What happened to a write that was saved. A write that was not saved, or whose
/// outcome is unknown, is an error (`not_saved` / `outcome_unknown`) instead.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The commit is on the remote and the index includes it.
    SavedIndexed,
    /// The commit is on the remote; the index has not caught up yet (it will on the next
    /// sync, poll or write, without another commit). Reads can lag until then.
    SavedIndexPending,
}

#[derive(Debug, Clone, Serialize)]
pub struct MutationResult {
    /// Operation id: the client's idempotency key, or one the server generated.
    pub operation_id: String,
    pub outcome: Outcome,
    /// Same as `outcome == saved_indexed`.
    pub indexed: bool,
    pub changed: bool,
    /// True when this response replays an operation that had already completed (no new write).
    pub replayed: bool,
    /// Git commit that contains the change (None when nothing changed).
    pub commit: Option<String>,
    /// Repository path of the recipe.
    pub path: Option<String>,
    pub id: Option<Uuid>,
    /// The recipe's revision (git blob sha) as written by this operation; send it as
    /// `expected_revision` with the next update or delete. `null` after a delete.
    pub revision: Option<String>,
    /// The recipe as currently indexed (absent while indexing is pending, or after a
    /// delete). On a replay it can be newer than `revision`.
    pub recipe: Option<RecipeDetail>,
    /// False when the save is confirmed and indexed, but the index could not read the
    /// saved file (e.g. a database limit): the file is in Git, reads show the last readable
    /// version (`recipe.stale`) or nothing, and `diagnostic` says why. True otherwise
    /// (including after a delete and while indexing is pending). Content that is known in
    /// advance not to index (NUL bytes, over `INDEX_MAX_FILE_BYTES`) is refused with 400
    /// before anything is saved.
    pub indexable: bool,
    /// Why the saved file could not be indexed (present when `indexable` is false).
    pub diagnostic: Option<IndexDiagnostic>,
    /// Advisory findings about the saved text (docs/RECIPE_WARNINGS.md); omitted when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<RecipeWarning>,
}

/// Result of `GET /api/operations/{id}` / `operations_get`.
#[derive(Debug, Clone, Serialize)]
pub struct OperationStatus {
    pub operation_id: String,
    /// `saved`: on the remote. `not_saved`: the remote was checked and does not have it
    /// (retrying with the same key is safe). `unknown`: the remote could not be checked.
    pub status: String,
    /// `saved_indexed`, `saved_index_pending`, `not_saved` or `unknown`.
    pub outcome: String,
    pub indexed: bool,
    pub op_type: Option<String>,
    pub commit: Option<String>,
    pub committed_at: Option<DateTime<Utc>>,
    pub path: Option<String>,
    pub id: Option<Uuid>,
    pub revision: Option<String>,
    pub message: Option<String>,
}

/// Body of `PUT /api/recipes/{id}`: the new content plus the revision it was based on.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct UpdateRequest {
    /// The recipe's `blob_sha` from the read this edit is based on.
    pub expected_revision: Option<String>,
    /// Set when the new text is an AI variation of this recipe that replaces it (the web UI's
    /// "Use once", then "Replace original…"): what the user asked the model for. It only
    /// labels the commit ("Replace recipe with a variation: {title} ({instruction})"), so a long
    /// one is shortened rather than refused; empty or absent is an ordinary update.
    #[serde(default)]
    pub variation_instruction: Option<String>,
    /// Set when the new text is this recipe with its amounts converted to weights (the web
    /// UI's "Keep these weights"). It only labels the commit ("Convert recipe amounts to
    /// weights: {title}"); false or absent is an ordinary update. Not together with a
    /// non-empty `variation_instruction` (400).
    #[serde(default)]
    pub converted_to_weights: bool,
    #[serde(flatten)]
    pub recipe: RecipeInput,
}

// ----- history and restore (src/service/history.rs) ----------------------------------------

/// Query of `GET /api/recipes/{id}/history`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct HistoryQuery {
    /// Most versions to return: default 50, at most 200.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Paging: only versions older than this commit (the last `commit` of the previous page).
    #[serde(default)]
    pub before: Option<String>,
}

/// One commit that changed a recipe file.
#[derive(Debug, Clone, Serialize)]
pub struct HistoryEntry {
    pub commit: String,
    /// Commit time.
    pub time: DateTime<Utc>,
    /// The first line of the commit message (never the trailers).
    pub subject: String,
    /// The `Created-by` trailer (the web user who saved), when the commit carries the
    /// application's trailer block; null for commits made elsewhere.
    pub created_by: Option<String>,
    /// The `Recipe-Server-Op-Type` trailer (`create`, `update`, `restore`, ...), or null.
    pub op_type: Option<String>,
    /// Blob sha of the file at this commit.
    pub revision: String,
    /// The file's path at this commit (differs from the current path before a rename).
    pub path: String,
}

/// `GET /api/recipes/{id}/history`.
#[derive(Debug, Clone, Serialize)]
pub struct RecipeHistory {
    pub recipe: RecipeLink,
    /// Newest first.
    pub versions: Vec<HistoryEntry>,
    /// True when older versions exist: ask again with `before` = the last `commit`.
    pub has_more: bool,
}

/// The commit an old version comes from.
#[derive(Debug, Clone, Serialize)]
pub struct VersionInfo {
    pub commit: String,
    pub time: DateTime<Utc>,
    pub subject: String,
    pub created_by: Option<String>,
    pub op_type: Option<String>,
}

/// `GET /api/recipes/{id}/history/{commit}`: the recipe as of that commit, in the shape of
/// `GET /api/recipes/{id}` (parsed from the file at that commit: `blob_sha`, `path`, `slug` and
/// every field that comes from the text are the version's; `id` is the recipe's current id).
/// Pictures carry `available` (false: not in the repository any more, the url answers 404).
#[derive(Debug, Clone, Serialize)]
pub struct RecipeVersion {
    #[serde(flatten)]
    pub detail: RecipeDetail,
    /// Blob sha of the file at that commit (the same as `blob_sha`).
    pub revision: String,
    pub version: VersionInfo,
}

/// `GET /api/recipes/{id}/history/{commit}?diff=true`.
#[derive(Debug, Clone, Serialize)]
pub struct VersionDiff {
    pub commit: String,
    pub path: String,
    /// The path before this commit when it renamed the file.
    pub old_path: Option<String>,
    /// Unified diff of the recipe file from the version before this commit to this commit
    /// (against nothing when the commit added the file).
    pub diff: String,
}

/// Body of `POST /api/recipes/{id}/restore`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct RestoreRequest {
    /// The commit whose version of the recipe to restore (full or abbreviated hex), from the
    /// recipe's history.
    pub commit: String,
    /// The recipe's current `blob_sha` (required).
    #[serde(default)]
    pub expected_revision: Option<String>,
    /// When pictures the old version references exist neither in the repository nor in that
    /// version's commit: true removes those references from the restored text; false (the
    /// default) refuses with 422 `missing_pictures`.
    #[serde(default)]
    pub drop_missing_pictures: bool,
}

/// `POST /api/recipes/{id}/restore`: the write result plus what the restore did.
#[derive(Debug, Clone, Serialize)]
pub struct RestoreResult {
    #[serde(flatten)]
    pub result: MutationResult,
    /// True when the old version is identical to the current file: nothing was committed.
    pub unchanged: bool,
    /// The commit the restored text was taken from (full sha).
    pub restored_from: String,
    /// Picture files brought back from that commit in the same commit (with thumbnails).
    pub restored_pictures: Vec<String>,
    /// Picture references removed from the text (`drop_missing_pictures`).
    pub dropped_pictures: Vec<String>,
}

// ----- recently deleted recipes (src/service/deleted.rs) -------------------------------------

/// Query of `GET /api/admin/deleted`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct DeletedQuery {
    /// Most entries to return: default 50, at most 200.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Paging: only entries after this one, as `next_before` of the previous page gives it
    /// (`<commit>:<path>`). A bare commit means after every entry of that commit.
    #[serde(default)]
    pub before: Option<String>,
}

/// One recipe file that a commit deleted and that is still deleted.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DeletedRecipe {
    /// The title from the deleted file (its file name when it has none).
    pub title: String,
    /// The path the file had.
    pub path: String,
    /// The persistent id from the deleted file's front matter; null when it had none.
    pub id: Option<Uuid>,
    /// The time of the deleting commit.
    pub deleted_at: DateTime<Utc>,
    /// The `Created-by` trailer of the deleting commit (the web user); null for commits made
    /// elsewhere.
    pub deleted_by: Option<String>,
    /// The `Recipe-Server-Op-Type` trailer of the deleting commit (`delete`, ...), or null.
    pub op_type: Option<String>,
    /// The deleting commit (full sha). With `path` it names the entry.
    pub commit: String,
    /// The first line of the deleting commit's message.
    pub subject: String,
    /// Tags of the deleted file.
    pub tags: Vec<String>,
    /// How many pictures the deleted file references.
    pub picture_count: usize,
    /// `<commit>:<path>`: the `before` that continues the list after this entry.
    pub cursor: String,
}

/// `GET /api/admin/deleted`.
#[derive(Debug, Clone, Serialize)]
pub struct DeletedList {
    /// Newest deletion first; the deletions of one commit in the order git lists them.
    pub recipes: Vec<DeletedRecipe>,
    /// True when there are more: ask again with `before` = `next_before`.
    pub has_more: bool,
    /// The `cursor` of the last entry, when `has_more`.
    pub next_before: Option<String>,
}

/// Query of `GET /api/admin/deleted/preview`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct DeletedPreviewQuery {
    /// The deleting commit (full or abbreviated hex).
    pub commit: String,
    /// The path of the deleted file.
    pub path: String,
}

/// `GET /api/admin/deleted/preview`: the deleted recipe as it was just before the deleting
/// commit (in that commit's first parent), in the shape of `GET /api/recipes/{id}/history/{commit}`.
/// `id` is the file's persistent id, else its path-derived id (`id_source`); `id_status` is
/// `deleted`; `created_at` and `updated_at` are the time of the parent commit. Pictures carry
/// `available` (false: not in the repository any more).
#[derive(Debug, Clone, Serialize)]
pub struct DeletedRecipePreview {
    #[serde(flatten)]
    pub detail: RecipeDetail,
    /// Blob sha of the deleted file (the same as `blob_sha`).
    pub revision: String,
    /// The list entry of this deletion (also when it would not be listed any more, for
    /// example because the path was used again).
    pub deleted: DeletedRecipe,
}

/// Body of `POST /api/admin/deleted/restore`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct UndeleteRequest {
    /// The deleting commit (full or abbreviated hex), from the list.
    pub commit: String,
    /// The path of the deleted file, from the list.
    pub path: String,
    /// Restore the file at this path instead (a repository path ending in `.cook`), for when
    /// its old path is taken (409 `path_taken`).
    #[serde(default)]
    pub new_path: Option<String>,
    /// When pictures the deleted recipe references exist neither in the repository nor in
    /// the commit before the deletion: true removes those references from the restored text;
    /// false (the default) refuses with 422 `missing_pictures`.
    #[serde(default)]
    pub drop_missing_pictures: bool,
}

/// `POST /api/admin/deleted/restore`: the write result plus what the restore did.
#[derive(Debug, Clone, Serialize)]
pub struct UndeleteResult {
    #[serde(flatten)]
    pub result: MutationResult,
    /// The commit that deleted the recipe (full sha).
    pub restored_from: String,
    /// The path the recipe had when it was deleted (`path` is where it is now).
    pub deleted_path: String,
    /// True when the recipe kept its old persistent id, false when it got a new one (another
    /// recipe has the old id, or the file had none); null on a replay.
    pub id_kept: Option<bool>,
    /// Picture files brought back in the same commit (with thumbnails).
    pub restored_pictures: Vec<String>,
    /// Picture references removed from the text (`drop_missing_pictures`).
    pub dropped_pictures: Vec<String>,
}

/// Query string of `DELETE /api/recipes/{id}` and the tag/category assignment endpoints.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct RevisionQuery {
    pub expected_revision: Option<String>,
}

// ----- inputs ---------------------------------------------------------------

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ListQuery {
    /// Full-text search over title, description, ingredients, tags and steps: a word of the
    /// collection matches as a whole word, any other word as a word prefix, `word*` always as a
    /// prefix; `"phrases"`, `-word`, `or`. At most 256 characters, 32 terms (words and phrases)
    /// and 8 alternatives; a longer search is refused (400), not cut short.
    pub q: Option<String>,
    /// Only recipes with this tag.
    pub tag: Option<String>,
    /// Only recipes that have ALL of these tags: a comma-separated list (tag names cannot
    /// contain commas), case-insensitive. Combines with `tag`.
    pub tags: Option<String>,
    /// Only recipes in this category.
    pub category: Option<String>,
    /// Only recipes that use this ingredient (exact name, case-insensitive).
    pub ingredient: Option<String>,
    /// `true`: only variations (recipes whose front matter key `adapted_from` names another
    /// recipe, also one that no longer exists); `false`: only recipes that are not variations.
    /// Absent: both.
    pub variation: Option<bool>,
    /// Only the variations of this recipe: its id, path or slug (an id also works when that
    /// recipe no longer exists).
    pub adapted_from: Option<String>,
    /// Page size (default 50, max 200).
    pub limit: Option<i64>,
    /// Page offset (default 0).
    pub offset: Option<i64>,
}

impl ListQuery {
    /// Every tag the recipes must carry: `tag` plus the comma-separated `tags`, as lowercase
    /// names without duplicates (the index compares tag names without regard to case).
    pub fn tag_filters(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        let listed = self.tags.as_deref().unwrap_or_default().split(',');
        for t in self.tag.as_deref().into_iter().chain(listed) {
            let t = t.trim().to_lowercase();
            if !t.is_empty() && !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }
}

/// One step of a structured recipe: either Cooklang markup text or explicit segments.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum StepInput {
    /// Cooklang markup, e.g. "Boil @pasta{200%g} for ~{10%minutes}."
    Text(String),
    Full {
        /// Cooklang markup for the step (parsed into segments).
        text: Option<String>,
        /// Explicit ordered segments (alternative to `text`).
        segments: Option<Vec<Segment>>,
        /// Starts a new section with this heading before the step.
        section: Option<String>,
    },
}

/// `Some(None)` for an explicit `null`, `None` (via `default`) when the key is absent.
fn double_option<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

/// Create/replace a recipe. Provide either `cook` (a complete .cook file) or the structured fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RecipeInput {
    /// Complete .cook file text. When given, the structured fields are ignored.
    pub cook: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub servings: Option<i32>,
    pub prep_minutes: Option<i32>,
    pub cook_minutes: Option<i32>,
    /// The original recipe: preferably the http(s) link to it, else a book or magazine title.
    pub source: Option<String>,
    /// Who the recipe is credited to (person and/or site or book), written as front matter
    /// `author:`. On an update, omitted keeps the file's value; an empty string removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    /// Extra metadata keys written to the front matter.
    #[serde(default)]
    pub metadata: Map<String, Value>,
    /// Steps in order; ingredients, cookware and timers are inline Cooklang tokens inside the step text.
    #[serde(default)]
    pub steps: Vec<StepInput>,
    /// The step body as a single Cooklang text (sections, notes and steps). Used by the web editor.
    /// Ignored when `cook` is set. Preferred over `steps` when both are present.
    pub body: Option<String>,
    /// File name stem for new recipes (default: slug of the title).
    pub slug: Option<String>,
    /// Main picture: a picture path from a picture upload (`images/ab/<sha256>.jpg`).
    /// Absent: keep the file's value; `null`: remove the `image` key. Ignored when `cook`
    /// is set (the references are in the text).
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "double_option")]
    #[schemars(with = "Option<String>")]
    pub image: Option<Option<String>>,
    /// Gallery picture paths in display order (without the main picture). Absent: keep the
    /// file's value; `[]`: remove the `images` key. Ignored when `cook` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<String>>,
    /// Original pictures (front matter `source_images`): the photographed recipe card or
    /// cookbook page, as picture paths in display order. Not the main picture and not the
    /// gallery; a path may also be used there. Absent: keep the file's value; `[]`: remove
    /// the `source_images` key. Ignored when `cook` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_images: Option<Vec<String>>,
    /// Not part of the request: set by the server for structured updates from API and MCP
    /// clients, so an omitted `servings`, `prep_minutes`, `cook_minutes` or `source` keeps
    /// the file's value instead of clearing it (the web form always sends every field).
    #[serde(skip)]
    #[schemars(skip)]
    pub partial: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct PreviewRequest {
    /// When editing, the current recipe id/slug/path so its own file is not reported as a collision.
    pub id: Option<String>,
    #[serde(flatten)]
    pub recipe: RecipeInput,
}

/// An advisory finding about a recipe (docs/RECIPE_WARNINGS.md): never blocks a save.
/// Reported by the live preview (`RecipePreview.warnings`) and by create and update
/// (`MutationResult.warnings`).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RecipeWarning {
    /// Stable machine-readable kind, e.g. `cookware_multiword`, `duplicate_title`.
    pub code: String,
    /// One sentence for a person: what is wrong and how to fix it.
    pub message: String,
    /// 1-based line and column in the full `.cook` text, when the finding has a place.
    pub line: Option<usize>,
    pub column: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PreviewError {
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RecipePreview {
    /// True when the source parses without errors (lint warnings may still be present).
    pub ok: bool,
    /// Assembled `.cook` text that would be written on save.
    pub source: String,
    /// Planned repo path, e.g. `garlic-pasta.cook`.
    pub path: String,
    pub slug: String,
    /// True when that path already exists in the index (and is not the recipe being edited).
    pub exists: bool,
    /// 1-based line number of the first body line in `source` (after the front matter).
    pub body_line_offset: usize,
    pub title: Option<String>,
    pub servings: Option<i32>,
    pub servings_text: Option<String>,
    pub prep_minutes: Option<i32>,
    pub cook_minutes: Option<i32>,
    pub total_minutes: Option<i32>,
    pub source_name: Option<String>,
    /// Front matter `author` (only that key).
    pub author: Option<String>,
    pub tags: Vec<String>,
    pub categories: Vec<String>,
    pub sections: Vec<Section>,
    pub steps: Vec<StepView>,
    /// As in the recipe detail, references to other recipes resolved against the index.
    pub ingredients: Vec<IngredientView>,
    pub cookware: Vec<CookwareRef>,
    pub timers: Vec<TimerRef>,
    /// Main picture, gallery and external values, as in the recipe detail (pending
    /// uploads resolve).
    pub image: Option<crate::images::ImageRef>,
    pub images: Vec<crate::images::ImageRef>,
    pub external_images: Vec<String>,
    /// Original pictures (front matter `source_images`), as in the recipe detail.
    pub source_images: Vec<crate::images::ImageRef>,
    pub errors: Vec<PreviewError>,
    /// Advisory findings (never make `ok` false; docs/RECIPE_WARNINGS.md).
    pub warnings: Vec<RecipeWarning>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginRequest {
    pub uid: String,
    pub password: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ImportFile {
    /// File name or relative path, e.g. "garlic-pasta.cook" (".cook" is appended if missing).
    pub name: String,
    /// Full .cook text.
    pub content: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ImportRequest {
    pub files: Vec<ImportFile>,
    #[serde(flatten)]
    pub bulk: BulkParams,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct ImportDirRequest {
    /// Absolute directory on the server (must be inside one of the allowed import roots).
    pub path: String,
    #[serde(flatten)]
    pub bulk: BulkParams,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportFileResult {
    pub name: String,
    pub path: Option<String>,
    /// created | unchanged | duplicate | conflict | error | skipped
    pub status: String,
    pub id: Option<Uuid>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportReport {
    pub created: usize,
    /// Always 0: an import never overwrites an existing recipe (see `conflicts`).
    pub updated: usize,
    pub unchanged: usize,
    pub duplicates: usize,
    pub errors: usize,
    /// Files skipped because a different recipe already exists at their path.
    pub conflicts: usize,
    pub commit: Option<String>,
    /// The operation id (client idempotency key or server generated).
    pub operation_id: Option<String>,
    /// `saved_indexed` or `saved_index_pending` when a commit was made.
    pub outcome: Option<Outcome>,
    pub files: Vec<ImportFileResult>,
    /// False when nothing was committed.
    pub changed: bool,
    /// True when this response replays an import that had already completed.
    pub replayed: bool,
    pub indexed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExportFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TagInfo {
    pub name: String,
    pub kind: String,
    pub recipes: i64,
    /// Defined in the definitions file (or, before the file exists, a database-only
    /// definition awaiting `export-taxonomy`). `false` means an ad-hoc label: it exists only
    /// because recipes use it.
    pub defined: bool,
    /// The tag group this tag is a member of (`null`: none; always `null` for categories).
    pub group: Option<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TagCreate {
    pub name: String,
    /// Recipes (ids or slugs) to assign the new tag to. Without any, the tag is only registered in the DB.
    #[serde(default)]
    pub recipes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TagRename {
    pub new_name: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TagMerge {
    pub sources: Vec<String>,
    pub target: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TagAssign {
    pub name: String,
    /// Optional: the recipe's `blob_sha`; when given the change is refused if the file changed.
    #[serde(default)]
    pub expected_revision: Option<String>,
}

/// Body of `POST /api/recipes/{id}/notes`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoteAdd {
    /// The note, plain text (at most 500 characters once line breaks are collapsed).
    pub text: String,
    /// Optional: the writer's local date (`YYYY-MM-DD`), shown in the note. Used when it is
    /// within a day of the server's date; the server's (UTC) date otherwise.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub date: Option<chrono::NaiveDate>,
    /// Optional: the recipe's `blob_sha`; when given the note is refused if the file changed.
    #[serde(default)]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IngredientInfo {
    pub name: String,
    /// Number of occurrences across all recipes.
    pub uses: i64,
    /// Number of recipes using it.
    pub recipes: i64,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct IngredientListQuery {
    /// Substring filter on the ingredient name.
    pub q: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct IngredientRename {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct IngredientMerge {
    pub sources: Vec<String>,
    pub target: String,
}

/// Body of `POST /api/recipes/{id}/normalize-id` and `POST /api/recipes/{id}/new-id`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct IdWriteRequest {
    /// Optional: the recipe's `blob_sha`; when given the change is refused if the file changed.
    #[serde(default)]
    pub expected_revision: Option<String>,
    /// A file that keeps its metadata only in `>>` lines cannot hold an id until those lines
    /// are moved into YAML front matter. Set this to do that move as part of the change
    /// (it rewrites every `>>` metadata line); otherwise such a file is refused.
    #[serde(default)]
    pub convert_meta_lines: bool,
}

/// Body of `POST /api/admin/assign-ids` (the one-time migration to persistent ids).
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct AssignIdsRequest {
    /// List what would change (every path, its current id, the id that would be written, and
    /// every file that would be skipped and why) without writing anything.
    #[serde(default)]
    pub dry_run: bool,
    /// Also convert `>>`-only files (see [`IdWriteRequest::convert_meta_lines`]); by default
    /// they are skipped, so the migration changes nothing but the id line of each file.
    #[serde(default)]
    pub convert_meta_lines: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct SyncRequest {
    /// Re-parse every file instead of only files changed since the last indexed commit.
    #[serde(default)]
    pub full: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct SyncReport {
    pub full: bool,
    pub old_head: Option<String>,
    pub new_head: String,
    pub added: usize,
    pub updated: usize,
    pub deleted: usize,
    pub unchanged: usize,
    /// Files that could not be indexed (recorded as diagnostics; they do not fail the sync).
    pub failed: usize,
    /// Why a full reconciliation was done, when it was not requested.
    pub full_reason: Option<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EditReport {
    pub changed_recipes: usize,
    pub commit: Option<String>,
    /// Recipe paths changed (the definitions file is reported in `definitions_changed`).
    pub paths: Vec<String>,
    /// The operation id (client idempotency key or server generated).
    pub operation_id: Option<String>,
    /// `saved_indexed` or `saved_index_pending` when a commit was made.
    pub outcome: Option<Outcome>,
    /// Operation type (`tag_rename`, `ingredient_merge`, ...).
    pub op_type: String,
    /// False when the operation changed nothing (no commit).
    pub changed: bool,
    /// True when this response replays an operation that had already completed.
    pub replayed: bool,
    /// The index includes the commit.
    pub indexed: bool,
    /// Every file changed, with the number of occurrences changed in it.
    pub changes: Vec<PathChange>,
    /// The definitions file (`recipe-taxonomy.json`) was changed by this operation.
    pub definitions_changed: bool,
}

/// One file changed by a multi-file operation.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PathChange {
    pub path: String,
    /// Occurrences changed in this file (tag/category values, ingredient tokens; 1 for a
    /// created file or a definitions change).
    pub occurrences: usize,
    pub summary: String,
}

// ----- removing several recipes ------------------------------------------------------------------

/// `POST /api/remove`, `recipes_delete_many`: remove these recipes in one commit.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct RecipesRemove {
    /// The recipes to remove: each a recipe id (uuid), slug or repository path. A reference
    /// that names no recipe is reported as an error for that item and changes nothing.
    pub recipes: Vec<String>,
}

/// One reference of a remove request: the recipe it named, or why it names none.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RemoveItem {
    /// The reference as sent.
    pub reference: String,
    /// `remove`, or `error` (the reference names no recipe, or more than one).
    pub status: String,
    pub path: Option<String>,
    pub id: Option<Uuid>,
    pub title: Option<String>,
    pub error: Option<String>,
}

/// A recipe that stays and points at one that goes. Warnings do not stop the removal.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RemoveWarning {
    /// `reference` (the recipe uses the removed one as an ingredient, `@./x{}`) or
    /// `variation` (the recipe is a variation of the removed one, `adapted_from`).
    pub kind: String,
    /// The recipe that stays.
    pub path: String,
    pub title: String,
    /// The recipe that goes.
    pub target_path: String,
    pub target_title: String,
}

/// What a remove would do (`detail` of its preview) or did.
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
pub struct RemoveDetail {
    /// One item per distinct reference, in request order.
    pub recipes: Vec<RemoveItem>,
    /// Picture files (and thumbnails) that no remaining recipe uses, removed in the same commit.
    pub pictures: Vec<String>,
    pub warnings: Vec<RemoveWarning>,
    /// Set when the pictures could not be checked, so none is removed (`gc-images` can do it later).
    pub pictures_kept_reason: Option<String>,
}

/// The answer of an executed remove.
#[derive(Debug, Clone, Serialize)]
pub struct RemoveReport {
    pub op_type: String,
    pub operation_id: Option<String>,
    pub commit: Option<String>,
    /// `saved_indexed` or `saved_index_pending` when a commit was made.
    pub outcome: Option<Outcome>,
    /// False when nothing was removed (no commit).
    pub changed: bool,
    pub replayed: bool,
    pub indexed: bool,
    /// Recipes removed.
    pub removed: usize,
    #[serde(flatten)]
    pub detail: RemoveDetail,
}

// ----- multi-file operations: preview and execution -------------------------------------------

/// Preview and precondition fields every multi-file operation accepts (HTTP: JSON body
/// fields, or query parameters for DELETE and multipart uploads; MCP: tool arguments).
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct BulkParams {
    /// Compute and return the set of files the operation would change, without changing
    /// anything. The response carries `preview_token` to send back when executing.
    #[serde(default)]
    pub preview: bool,
    /// The `preview_token` of a preview of this same request. Executing with it applies the
    /// operation only if the repository still yields exactly the previewed set (same files,
    /// same revisions); otherwise 409 and nothing is applied. Required to execute, unless the
    /// server is set not to require revisions.
    #[serde(default)]
    pub preview_token: Option<String>,
    /// Only for operations that change nothing but the definitions file (creating an
    /// empty tag or category, `POST /api/taxonomy/export`): the definitions file revision from the
    /// list response (`definitions.revision`; `0000000000000000000000000000000000000000` when the file does not
    /// exist). Accepted instead of a preview token.
    #[serde(default)]
    pub expected_revision: Option<String>,
}

/// Options of one multi-file operation call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BulkOptions {
    pub preview: bool,
    pub preview_token: Option<String>,
    pub expected_revision: Option<String>,
    pub idempotency_key: Option<String>,
    /// Trusted in-process callers (CLI, library): apply to the latest state without a
    /// preview, even when `REQUIRE_REVISION` is on. Transports never set it.
    pub latest: bool,
}

impl BulkOptions {
    pub fn from_params(p: &BulkParams, idempotency_key: Option<String>) -> Self {
        Self { preview: p.preview, preview_token: p.preview_token.clone(), expected_revision: p.expected_revision.clone(), idempotency_key, latest: false }
    }

    pub fn latest() -> Self {
        Self { latest: true, ..Default::default() }
    }
}

/// One file in a preview's target set.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BulkTarget {
    pub path: String,
    /// Recipe id (`null` for the definitions file).
    pub id: Option<Uuid>,
    /// Git blob sha of the file at the preview commit (`null` for a file an import creates).
    pub revision: Option<String>,
    /// `modify`, `create` (import) or `definitions`.
    pub action: String,
    pub occurrences: usize,
    pub summary: String,
}

/// What a multi-file operation would change (`preview: true`).
#[derive(Debug, Clone, Serialize)]
pub struct BulkPreview {
    /// Always true.
    pub preview: bool,
    pub op_type: String,
    /// The repository commit (fetched remote head) the preview was computed from.
    pub commit: String,
    /// Send this back as `preview_token` to execute exactly this preview.
    pub preview_token: String,
    /// Every file that would change, sorted by path.
    pub targets: Vec<BulkTarget>,
    pub changed_recipes: usize,
    pub definitions_changed: bool,
    /// Imports: the per-file report the execution would give.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<ImportFileResult>>,
    /// Operation-specific detail (e.g. the database-only definitions `taxonomy_export` moves).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<serde_json::Value>,
}

/// Response of a multi-file operation endpoint: a preview, or the execution report.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum BulkResponse<T> {
    Preview(BulkPreview),
    Done(T),
}

impl<T> BulkResponse<T> {
    /// The execution report, or `None` for a preview.
    pub fn done(self) -> Option<T> {
        match self {
            BulkResponse::Done(t) => Some(t),
            BulkResponse::Preview(_) => None,
        }
    }
}

/// `GET /api/tags`, `GET /api/categories`, `labels_list`.
#[derive(Debug, Clone, Serialize)]
pub struct TagListing {
    pub items: Vec<TagInfo>,
    /// The tag groups in the definitions file's order, each with its member tags in file
    /// order (display names). Empty for categories and while no group is defined.
    pub groups: Vec<crate::taxonomy::TagGroup>,
    pub definitions: DefinitionsInfo,
    /// Informational: ad-hoc labels (used by recipes, not defined) and definitions-file problems.
    pub diagnostics: Vec<String>,
}

/// State of the definitions file as of the indexed commit.
#[derive(Debug, Clone, Serialize)]
pub struct DefinitionsInfo {
    pub path: String,
    /// Blob sha of the file at the indexed commit, or `0000000000000000000000000000000000000000` when it does not
    /// exist. Send it as `expected_revision` when creating an empty tag or category.
    pub revision: String,
    pub exists: bool,
    pub valid: bool,
    /// The file is invalid and the definitions shown are the last valid ones.
    pub stale: bool,
    pub error: Option<String>,
    /// `file` (the definitions are the file) or `legacy` (database-only definitions from
    /// before the file are still in use; run `export-taxonomy`).
    pub source: String,
}

/// Body of `PUT /api/tag-groups` (`tag_groups_set`): the complete new group list.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct TagGroupsSet {
    /// Every group, in menu order; groups left out are removed. `[]` removes all groups.
    pub groups: Vec<crate::taxonomy::TagGroup>,
}

/// One option of a filter menu with the number of recipes choosing it would give.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FacetCount {
    pub name: String,
    pub recipes: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct FacetGroup {
    pub name: String,
    pub tags: Vec<FacetCount>,
}

/// `GET /api/facets` (no MCP tool): the counts behind the Home screen's filter menus.
#[derive(Debug, Clone, Serialize)]
pub struct Facets {
    /// Recipes matching every filter (the `total` of the recipe list for the same query).
    pub total: i64,
    /// Every category, counted with the `category` filter ignored.
    pub categories: Vec<FacetCount>,
    /// Every tag group in file order, each member counted with that group's own selected
    /// tags ignored.
    pub groups: Vec<FacetGroup>,
    /// Every tag that is in no group, by name (the "Other tags" menu), each counted with the
    /// selected tags that are in no group ignored. Without groups this is every tag.
    pub other: Vec<FacetCount>,
}

/// Result of `POST /api/taxonomy/export` and `simmer export-taxonomy`.
#[derive(Debug, Clone, Serialize)]
pub struct TaxonomyExportReport {
    /// The database-only definitions that were exported, as (kind, name).
    pub exported: Vec<TaxonomyEntry>,
    pub edit: EditReport,
    /// Rebuilt taxonomy compared with the original (after indexing the commit).
    pub comparison: TaxonomyComparison,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct TaxonomyEntry {
    pub kind: String,
    pub name: String,
    pub recipes: i64,
    pub defined: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaxonomyComparison {
    /// True when the taxonomy after the export equals the one before (same names, kinds,
    /// recipe counts and defined flags).
    pub identical: bool,
    /// False when the index had not caught up, so the comparison could not be made yet.
    pub compared: bool,
    pub missing: Vec<TaxonomyEntry>,
    pub added: Vec<TaxonomyEntry>,
    pub message: String,
}


#[derive(Debug, Clone, Default, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScaleMode {
    #[default]
    Linear,
    Ai,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ScaleRequest {
    /// `linear` multiplies every scalable quantity by one factor. `ai` asks the LLM to adjust, then validates.
    #[serde(default)]
    pub mode: ScaleMode,
    /// Ingredient name to scale to (matched case-insensitively). Must match exactly one occurrence
    /// with a scalable quantity unless `occurrence` is given; otherwise the request is rejected with
    /// a 400 that lists the candidate occurrences. Part of the ingredient target (with `quantity`).
    #[serde(default)]
    pub ingredient: String,
    /// Recipe-wide ingredient occurrence (the `index` of the ingredient in the recipe, 0-based)
    /// to use as the anchor. Takes precedence over `ingredient`; if both are given they must agree.
    #[serde(default)]
    pub occurrence: Option<usize>,
    /// Amount the cook has of the anchor ingredient, e.g. `"3"` or `"400 g"` (ingredient target).
    #[serde(default)]
    pub quantity: String,
    /// Unit if it was not included in `quantity`. Defaults to the anchor's unit.
    #[serde(default)]
    pub unit: Option<String>,
    /// Factor target: multiply the recipe by this number (finite, 0.05 to 20).
    #[serde(default)]
    pub factor: Option<f64>,
    /// Servings target: the number of servings wanted. The factor is this divided by the recipe's
    /// numeric servings (400 when the recipe has none).
    #[serde(default)]
    pub servings: Option<f64>,
    /// `ai` mode only, at most 500 characters: notes from the cook ("I have 3 eggs and one 9x13
    /// pan"). An amount of an ingredient of the recipe (`<number> [unit] <name>`, the name matching
    /// exactly one scalable occurrence) caps the factor at have/original; the whole text goes to the
    /// model as context for step notes and practical amounts only.
    #[serde(default)]
    pub constraints: Option<String>,
    /// Show the result by weight, after scaling: `off` (the default), `dry` (volumes of
    /// ingredients that are not liquids become grams; liquids stay volumes, shown in ml) or `all`
    /// (liquids are weighed too). oz, lb and kg always become grams exactly. Counts, unknown
    /// units, fixed `=` quantities, quantities without a number and volumes below one tablespoon
    /// stay as written. Works with every target and both modes; without a target it converts the
    /// recipe as it is (factor 1). Volume-to-weight figures are estimates from a built-in table
    /// of densities (and the server's cache of earlier lookups).
    #[serde(default)]
    pub weights: WeightMode,
    /// With `weights` `dry` or `all`: ask the AI model about ingredients that neither the
    /// built-in table nor the cache knows (one call for the recipe; the model only identifies
    /// the ingredient, the server checks the answer and does the arithmetic). Needs the access
    /// group `ai` and smart scaling switched on, like `mode: ai`. Without it, unknown ingredients
    /// are left as written and `weights.lookup_count` says how many could be looked up.
    #[serde(default)]
    pub lookup: bool,
    /// With `weights` `dry` or `all`: weigh small amounts too. Volumes below one tablespoon
    /// (teaspoons, 1/8 and 1/16 tsp) become grams, except a pinch or a dash and, in `dry` mode,
    /// a liquid (it stays a spoon); masses below 1 g are converted too; grams below 10 are
    /// shown to two significant figures (0.36 g, 1.5 g, 9.2 g) instead of whole grams.
    #[serde(default)]
    pub small_amounts: bool,
}

/// `weights` of a scale request.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WeightMode {
    /// Amounts as written (scaled).
    #[default]
    Off,
    /// Ingredients that are not liquids by weight; liquids in ml.
    Dry,
    /// Everything by weight.
    All,
}

/// Where the density of a converted amount came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DensitySource {
    /// The built-in table.
    Table,
    /// The server's cache of model answers and administrators' entries.
    Cache,
    /// A mass unit converted to grams (no density, not an estimate).
    Exact,
}

/// Why an amount was not converted to grams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WeightReason {
    /// The table and the cache do not know the ingredient.
    UnknownIngredient,
    /// The cache says it is not sensibly weighed by volume, or it is a reference to another recipe.
    NotWeighed,
    /// A volume below one tablespoon after scaling, or a mass below one gram.
    SmallAmount,
    /// A count or no unit (`2 eggs`, `3 cloves`).
    Count,
    /// A unit the converter does not know (`1 can`, `1 bunch`).
    UnknownUnit,
    /// A fixed `=` quantity.
    Fixed,
    /// No number to convert.
    NoQuantity,
    /// Already in grams, or in kilograms from 1 kg (shown as written).
    Grams,
    /// A liquid in `dry` mode: kept as a volume, shown in ml (to 5 ml), or in litres from 1000 ml
    /// (two decimals); ml and litres as written.
    LiquidKept,
    /// The weight of a cup depends on the brand (plain "kosher salt": Diamond Crystal weighs
    /// about 60% of Morton): kept as written, with the weight in each brand in `by_brand`.
    DependsOnBrand,
}

/// The weight of a row in one brand (`by_brand` of [`WeightInfo`]), as an estimate would show it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BrandWeight {
    /// "Diamond Crystal", "Morton".
    pub brand: String,
    pub quantity: String,
    /// `g` (or `kg` from 1000 g).
    pub unit: String,
}

/// What weight conversion did with one row of a scale result.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WeightInfo {
    /// Set when the amount is now a weight (grams, or kilograms from 1000 g): `table`, `cache` or `exact`.
    pub source: Option<DensitySource>,
    /// True for a volume converted with a density (an estimate); false for exact conversions.
    pub estimate: bool,
    /// The density used, in g/ml (estimates only).
    pub density: Option<f64>,
    /// The table entry the name matched (from the table, or a cached answer that named one).
    pub entry: Option<String>,
    /// Set when the amount was not converted to grams.
    pub reason: Option<WeightReason>,
    /// The scaled amount this row had before conversion, when the shown amount changed
    /// (grams, or ml for a liquid kept as a volume).
    pub from_quantity: Option<String>,
    pub from_unit: Option<String>,
    /// With reason `depends_on_brand`: the amount as written weighed in each brand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_brand: Option<Vec<BrandWeight>>,
}

/// The weight conversion of a whole scale result (`weights` other than `off`).
#[derive(Debug, Clone, Serialize)]
pub struct WeightSummary {
    pub mode: WeightMode,
    /// The request's `small_amounts`: amounts below a tablespoon were weighed too.
    pub small_amounts: bool,
    /// Rows now in grams (estimates and exact conversions).
    pub converted: usize,
    /// Of those, the estimates.
    pub estimated: usize,
    /// Ingredients left as written because nothing is known about them (names as written,
    /// one per ingredient).
    pub unknown: Vec<String>,
    /// How many of them a lookup (`lookup: true`) could ask the model about.
    pub lookup_count: usize,
    /// How many names this request asked the model about (0 without `lookup`).
    pub looked_up: usize,
    /// The model asked, when one was.
    pub model: Option<String>,
    /// Set when any amount is an estimate.
    pub disclaimer: Option<String>,
}

/// An amount in the cook's constraints that matched one ingredient occurrence.
#[derive(Debug, Clone, Serialize)]
pub struct ConstraintHit {
    /// Occurrence id (the ingredient's recipe-wide `index`).
    pub index: usize,
    pub name: String,
    /// The amount the cook has, as a number.
    pub have: f64,
    /// Its unit (the occurrence's unit when the text named none).
    pub have_unit: Option<String>,
    /// The factor this amount allows: have / original after unit conversion.
    pub factor: f64,
    /// True when this amount set the effective factor (it is below the target's factor).
    pub limiting: bool,
}

/// What a scale request asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleTargetKind {
    Factor,
    Servings,
    Ingredient,
}

/// The target of a scale request, resolved to numbers.
#[derive(Debug, Clone, Serialize)]
pub struct ScaleTarget {
    /// `factor`, `servings` or `ingredient`.
    pub kind: ScaleTargetKind,
    /// The linear factor the target asks for.
    pub factor: f64,
    /// Servings wanted (servings target only).
    pub servings: Option<f64>,
    /// The recipe's numeric servings (servings target only).
    pub original_servings: Option<f64>,
    /// Anchor occurrence (ingredient target only).
    pub occurrence: Option<usize>,
    /// Amount the cook has of the anchor, as sent (ingredient target only).
    pub have: Option<String>,
    pub have_unit: Option<String>,
}

/// Where a result row's factor came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FactorSource {
    /// Plain linear factor (linear mode).
    Linear,
    /// Rule-based culinary default (a heuristic), no model involved.
    Rule,
    /// Model value that passed server-side validation.
    Model,
    /// The model value was missing or rejected; the rule-based default (a heuristic) was used.
    Fallback,
    /// Fixed `=` quantity; never scaled.
    Fixed,
    /// No numeric quantity, so there is nothing to scale.
    Unscaled,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScaledIngredient {
    /// Recipe-wide occurrence id (0-based). Use it as `occurrence` in a scale request.
    pub index: usize,
    pub name: String,
    pub original_quantity: Option<String>,
    pub original_unit: Option<String>,
    pub scaled_quantity: Option<String>,
    pub scaled_unit: Option<String>,
    pub fixed: bool,
    pub factor: f64,
    /// `linear`, `rule`, `model`, `fallback`, `fixed` or `unscaled`.
    pub source: FactorSource,
    /// True when the factor is a rule-of-thumb culinary heuristic (`rule` or `fallback`).
    pub heuristic: bool,
    /// True when a model value was expected but missing or rejected (same as `source == fallback`).
    pub fallback: bool,
    pub note: Option<String>,
    /// What weight conversion did with this row (`weights` other than `off`; null otherwise).
    /// When the amount was converted, `scaled_quantity` and `scaled_unit` hold the new amount.
    pub weight: Option<WeightInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScaleResult {
    /// `linear`, `rules` (rule-based defaults, no LLM) or `ai`.
    pub mode: String,
    /// The linear factor every row starts from (have/anchor, the factor asked for, or wanted/original servings).
    pub factor: f64,
    /// What was asked for, resolved to numbers.
    pub target: ScaleTarget,
    /// Anchor ingredient name (ingredient target; null otherwise).
    pub anchor: Option<String>,
    /// Occurrence id of the anchor ingredient (ingredient target; null otherwise).
    pub anchor_occurrence: Option<usize>,
    pub anchor_quantity: Option<String>,
    pub anchor_unit: Option<String>,
    /// Amount the cook has of the anchor (ingredient target; null otherwise).
    pub have: Option<String>,
    pub have_unit: Option<String>,
    /// The recipe's numeric servings, when it has them.
    pub servings: Option<f64>,
    /// `servings` times `factor`, when the recipe has numeric servings.
    pub scaled_servings: Option<f64>,
    /// The factor used: the target's factor, lowered by the cook's constraints (`ai` mode). The same
    /// number as `factor`.
    pub effective_factor: f64,
    /// Amounts in `constraints` that matched an ingredient (empty without constraints).
    pub constraints_applied: Vec<ConstraintHit>,
    /// Model advice keyed by 1-based step number (`ai` mode; empty otherwise). Advisory text only.
    pub step_notes: BTreeMap<String, String>,
    /// A practical way to measure a scaled amount, keyed by occurrence id (`ai` mode; empty otherwise).
    pub practical: BTreeMap<String, String>,
    /// The scaled wording of a worded yield, suggested by the model (`ai` mode; null otherwise).
    pub yield_text: Option<String>,
    pub ingredients: Vec<ScaledIngredient>,
    pub sections: Vec<Section>,
    pub steps: Vec<StepView>,
    /// Regenerated `.cook` text with scaled quantities (not committed).
    pub cook: String,
    /// Notes keyed by occurrence id (as a decimal string).
    pub notes: BTreeMap<String, String>,
    /// Names of the occurrences that fell back to the rule default (one entry per occurrence).
    pub fallbacks: Vec<String>,
    /// Occurrence ids that fell back to the rule default.
    pub fallback_occurrences: Vec<usize>,
    /// Set when any factor is a heuristic or model suggestion rather than plain arithmetic.
    pub disclaimer: Option<String>,
    pub title: Option<String>,
    /// The weight conversion (`weights` other than `off`; null otherwise).
    pub weights: Option<WeightSummary>,
    /// Only for `weights` other than `off` with no target (the recipe as it is): the recipe's
    /// file exactly as stored, with only the ingredient tokens whose amount the conversion
    /// changed rewritten in place (an estimate keeps the volume it replaced, as written in the
    /// file, in its note). This is the text to save to keep the weights; `cook` is rewritten in
    /// a standard form. Null with a target, with `weights` off, and when the file could not be
    /// edited that way without changing anything else.
    pub cook_as_written: Option<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct AskRequest {
    /// The question (length is capped; see `LLM_MAX_QUESTION_CHARS`).
    pub question: String,
    /// Previous turns, oldest first: `{role: "user"|"assistant", content: "..."}`. Other roles are
    /// rejected; the number of turns and their total size are capped (400 when exceeded).
    #[serde(default)]
    pub history: Vec<ChatTurn>,
    /// Only for the general Ask (`POST /api/ask`): the asker's own day, `YYYY-MM-DD`. With the
    /// meal plan on, AI on and `meal_plan_read`, the plan from the day before it to two weeks
    /// after it goes to the model (docs/MEAL_PLAN.md 14.6). Not sent: no plan; the server's own
    /// day is never used. Ignored by the Ask of one recipe.
    #[serde(default)]
    pub today: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ChatTurn {
    pub role: String,
    pub content: String,
}

/// `GET /api/ai/status`: the wait-time estimate of one AI task ([`crate::ai_timing`]).
#[derive(Debug, Clone, Serialize)]
pub struct AiStatus {
    pub task: String,
    /// The model the task would use now; `null` when none is set.
    pub model: Option<String>,
    /// `cold`, `warm` or `unknown` (no model, no endpoint, or no successful call yet).
    pub state: crate::ai_timing::State,
    /// The inference slot (or picture slot) is taken by another request.
    pub busy: bool,
    /// Successful calls remembered for this task and model.
    pub samples: usize,
    /// Median of the matching calls in seconds; `null` with fewer than three.
    pub typical_secs: Option<f64>,
    /// 90th percentile of the matching calls in seconds; `null` with fewer than three.
    pub upper_secs: Option<f64>,
    pub idle_cold_secs: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AskResponse {
    pub answer: String,
    pub model: String,
}

#[cfg(test)]
mod caller_tests {
    use super::Caller;

    #[test]
    fn an_oidc_name_becomes_the_principal_unchanged() {
        let c = Caller::oidc("3f0e9a52-1c1b-4d6e-9b7a-0c2d4e6f8a10").unwrap();
        assert_eq!(c.principal, "oidc:3f0e9a52-1c1b-4d6e-9b7a-0c2d4e6f8a10");
        assert_eq!(c.uid, None);
        // Case and inner single spaces are kept: they may tell two subjects apart.
        assert_eq!(Caller::oidc("Jane Doe").unwrap().principal, "oidc:Jane Doe");
        assert_ne!(Caller::oidc("jane").unwrap(), Caller::oidc("Jane").unwrap());
    }

    #[test]
    fn an_oidc_name_that_cleaning_would_change_is_refused() {
        for bad in ["", " ", " jane", "jane ", "jane  doe", "jane\tdoe", "jane\ndoe", "jane\u{7f}", "jane\u{2028}doe", "\u{0}"] {
            assert_eq!(Caller::oidc(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn an_oidc_principal_is_at_most_200_bytes_with_its_prefix() {
        let fits = "a".repeat(195);
        assert_eq!(Caller::oidc(&fits).unwrap().principal.len(), 200);
        assert_eq!(Caller::oidc(&"a".repeat(196)), None);
        // Counted in bytes, not characters.
        assert_eq!(Caller::oidc(&"é".repeat(98)), None);
        assert!(Caller::oidc(&"é".repeat(97)).is_some());
    }
}
