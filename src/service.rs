//! The service layer. Every REST handler and every MCP tool calls into [`AppService`];
//! there is no business logic anywhere else.
//!
//! Storage model: the `.cook` files in the Forgejo repo are canonical and Postgres is a
//! rebuildable projection. The write path (preconditions against Git, idempotent replay,
//! fast-forward push with re-check, outcome reporting) is in `service/write.rs`.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

use crate::ai_timing::Task;
use crate::config::Config;
use crate::cooklang::{self, Item, Recipe, Section, Segment};
use crate::db::{self, IndexOutcome};
use crate::error::{AppError, AppResult};
use crate::git::{safe_rel_path, Change, GitRepo, LockedRepo, TreeEntry};
use crate::taxonomy;
use crate::llm::LlmClient;
use crate::models::*;
use crate::scale;

mod backup;
mod backup_source;
mod import_urls;
pub mod samples;
mod bulk;
mod draft;
pub mod history;
pub mod deleted;
mod weights;
// shopping lists (docs/SHOPPING_LISTS.md, docs/SHOPPING_API.md)
pub mod shopping;
// the meal plan (docs/MEAL_PLAN.md)
pub mod meal_plan;
pub mod imagegen;
pub mod picture_jobs;
pub mod images;
pub mod blobs;
pub mod live;
pub(crate) mod ids;
pub use ids::{IDENTITY_GIT_CALLS, IDENTITY_MAX_GIT_CALLS, WINNER_MAX_PATHS};
mod write;
// advisory recipe warnings (docs/RECIPE_WARNINGS.md)
mod warnings;
mod label_check;
/// The one comparison key of a tag or category name (also used by draft suggestions).
pub(crate) use label_check::label_key;

/// The key the facet counts match a tag or category by: its lowercase name, which is what
/// the index stores (`lower(name)`, `name_key`) and what the recipe list's `tag`, `tags` and
/// `category` filters compare. Not [`label_key`]: that one also reads `-` and `_` as spaces,
/// which no stored name does, so "make-ahead" would never be found.
fn facet_key(name: &str) -> String {
    name.to_lowercase()
}
pub mod duplicates;
pub mod ref_check;
pub use backup_source::{CloneHooks, GitImports, GitSource, ImportSource, SourceRules, GIT_IMPORTS_BUSY, GIT_IMPORTS_PER_USER, GIT_IMPORTS_TOTAL, GIT_IMPORT_RUNNING, NO_ROOM_FOR_CLONE};
pub use import_urls::{UrlItem, UrlProgress};
pub use backup::{AccountsReport, ImportReport as BackupImportReport, ImportRequest as BackupImportRequest, ImportRights};
pub use bulk::rename_ingredient_tokens;
pub use write::{commit_text, normalize_revision, request_hash, validate_idempotency_key, OpRecord, OP_REPLAY_WINDOW_DAYS};

/// What callers see while the recipe repository's remote cannot be reached; git's own text is in
/// the server log ([`AppService::note_fetch`]).
pub(crate) const REMOTE_UNREACHABLE: &str = "cannot reach the recipe repository";

#[derive(Default)]
struct SyncMeta {
    last_sync_at: Option<DateTime<Utc>>,
    last_ok: Option<bool>,
    last_error: Option<String>,
    last_trigger: Option<String>,
    last_report: Option<SyncReport>,
    /// Set while the last fetch from the remote failed (the public text, [`REMOTE_UNREACHABLE`],
    /// and since when); cleared by the next successful fetch. The instance then serves the last
    /// fetched state.
    remote_error: Option<(String, DateTime<Utc>)>,
    /// git's text of the last failed fetch, for the log only: it names the remote's host, ssh
    /// user and paths, and `/ready` is open to everyone. Logged when it changes.
    remote_detail: Option<String>,
    /// What startup is doing, for `/ready` (`starting`, `fetching`, `indexing`,
    /// `indexing_local_clone`, `retrying`, `done`).
    startup_state: Option<String>,
    startup_attempts: u32,
    startup_next_retry_secs: Option<u64>,
}

/// The answer of a full sync asked for while one runs (409).
pub const FULL_SYNC_RUNNING: &str = "a full sync is already running; wait for it to finish (GET /api/sync/status shows when it is done)";
/// The answer of a webhook delivery that arrives while a webhook sync runs: it is not started
/// again, the running one is followed by one more.
pub const WEBHOOK_QUEUED: &str = "queued: a sync is running; one more follows it";

/// What keeps syncs from piling up, shared by every snapshot of the service:
///
/// * **One full sync at a time** (`POST /api/sync` with `full`, MCP `repo_sync`): a second one
///   is refused with 409 ([`FULL_SYNC_RUNNING`]) while one runs. The command line
///   (`simmer sync`) and the start-up sync do not take part.
/// * **Webhook deliveries coalesce**: at most one webhook sync runs and at most one more is
///   due. A delivery while one runs only marks "once more" and is answered at once
///   ([`WEBHOOK_QUEUED`]); any number of deliveries during one run give exactly one further run,
///   which fetches whatever was pushed meanwhile.
///
/// Every sync, of whatever kind, still waits for the repository lock to plan, so a webhook run,
/// a full sync, the sync button and the poll never index at the same moment.
#[derive(Default)]
pub struct SyncRuns {
    full: tokio::sync::Mutex<()>,
    webhook: Mutex<WebhookState>,
    /// Webhook syncs started since the process started (tests count them).
    webhook_runs: std::sync::atomic::AtomicUsize,
    webhook_idle: tokio::sync::Notify,
}

#[derive(Default)]
struct WebhookState {
    running: bool,
    again: bool,
}

impl SyncRuns {
    /// A delivery: `true` when the caller must start the runner, `false` when one runs (it
    /// now runs once more).
    fn webhook_wanted(&self) -> bool {
        let mut w = self.webhook.lock().unwrap_or_else(|e| e.into_inner());
        if w.running {
            w.again = true;
            false
        } else {
            w.running = true;
            true
        }
    }

    /// A run ended: `true` when one more is due (and is taken now), `false` when the runner stops.
    fn webhook_done(&self) -> bool {
        let mut w = self.webhook.lock().unwrap_or_else(|e| e.into_inner());
        if std::mem::take(&mut w.again) {
            return true;
        }
        w.running = false;
        self.webhook_idle.notify_waiters();
        false
    }
}

/// Ends the webhook runner's turn however its task ends (a panic included), so a later
/// delivery starts a new one.
struct WebhookTurn(Arc<SyncRuns>, bool);

impl Drop for WebhookTurn {
    fn drop(&mut self) {
        if !self.1 {
            let mut w = self.0.webhook.lock().unwrap_or_else(|e| e.into_inner());
            *w = WebhookState::default();
            self.0.webhook_idle.notify_waiters();
        }
    }
}

#[derive(Clone)]
pub struct AppService {
    pub pool: db::Pool,
    pub git: Arc<GitRepo>,
    pub cfg: Arc<Config>,
    meta: Arc<Mutex<SyncMeta>>,
    login_hits: Arc<Mutex<crate::fixed_window::FixedWindow>>,
    pub llm: Arc<LlmClient>,
    /// The picture-making AI model (`IMAGE_GEN_*`; off unless configured) and its slots.
    pub imagegen: Arc<crate::imagegen::ImageGenClient>,
    /// LDAP directory, session epochs and authorization cache (replaceable in tests).
    pub auth: Arc<crate::auth::AuthState>,
    /// Who this service value writes for (see [`AppService::as_caller`]).
    pub caller: Caller,
    /// Videos read for drafts recently (service/draft.rs).
    pub(crate) video_cache: Arc<draft::VideoCache>,
    /// The readers of batches of web addresses being imported (service/import_urls.rs).
    pub(crate) url_jobs: Arc<import_urls::UrlJobs>,
    /// The pictures being made by AI for `POST /api/images/generate`, and the finished ones
    /// not yet forgotten (service/picture_jobs.rs).
    pub picture_jobs: Arc<picture_jobs::PictureJobs>,
    /// The suggestions for the meal plan being made, and the finished ones not yet forgotten
    /// (service/meal_plan/suggest.rs).
    pub plan_suggest_jobs: Arc<meal_plan::SuggestJobs>,
    /// The live access token of `/mcp` (configured, or generated in the dialog).
    pub mcp_tokens: Arc<crate::mcp_token::McpTokenStore>,
    /// The OIDC token validator of `/mcp` and its key cache, built from `cfg.mcp_oidc`: a
    /// settings change that alters `[mcp.oidc]` gives the next snapshot a new one
    /// ([`crate::service::live`]), other changes keep it.
    pub oidc: Arc<crate::oidc::Validator>,
    /// How long recent AI calls took, for the wait-time estimate (kept across settings changes).
    pub ai_timing: Arc<crate::ai_timing::AiTiming>,
    /// Persistent `git cat-file` readers and the picture byte cache (service/blobs.rs).
    pub blobs: Arc<blobs::BlobPool>,
    /// The yt-dlp copies of the video reader and their updates (kept across settings changes).
    pub ytdlp: Arc<crate::ytdlp::YtdlpManager>,
    /// The shopping defaults are known to be made (`defaults_made` was read or written), so
    /// [`AppService::shopping_defaults`] reads nothing more. Never set back: no path of the
    /// server deletes that setting (a user-state import only merges). Kept across settings
    /// changes.
    pub(crate) shopping_defaults_made: Arc<std::sync::atomic::AtomicBool>,
    /// The shopping destination built from `cfg.shopping_destination`, shared by the
    /// administrators' endpoints and the dispatcher ([`crate::shopping_sync::DestinationCache`]);
    /// a settings change that alters `[shopping.destination]` gives the next snapshot a new one
    /// ([`crate::service::live`]).
    pub shopping_dest: Arc<crate::shopping_sync::DestinationCache>,
    /// What the AI model said at add time, remembered in memory, and its call in flight
    /// (service/shopping/suggest.rs). A change of the model's settings starts an empty one.
    pub shopping_suggestions: Arc<shopping::SuggestCache>,
    /// The slots and byte reservations of the exports (src/export_lane.rs), kept across
    /// settings changes. Tests replace it to set their own limits.
    pub export_lane: Arc<crate::export_lane::ExportLane>,
    /// One full sync at a time, and the webhook's coalescing ([`SyncRuns`]); kept across
    /// settings changes.
    pub syncs: Arc<SyncRuns>,
    /// The imports from a git repository that run now, per user and in all
    /// ([`backup_source::GitImports`]); kept across settings changes.
    pub git_imports: Arc<backup_source::GitImports>,
}

/// File name stem for a new recipe: lowercase ASCII letters and digits, other runs become
/// one `-`. Latin letters with diacritics and the common ligatures are transliterated
/// (`Crème Brûlée` -> `creme-brulee`, `Straße` -> `strasse`); other scripts are dropped
/// (see [`planned_path`] for titles that leave nothing). Only used to name new files, so
/// existing recipes keep their paths.
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in s.trim().chars() {
        for lc in c.to_lowercase() {
            let piece: Option<&str> = if lc.is_ascii_alphanumeric() { None } else { transliterate(lc) };
            if lc.is_ascii_alphanumeric() {
                out.push(lc);
                dash = false;
            } else if let Some(t) = piece {
                out.push_str(t);
                dash = false;
            } else if !out.is_empty() && !dash {
                out.push('-');
                dash = true;
            }
        }
    }
    out.trim_matches('-').to_string()
}

/// ASCII for a lowercase Latin letter with a diacritic or a ligature.
fn transliterate(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ď' | 'đ' | 'ð' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
        'ĳ' => "ij",
        'ĵ' => "j",
        'ķ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
        'ß' => "ss",
        'ţ' | 'ť' | 'ŧ' | 'ț' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        'þ' => "th",
        _ => return None,
    })
}

/// Stem for a title that [`slugify`] reduces to nothing (no Latin letters or digits, e.g.
/// `麻婆豆腐`): `recipe-` and 8 hex digits of the SHA-256 of the trimmed title. Stable, so a
/// retried create plans the same path, and different titles get different files (they all
/// used to become `recipe.cook`, so the second such recipe was refused).
pub fn fallback_stem(title: &str) -> String {
    use sha2::{Digest, Sha256};
    let t = title.trim();
    if t.is_empty() {
        return "recipe".to_string();
    }
    let h = Sha256::digest(t.as_bytes());
    format!("recipe-{}", hex::encode(&h[..4]))
}

fn validate_tag_name(name: &str) -> AppResult<String> {
    let n = name.trim();
    if n.is_empty() {
        return Err(AppError::BadRequest("name must not be empty".into()));
    }
    if n.contains([',', '\n', '\r', '/']) || n.len() > 80 {
        return Err(AppError::BadRequest("names may not contain commas, slashes or newlines (max 80 chars)".into()));
    }
    Ok(n.to_string())
}

fn norm_kind(kind: &str) -> &'static str {
    if kind == "category" { "category" } else { "tag" }
}

/// The execution report of a call made without `preview` (the plain entry points).
fn expect_done<T>(r: BulkResponse<T>) -> T {
    match r {
        BulkResponse::Done(t) => t,
        BulkResponse::Preview(_) => unreachable!("a preview was not requested"),
    }
}

/// A new ingredient name for rename/merge: it must be writable as a Cooklang ingredient
/// token that parses back as exactly this name. The parser accepts letters, digits, spaces,
/// `'`, `-` and `_` in a name (see `cooklang::scan_name`); anything else (`:`, `.`, `/`, ...)
/// would end the name early and silently turn the rest into step text, so it is refused
/// here, before any file is read, instead of being found per file.
fn validate_ingredient_name(name: &str) -> AppResult<String> {
    let to = name.trim().to_string();
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '\'' | '-' | '_');
    if to.is_empty() || to.len() > 120 || !to.chars().all(allowed) {
        return Err(AppError::BadRequest(format!(
            "invalid ingredient name {to:?}: a Cooklang ingredient name may contain only letters, digits, spaces, ' - and _ (max 120 bytes)"
        )));
    }
    Ok(to)
}

fn ensure_newline(mut s: String) -> String {
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// Build the `.cook` source for a create/replace request (no existing file).
/// Same as [`build_source_with_existing`] with `existing: None`.
pub fn build_source(input: &RecipeInput) -> AppResult<String> {
    build_source_with_existing(input, None)
}

/// Build the `.cook` source for a create (`existing: None`) or for an update of the
/// recipe whose current file text is `existing`.
///
/// * `cook` (whole file): used as sent. The recipe id is reserved: a new recipe may not
///   carry one, an update may not add or change it, and an update that drops it gets it
///   written back (see [`crate::metadata_edit::preserve_recipe_id`]).
/// * `body` or `steps` with `existing`: the update starts from the existing file's
///   metadata and changes only what the form carries (see
///   [`assemble_from_body_with_existing`]); every other key, comment and the layout of
///   the metadata are kept.
/// * `body` or `steps` without `existing`: front matter is built from the fields.
///
/// Client-supplied `metadata` keys must pass [`crate::metadata_edit::validate_key`] and
/// may not be reserved.
///
/// The picture fields `image` / `images` are applied last (not for `cook`), see
/// [`apply_image_fields`].
pub fn build_source_with_existing(input: &RecipeInput, existing: Option<&str>) -> AppResult<String> {
    let text = build_source_inner(input, existing)?;
    if input.cook.is_some() {
        return Ok(text);
    }
    let out = apply_image_fields(&text, input, existing)?;
    if out != text {
    }
    Ok(out)
}

/// The `images` front-matter list (gallery, docs/IMAGES.md).
const IMAGES_LIST: crate::metadata_edit::ListKey<'static> = crate::metadata_edit::ListKey { canonical: "images", aliases: &["images"] };
/// The `source_images` front-matter list (original pictures, docs/IMAGES.md).
pub(crate) const SOURCES_LIST: crate::metadata_edit::ListKey<'static> =
    crate::metadata_edit::ListKey { canonical: crate::images::SOURCES_KEY, aliases: &[crate::images::SOURCES_KEY] };

/// Apply `RecipeInput.image` / `images` / `source_images` (requests built from fields;
/// ignored with `cook`) to `src` with the lossless metadata editor. Absent keeps the file's
/// value; `image: null` removes the key, `images: []` / `source_images: []` remove the
/// list. A value must be a repository picture path, or a value the existing file already
/// has (an external URL written by another tool can be kept). The main picture is not
/// repeated in the gallery; the original pictures are independent of both. A changed order
/// rewrites the list, which is written after the existing keys (so a new `source_images`
/// written with a new `images` follows it).
pub fn apply_image_fields(src: &str, input: &RecipeInput, existing: Option<&str>) -> AppResult<String> {
    use crate::metadata_edit as me;
    if input.cook.is_some() || (input.image.is_none() && input.images.is_none() && input.source_images.is_none()) {
        return Ok(src.to_string());
    }
    let known: Vec<String> = existing
        .map(|e| {
            let p = crate::images::pictures_of_text(e);
            p.main.into_iter().chain(p.gallery).chain(p.external).chain(p.sources).chain(p.sources_other).collect()
        })
        .unwrap_or_default();
    let check = |v: &str| -> AppResult<String> {
        let v = v.trim();
        if crate::images::is_picture_ref(v) || known.iter().any(|k| k == v) {
            Ok(v.to_string())
        } else {
            Err(AppError::BadRequest(format!(
                "image {v:?} is not a picture path (images/<hh>/<sha256>.jpg, .png or .webp); upload the picture with POST /api/images and use the path it returns"
            )))
        }
    };
    let mut out = src.to_string();
    if let Some(img) = &input.image {
        match img.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(v) => {
                let v = check(v)?;
                let had = me::get(&out, "image").map_err(meta_error)?;
                if had.as_deref() != Some(v.as_str()) {
                    out = me::set(&out, "image", &v).map_err(meta_error)?;
                }
                // a new main picture marked by `metadata.image_generated` (applied earlier, so
                // written before `image:`): move the mark right after it (docs/IMAGES.md)
                if had.is_none() && input.metadata.get(crate::images::GENERATED_KEY).is_some_and(|g| !g.is_null()) {
                    if let Some(g) = me::get(&out, crate::images::GENERATED_KEY).map_err(meta_error)? {
                        out = me::remove(&out, crate::images::GENERATED_KEY).map_err(meta_error)?;
                        out = match g.as_str() {
                            "true" | "false" => me::set_bool(&out, crate::images::GENERATED_KEY, g == "true"),
                            _ => me::set(&out, crate::images::GENERATED_KEY, &g),
                        }
                        .map_err(meta_error)?;
                    }
                }
            }
            None => out = me::remove(&out, "image").map_err(meta_error)?,
        }
    }
    if let Some(list) = &input.images {
        let main = me::get(&out, "image").ok().flatten();
        let mut want: Vec<String> = vec![];
        for v in list {
            let v = check(v)?;
            if Some(&v) != main.as_ref() && !want.contains(&v) {
                want.push(v);
            }
        }
        let cur = me::list(&out, &IMAGES_LIST).map_err(meta_error)?;
        if cur != want {
            out = me::remove(&out, "images").map_err(meta_error)?;
            for v in &want {
                out = me::add_list_value(&out, &IMAGES_LIST, v).map_err(meta_error)?;
            }
        }
    }
    if let Some(list) = &input.source_images {
        let mut want: Vec<String> = vec![];
        for v in list {
            let v = check(v)?;
            if !want.contains(&v) {
                want.push(v);
            }
        }
        let cur = me::list(&out, &SOURCES_LIST).map_err(meta_error)?;
        if cur != want {
            out = me::remove(&out, crate::images::SOURCES_KEY).map_err(meta_error)?;
            for v in &want {
                out = me::add_list_value(&out, &SOURCES_LIST, v).map_err(meta_error)?;
            }
        }
    }
    Ok(out)
}

fn build_source_inner(input: &RecipeInput, existing: Option<&str>) -> AppResult<String> {
    if let Some(cook) = &input.cook {
        if cook.trim().is_empty() {
            return Err(AppError::BadRequest("`cook` is empty".into()));
        }
        let text = ensure_newline(cook.replace("\r\n", "\n"));
        let text = crate::metadata_edit::preserve_recipe_id(existing, &text).map_err(meta_error)?;
        check_whole_text_lists(&text, existing)?;
        return Ok(text);
    }
    if input.body.is_some() {
        let (text, _) = assemble_from_body_with_existing(input, existing)?;
        return Ok(text);
    }
    let title = input_title(input)?;
    if input.steps.is_empty() {
        return Err(AppError::BadRequest("a structured recipe needs at least one step".into()));
    }
    check_client_metadata(&input.metadata)?;
    let meta = input_metadata(input, &title)?;
    let mut sections = vec![Section::default()];
    // explicit segments and section names are data, not Cooklang source: checked below
    let mut literal: Vec<(usize, Vec<Segment>)> = vec![];
    let mut section_names: Vec<(usize, String)> = vec![];
    for (n, step) in input.steps.iter().enumerate() {
        let (segments, section) = match step {
            StepInput::Text(t) => (cooklang::parse_inline(t, 0), None),
            StepInput::Full { text, segments, section } => {
                let segs = match (text, segments) {
                    (Some(t), _) => cooklang::parse_inline(t, 0),
                    (None, Some(s)) => {
                        literal.push((n + 1, s.clone()));
                        s.clone()
                    }
                    (None, None) => return Err(AppError::BadRequest("a step needs `text` or `segments`".into())),
                };
                if let Some(name) = section.as_ref().filter(|s| !s.trim().is_empty()) {
                    section_names.push((n + 1, name.trim().to_string()));
                }
                (segs, section.clone())
            }
        };
        if let Some(name) = section.filter(|s| !s.trim().is_empty()) {
            if sections.last().map(|s| s.items.is_empty() && s.name.is_none()).unwrap_or(false) {
                sections.last_mut().unwrap().name = Some(name.trim().to_string());
            } else {
                sections.push(Section { name: Some(name.trim().to_string()), items: vec![] });
            }
        }
        if segments.is_empty() {
            return Err(AppError::BadRequest("empty step".into()));
        }
        sections.last_mut().unwrap().items.push(Item::Step { segments });
    }
    if let Some(existing) = existing {
        // keep the existing metadata; only the steps are rebuilt
        let body = cooklang::write(&Recipe { metadata: Map::new(), sections });
        let input = RecipeInput { body: Some(body), title: Some(title), ..input.clone() };
        let (text, _) = assemble_from_body_with_existing(&input, Some(existing))?;
        check_literal_steps(&literal, &section_names)?;
        return Ok(text);
    }
    let mut recipe = Recipe { metadata: meta, sections };
    recipe.finalize();
    let text = cooklang::write(&recipe);
    let text = crate::metadata_edit::preserve_recipe_id(None, &text).map_err(meta_error)?;
    check_literal_steps(&literal, &section_names)?;
    Ok(text)
}

/// Explicit `segments` and `section` names of a structured request are data: they must be
/// written so that parsing the file gives back exactly those segments and that heading.
/// Anything Cooklang would read differently (a newline that starts a new paragraph,
/// metadata line, note or section; a brace or token character in a name; `--`/`[-` that
/// becomes a comment) is refused with 400 instead of changing the recipe's structure. A step sent as `text` is Cooklang source by
/// contract and is not checked. Formatting-only differences (adjacent text pieces, the
/// paragraph's outer whitespace, line versus block comment, derived numbers) are allowed.
fn check_literal_steps(literal: &[(usize, Vec<Segment>)], sections: &[(usize, String)]) -> AppResult<()> {
    for (n, name) in sections {
        let r = cooklang::parse(&format!("== {name} ==\n\nx\n"));
        let same = r.metadata.is_empty() && r.sections.len() == 1 && r.sections[0].name.as_deref() == Some(name.as_str());
        if !same || name.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
            return Err(AppError::BadRequest(format!(
                "step {n}: the section name {name:?} cannot be written as a Cooklang heading unchanged (no newlines, control characters or leading/trailing `=`)"
            )));
        }
    }
    for (n, segs) in literal {
        let written = cooklang::write_segments(segs);
        let r = cooklang::parse(&format!("{written}\n"));
        let got = match (r.metadata.is_empty(), r.sections.as_slice()) {
            (true, [only]) if only.name.is_none() => match only.items.as_slice() {
                [cooklang::Item::Step { segments }] => Some(segments.clone()),
                _ => None,
            },
            _ => None,
        };
        if got.map(|g| comparable_segments(&g)) != Some(comparable_segments(segs)) {
            return Err(AppError::BadRequest(format!(
                "step {n}: these segments cannot be written as Cooklang without changing the recipe's structure (a text or name \
                 contains a newline, a brace, a token or comment marker, or other markup that would be read differently); \
                 send the step as `text` in Cooklang markup instead"
            )));
        }
    }
    Ok(())
}

/// Segments as the parser would give them back, ignoring what the writer may normalise.
fn comparable_segments(segs: &[Segment]) -> Value {
    let mut out: Vec<Segment> = vec![];
    for s in segs {
        let mut s = s.clone();
        match &mut s {
            Segment::Text { text } => {
                let t = text.replace('\r', "");
                if let Some(Segment::Text { text: prev }) = out.last_mut() {
                    prev.push_str(&t);
                    continue;
                }
                *text = t;
            }
            Segment::Ingredient { index, quantity_value, .. } => {
                *index = None;
                *quantity_value = None;
            }
            Segment::Cookware { index, .. } => *index = None,
            Segment::Timer { index, seconds, .. } => {
                *index = None;
                *seconds = None;
            }
            Segment::Comment { block, .. } => *block = false,
        }
        out.push(s);
    }
    if let Some(Segment::Text { text }) = out.first_mut() {
        *text = text.trim_start().to_string();
    }
    if let Some(Segment::Text { text }) = out.last_mut() {
        *text = text.trim_end().to_string();
    }
    out.retain(|s| !matches!(s, Segment::Text { text } if text.is_empty()));
    serde_json::to_value(&out).unwrap_or(Value::Null)
}

/// Tags and categories of a whole-text (`cook`) create or update get the validation the
/// structured fields get ([`validate_tag_name`]), read through the metadata module (every
/// alias, front matter and `>>` lines). On an update, a value the existing file already
/// carries is accepted as is, so recipes written before this rule stay editable; it is
/// logged, not rewritten.
fn check_whole_text_lists(text: &str, existing: Option<&str>) -> AppResult<()> {
    use crate::metadata_edit as me;
    let values = |src: &str, key: &me::ListKey| -> Vec<String> {
        me::list(src, key).unwrap_or_else(|_| {
            let d = cooklang::parse(src).derive("recipe.cook");
            if key.canonical == me::TAGS.canonical { d.tags } else { d.categories }
        })
    };
    for (key, label) in [(&me::TAGS, "tag"), (&me::CATEGORIES, "category")] {
        let before: HashSet<String> = existing.map(|e| values(e, key)).unwrap_or_default().iter().map(|v| v.trim().to_lowercase()).collect();
        for v in values(text, key) {
            if let Err(e) = validate_tag_name(&v) {
                if before.contains(&v.trim().to_lowercase()) {
                    tracing::warn!(value = ?v, kind = label, "kept an existing {label} value that the current naming rule would refuse");
                    continue;
                }
                return Err(AppError::BadRequest(format!("{label} {v:?} is not allowed: {e}")));
            }
        }
    }
    Ok(())
}

fn meta_error(e: crate::metadata_edit::MetaError) -> AppError {
    AppError::BadRequest(e.to_string())
}

/// Client-supplied metadata keys: conservative syntax, no reserved keys.
fn check_client_metadata(metadata: &Map<String, Value>) -> AppResult<()> {
    for k in metadata.keys() {
        crate::metadata_edit::validate_key(k).map_err(meta_error)?;
        if crate::metadata_edit::is_reserved(k) {
            return Err(meta_error(crate::metadata_edit::MetaError::ReservedKey { key: k.clone() }));
        }
    }
    Ok(())
}

/// Set (`Some`) or remove (`None`) the metadata field the index reads through `names`
/// (in order): the first of them that is present is changed in place, otherwise
/// `canonical` is added.
fn update_field(src: &str, names: &[&str], canonical: &str, value: Option<&str>) -> AppResult<String> {
    use crate::metadata_edit as me;
    let present = names.iter().find(|n| !me::entry_line_spans(src, &[n]).is_empty()).copied();
    match (value, present) {
        (Some(v), Some(k)) => me::set(src, k, v),
        (Some(v), None) => me::set(src, canonical, v),
        (None, Some(k)) => me::remove(src, k),
        (None, None) => Ok(src.to_string()),
    }
    .map_err(meta_error)
}

/// Apply a structured update's fields to `src` without touching anything the request does
/// not carry. The web form always carries title, servings, prep and cook minutes, source,
/// tags and categories, so for those an absent value means "cleared"; with
/// `input.partial` (set by the server for API and MCP updates) an absent
/// `servings`, `prep_minutes`, `cook_minutes` or `source` is kept instead (clear one with
/// `metadata: {"<key>": null}`). A field whose value the index already derives from the
/// file is left exactly as written (servings text such as `4-6 people`, `1h 5m`, an
/// `author:` source). `description` is changed only when sent. `metadata` keys are set
/// (`null` removes one); the fields above win.
fn apply_form_fields(src: &str, input: &RecipeInput, title: &str) -> AppResult<String> {
    use crate::metadata_edit as me;
    let mut out = src.to_string();
    for (k, v) in &input.metadata {
        if k == "title" {
            continue;
        }
        let scalar = |v: &Value| match v {
            Value::String(s) => Ok(s.clone()),
            Value::Number(_) | Value::Bool(_) => Ok(v.to_string()),
            _ => Err(AppError::BadRequest(format!("metadata {k:?}: only strings, numbers, booleans, lists of them and null are supported"))),
        };
        out = match v {
            Value::Null => me::remove(&out, k).map_err(meta_error)?,
            Value::Array(items) => {
                let vals = items.iter().map(scalar).collect::<AppResult<Vec<_>>>()?;
                let n = me::norm_key(k);
                let aliases = [n.as_str()];
                me::check(&out).map_err(meta_error)?;
                me::set_list(&out, &me::ListKey { canonical: k, aliases: &aliases }, &vals).map_err(meta_error)?
            }
            // a boolean stays a YAML boolean (`image_generated: true`), not the string "true"
            Value::Bool(b) => me::set_bool(&out, k, *b).map_err(meta_error)?,
            other => me::set(&out, k, &scalar(other)?).map_err(meta_error)?,
        };
    }
    let parsed = cooklang::parse(&out);
    let d = parsed.derive("recipe.cook");
    let m = &parsed.metadata;

    let title = title.trim();
    if cooklang::meta_value(m, &["title", "name"]).as_deref() != Some(title) {
        out = update_field(&out, &["title", "name"], "title", Some(title))?;
    }
    const DESCRIPTION: &[&str] = &["description", "introduction", "summary"];
    if let Some(desc) = &input.description {
        let want = Some(desc.trim()).filter(|s| !s.is_empty());
        if cooklang::meta_value(m, DESCRIPTION).as_deref() != want {
            out = update_field(&out, DESCRIPTION, "description", want)?;
        }
    }
    let keep = |sent: bool| input.partial && !sent;
    if !keep(input.servings.is_some()) && d.servings != input.servings && (input.servings.is_some() || d.servings.is_some()) {
        let v = input.servings.map(|n| n.to_string());
        out = update_field(&out, &["servings", "serves", "yield", "portions"], "servings", v.as_deref())?;
    }
    for (have, want, names, canonical) in [
        (d.prep_minutes, input.prep_minutes, &["prep_time", "prep", "preparation_time"], "prep time"),
        (d.cook_minutes, input.cook_minutes, &["cook_time", "cook", "cooking_time"], "cook time"),
    ] {
        if !keep(want.is_some()) && have != want {
            let v = want.map(|m| format!("{m} minutes"));
            out = update_field(&out, names, canonical, v.as_deref())?;
        }
    }
    let source = input.source.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if !keep(input.source.is_some()) && d.source.as_deref() != source {
        // `author` is its own field now: a source is never written over the author key
        out = update_field(&out, &["source", "source_url", "source_name", "url"], "source", source)?;
    }
    // author: omitted keeps the file's value (for every client, also the web form of older
    // versions); an empty string removes it
    if let Some(a) = &input.author {
        let want = Some(a.trim()).filter(|s| !s.is_empty());
        if cooklang::meta_value(m, &["author"]).as_deref() != want {
            out = update_field(&out, &["author"], "author", want)?;
        }
    }
    let tags = input.tags.iter().map(|t| validate_tag_name(t)).collect::<AppResult<Vec<_>>>()?;
    if d.tags != tags {
        out = me::set_list(&out, &me::TAGS, &tags).map_err(meta_error)?;
    }
    let cats = input.categories.iter().map(|t| validate_tag_name(t)).collect::<AppResult<Vec<_>>>()?;
    if d.categories != cats {
        out = me::set_list(&out, &me::CATEGORIES, &cats).map_err(meta_error)?;
    }
    Ok(out)
}


/// The title of a structured request: `title`, else `metadata.title` (not trimmed).
fn input_title(input: &RecipeInput) -> AppResult<String> {
    input
        .title
        .clone()
        .or_else(|| input.metadata.get("title").and_then(|v| v.as_str()).map(|s| s.to_string()))
        .filter(|t| !t.trim().is_empty())
        .ok_or_else(|| AppError::BadRequest("provide `cook` or a `title`".into()))
}

/// The front matter a structured request asks for: its fields first, then the keys of
/// `metadata` they do not set.
fn input_metadata(input: &RecipeInput, title: &str) -> AppResult<serde_json::Map<String, Value>> {
    let mut meta = Map::new();
    meta.insert("title".into(), Value::String(title.trim().to_string()));
    if let Some(d) = input.description.as_ref().filter(|s| !s.trim().is_empty()) {
        meta.insert("description".into(), Value::String(d.trim().to_string()));
    }
    if let Some(s) = input.servings {
        meta.insert("servings".into(), Value::String(s.to_string()));
    }
    if let Some(m) = input.prep_minutes {
        meta.insert("prep time".into(), Value::String(format!("{m} minutes")));
    }
    if let Some(m) = input.cook_minutes {
        meta.insert("cook time".into(), Value::String(format!("{m} minutes")));
    }
    if let Some(s) = input.source.as_ref().filter(|s| !s.trim().is_empty()) {
        meta.insert("source".into(), Value::String(s.trim().to_string()));
    }
    if let Some(a) = input.author.as_ref().filter(|s| !s.trim().is_empty()) {
        meta.insert("author".into(), Value::String(a.trim().to_string()));
    }
    let tags: Vec<Value> = input.tags.iter().map(|t| validate_tag_name(t).map(Value::String)).collect::<AppResult<_>>()?;
    if !tags.is_empty() {
        meta.insert("tags".into(), Value::Array(tags));
    }
    let cats: Vec<Value> = input.categories.iter().map(|t| validate_tag_name(t).map(Value::String)).collect::<AppResult<_>>()?;
    if !cats.is_empty() {
        meta.insert("category".into(), Value::Array(cats));
    }
    for (k, v) in &input.metadata {
        if !meta.contains_key(k) && k != "title" {
            meta.insert(k.clone(), v.clone());
        }
    }
    Ok(meta)
}

fn metadata_from_input(input: &RecipeInput) -> AppResult<(serde_json::Map<String, Value>, String)> {
    let title = input_title(input)?;
    Ok((input_metadata(input, &title)?, title.trim().to_string()))
}

/// Assemble a new `.cook` file from form fields + the step-body textarea.
/// Returns (source, number of lines in the prefix before the body).
/// Same as [`assemble_from_body_with_existing`] with `existing: None`.
pub fn assemble_from_body(input: &RecipeInput) -> AppResult<(String, usize)> {
    assemble_from_body_with_existing(input, None)
}

/// Assemble a `.cook` file from form fields + the step-body textarea. Returns (source,
/// number of lines before the body).
///
/// Without `existing` (a new recipe) the front matter is built from the fields. With
/// `existing` (an update) the result is the existing file's metadata head (front
/// matter, or leading `>>` lines, and the blank lines after it), then the new body,
/// with only the fields the form carries applied through the lossless metadata editor
/// (see `apply_form_fields`). Line endings follow the existing file. Refused when the
/// existing metadata cannot be edited safely (malformed front matter, a field key that
/// is duplicated, nested or multi-line), when the body itself starts with front matter,
/// and when the recipe id would be added or changed.
pub fn assemble_from_body_with_existing(input: &RecipeInput, existing: Option<&str>) -> AppResult<(String, usize)> {
    use crate::metadata_edit as me;
    let body = input.body.as_deref().unwrap_or("").replace("\r\n", "\n");
    if body.trim().is_empty() {
        return Err(AppError::BadRequest("the recipe body is empty".into()));
    }
    check_client_metadata(&input.metadata)?;
    let Some(existing) = existing else {
        let (meta, _) = metadata_from_input(input)?;
        let head = cooklang::write(&Recipe { metadata: meta, sections: vec![] });
        let mut source = head;
        if !source.ends_with('\n') {
            source.push('\n');
        }
        let prefix_lines = source.lines().count();
        source.push_str(body.trim_start_matches('\n'));
        let source = me::preserve_recipe_id(None, &ensure_newline(source)).map_err(meta_error)?;
        return Ok((source, prefix_lines));
    };
    let title = input_title(input)?;
    let body = body.strip_prefix('\u{feff}').unwrap_or(&body).trim_start_matches('\n');
    if cooklang::split_front_matter(body).1.is_some() {
        return Err(AppError::BadRequest(
            "the body starts with YAML front matter; send metadata in the form fields, or the whole file as `cook`".into(),
        ));
    }
    me::check(existing).map_err(|e| AppError::BadRequest(format!("the recipe's metadata cannot be updated from form fields: {e}")))?;
    let eol = me::line_ending(existing);
    let mut source = existing[..me::body_offset(existing)].to_string();
    if source.len() > me::bom_len(&source) && !source.ends_with('\n') {
        source.push_str(eol);
    }
    if eol == "\r\n" {
        source.push_str(&body.replace('\n', "\r\n"));
    } else {
        source.push_str(body);
    }
    if !source.ends_with('\n') {
        source.push_str(eol);
    }
    let source = apply_form_fields(&source, input, &title)?;
    let source = me::preserve_recipe_id(Some(existing), &source).map_err(meta_error)?;
    let prefix_lines = source[..me::body_offset(&source)].matches('\n').count();
    Ok((source, prefix_lines))
}

fn planned_path(cfg: &Config, input: &RecipeInput, source: &str) -> String {
    let parsed_title = cooklang::parse(source).derive("recipe.cook").title;
    let title = input.title.clone().filter(|s| !s.trim().is_empty()).or(parsed_title).unwrap_or_default();
    let stem = input.slug.as_deref().map(slugify).filter(|s| !s.is_empty()).unwrap_or_else(|| slugify(&title));
    let stem = if stem.is_empty() { fallback_stem(&title) } else { stem };
    if cfg.recipes_subdir.is_empty() { format!("{stem}.cook") } else { format!("{}/{stem}.cook", cfg.recipes_subdir) }
}

/// Repo path for an imported file name. Rejects absolute paths, drive prefixes and traversal.
pub fn import_path(name: &str, subdir: &str) -> AppResult<String> {
    let mut n = name.trim().replace('\\', "/");
    if n.starts_with('/') {
        return Err(AppError::BadRequest(format!("{name:?}: absolute paths are not allowed in an import")));
    }
    if n.split('/').next().is_some_and(|c| c.contains(':')) {
        return Err(AppError::BadRequest(format!("{name:?}: drive or scheme prefixes are not allowed in an import")));
    }
    while let Some(r) = n.strip_prefix("./") {
        n = r.to_string();
    }
    if n.is_empty() {
        return Err(AppError::BadRequest("empty file name".into()));
    }
    let n = if n.ends_with(".cook") { n } else { format!("{n}.cook") };
    let full = if !n.contains('/') && !subdir.is_empty() { format!("{subdir}/{n}") } else { n };
    // rejects "..", ".", hidden components, NUL and empty components
    safe_rel_path(&full)?;
    Ok(full)
}

/// Batch-level import limits (count, total size) as `Err`; per-file problems (size) as
/// `Some(message)` at the file's index so the other files still get their diagnostics.
pub fn validate_import_batch(files: &[ImportFile], sec: &crate::config::SecurityConfig) -> AppResult<Vec<Option<String>>> {
    if files.len() > sec.import_max_files {
        return Err(AppError::BadRequest(format!("{} files in one import; the limit is {} (IMPORT_MAX_FILES)", files.len(), sec.import_max_files)));
    }
    let total: usize = files.iter().map(|f| f.content.len()).sum();
    if total > sec.import_max_total_bytes {
        return Err(AppError::BadRequest(format!("import is {total} bytes; the limit is {} (IMPORT_MAX_TOTAL_BYTES)", sec.import_max_total_bytes)));
    }
    // per file: IMPORT_MAX_FILE_BYTES and MAX_RECIPE_BYTES (checked before any file is parsed)
    let max = sec.import_file_limit();
    Ok(files
        .iter()
        .map(|f| {
            (f.content.len() > max)
                .then(|| format!("file is {} bytes; the limit is {max} (IMPORT_MAX_FILE_BYTES / MAX_RECIPE_BYTES)", f.content.len()))
        })
        .collect())
}

/// Refuse to read or write `rel` inside `root` if the file or any directory on the way is a
/// symlink (a committed symlink must not let an import read or write outside the clone).
pub fn ensure_no_symlink(root: &Path, rel: &str) -> AppResult<()> {
    let mut p = root.to_path_buf();
    for comp in rel.split('/') {
        p.push(comp);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(AppError::BadRequest(format!("{rel}: refusing to read or write through a symbolic link in the repository")));
            }
            Ok(_) => {}
            Err(_) => break, // does not exist yet: nothing below it can be a symlink
        }
    }
    Ok(())
}

fn skipped(name: String, why: String) -> ImportFileResult {
    ImportFileResult { name, path: None, status: "skipped".into(), id: None, error: Some(why) }
}

/// A per-file `error` result for a file that cannot be imported at all (e.g. an upload that is
/// not UTF-8 text), for [`AppService::import_files_with_notes`].
pub fn import_error_note(name: &str, why: &str) -> ImportFileResult {
    pre_error(name.to_string(), why.to_string())
}

fn pre_error(name: String, why: String) -> ImportFileResult {
    ImportFileResult { name, path: None, status: "error".into(), id: None, error: Some(why) }
}

/// Walk `canon` (already canonical and inside an import root) and read every `.cook` file.
/// Symlinks are never followed: they are reported as `skipped`. Hidden entries are ignored.
/// Returns the files to import and the per-file diagnostics for everything not imported.
pub async fn collect_import_dir(canon: &Path, sec: &crate::config::SecurityConfig) -> AppResult<(Vec<ImportFile>, Vec<ImportFileResult>)> {
    let mut stack: Vec<PathBuf> = vec![canon.to_path_buf()];
    let mut found: Vec<(PathBuf, u64)> = vec![];
    let mut notes: Vec<ImportFileResult> = vec![];
    let rel_of = |p: &Path| p.strip_prefix(canon).unwrap_or(p).to_string_lossy().to_string();
    while let Some(d) = stack.pop() {
        let mut rd = tokio::fs::read_dir(&d).await?;
        while let Some(e) = rd.next_entry().await? {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let ft = e.file_type().await?; // does not follow symlinks
            let path = e.path();
            if ft.is_symlink() {
                let target = tokio::fs::canonicalize(&path).await.ok();
                let why = match target {
                    Some(t) if !t.starts_with(canon) => "symbolic link pointing outside the import directory (not followed)",
                    _ => "symbolic link (symlinks are not followed)",
                };
                notes.push(skipped(rel_of(&path), why.into()));
            } else if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() && name.ends_with(".cook") {
                let len = e.metadata().await.map(|m| m.len()).unwrap_or(0);
                found.push((path, len));
            }
        }
        if found.len() > sec.import_max_files {
            return Err(AppError::BadRequest(format!("more than {} .cook files in that directory (IMPORT_MAX_FILES)", sec.import_max_files)));
        }
    }
    found.sort();
    let mut files = vec![];
    let mut total: u64 = 0;
    let max = sec.import_file_limit();
    for (p, len) in found {
        let rel = rel_of(&p);
        if len > max as u64 {
            notes.push(pre_error(rel, format!("file is {len} bytes; the limit is {max} (IMPORT_MAX_FILE_BYTES / MAX_RECIPE_BYTES)")));
            continue;
        }
        total += len;
        if total > sec.import_max_total_bytes as u64 {
            return Err(AppError::BadRequest(format!("the .cook files in that directory exceed {} bytes (IMPORT_MAX_TOTAL_BYTES)", sec.import_max_total_bytes)));
        }
        // re-check right before reading: still a regular file inside the tree (narrows swap races)
        match tokio::fs::symlink_metadata(&p).await {
            Ok(m) if m.file_type().is_file() => {}
            _ => {
                notes.push(skipped(rel, "changed while importing (no longer a regular file)".into()));
                continue;
            }
        }
        match tokio::fs::canonicalize(&p).await {
            Ok(c) if c.starts_with(canon) => {}
            _ => {
                notes.push(skipped(rel, "resolves outside the import directory".into()));
                continue;
            }
        }
        let read = async {
            use tokio::io::AsyncReadExt;
            let f = tokio::fs::File::open(&p).await?;
            let mut buf = Vec::new();
            f.take(max as u64 + 1).read_to_end(&mut buf).await?;
            Ok::<_, std::io::Error>(buf)
        };
        match read.await {
            Ok(bytes) if bytes.len() > max => {
                notes.push(pre_error(rel, format!("file is larger than {max} bytes (IMPORT_MAX_FILE_BYTES / MAX_RECIPE_BYTES)")))
            }
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(content) => files.push(ImportFile { name: rel, content }),
                Err(_) => notes.push(pre_error(rel, "not valid UTF-8".into())),
            },
            Err(e) => {
                // the io error can name server paths: it goes to the log, the caller gets a fixed text
                tracing::info!(file = %rel.escape_debug(), error = %e, "an import file cannot be read");
                notes.push(pre_error(rel, "cannot be read".into()))
            }
        }
    }
    Ok((files, notes))
}

/// The one answer to every refused import folder ([`resolve_import_dir`]). It names no path,
/// no file system error and no root, so a caller cannot use it to learn which paths exist on
/// the server, where symbolic links lead, or how the import folders are set up.
pub const IMPORT_DIR_REFUSED: &str =
    "the path must name an existing folder inside one of the server's import folders (IMPORT_ROOTS)";

/// `p` with `.` and `..` removed as text (a `..` at `/` stays at `/`), or `None` when it is
/// not absolute. Nothing on disk is read.
fn lexical_absolute(p: &Path) -> Option<PathBuf> {
    use std::path::Component;
    if !p.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => out.push(c.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
        }
    }
    Some(out)
}

/// Resolve `dir` and check it is an existing folder inside one of `roots`. Returns the
/// canonical folder.
///
/// The path is first judged as text: it must be absolute and, with `.` and `..` removed, lie
/// under a root as written or under the root's canonical form (a root may itself be a
/// symbolic link). Only then is it canonicalised, and the result must again lie inside a
/// canonical root (a symbolic link inside a root may point anywhere) and be a folder. So a
/// path outside the roots is never touched on disk. Every refusal is the same 400
/// ([`IMPORT_DIR_REFUSED`]); which check refused goes to the log.
pub async fn resolve_import_dir(dir: &str, roots: &[PathBuf]) -> AppResult<PathBuf> {
    let refuse = |why: &str| {
        tracing::info!(dir = %dir.escape_debug(), why, "import folder refused");
        AppError::BadRequest(IMPORT_DIR_REFUSED.into())
    };
    let Some(given) = lexical_absolute(Path::new(dir)) else {
        return Err(refuse("not an absolute path"));
    };
    // the roots are the operator's: reading them on disk tells a caller nothing
    let mut canon_roots = Vec::with_capacity(roots.len());
    for root in roots {
        if let Ok(r) = tokio::fs::canonicalize(root).await {
            canon_roots.push(r);
        }
    }
    let written_roots = roots.iter().filter_map(|r| lexical_absolute(r));
    let under_a_root = written_roots.chain(canon_roots.iter().cloned()).any(|r| given.starts_with(&r));
    if !under_a_root {
        return Err(refuse("outside the import roots as written"));
    }
    let canon = match tokio::fs::canonicalize(&given).await {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!(error = %e, "import folder cannot be resolved");
            return Err(refuse("cannot be resolved (missing or unreadable)"));
        }
    };
    if !canon_roots.iter().any(|r| canon.starts_with(r)) {
        return Err(refuse("resolves outside the import roots"));
    }
    if !tokio::fs::metadata(&canon).await.map(|m| m.is_dir()).unwrap_or(false) {
        return Err(refuse("not a folder"));
    }
    Ok(canon)
}

// ----- preview helpers ----------------------------------------------------------------------

/// Concurrency cap of anonymous previews (process-wide, sized by the first configuration
/// that asks).
fn preview_slots(n: usize) -> Arc<tokio::sync::Semaphore> {
    static SLOTS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    SLOTS.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(n.max(1)))).clone()
}

/// One Git-backed operation lookup at a time per repository.
fn op_lookup_slot(repo: &Path) -> Arc<tokio::sync::Semaphore> {
    static SLOTS: std::sync::OnceLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Semaphore>>>> = std::sync::OnceLock::new();
    let mut m = SLOTS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner());
    m.entry(repo.to_path_buf()).or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(1))).clone()
}

/// An operation status as clients see it: the `unknown` message names no remote and
/// carries no git error text (logged with an error id instead).
fn public_operation_status(mut st: OperationStatus) -> OperationStatus {
    if st.status == "unknown" {
        let id = crate::error::new_error_id();
        tracing::warn!(error_id = %id, operation_id = %st.operation_id, detail = ?st.message, "operation lookup could not reach the remote");
        st.message = Some(format!(
            "the recipe repository cannot be reached to check this operation; try again later (error id {id}; the details are in the server log)"
        ));
    }
    st
}

/// Bytes of recipe text a request carries (every text field; segments as JSON). Used to
/// refuse oversized requests before anything is parsed.
pub fn recipe_input_bytes(input: &RecipeInput) -> usize {
    let s = |o: &Option<String>| o.as_ref().map_or(0, |v| v.len());
    let mut n = input.image.as_ref().map_or(0, |i| s(i)) + input.images.as_ref().map_or(0, |l| l.iter().map(|v| v.len() + 2).sum());
    n += s(&input.cook) + s(&input.body) + s(&input.title) + s(&input.description) + s(&input.source) + s(&input.author) + s(&input.slug);
    n += input.tags.iter().chain(&input.categories).map(|t| t.len() + 2).sum::<usize>();
    if !input.metadata.is_empty() {
        n += serde_json::to_string(&input.metadata).map_or(0, |j| j.len());
    }
    for step in &input.steps {
        n += 2 + match step {
            StepInput::Text(t) => t.len(),
            StepInput::Full { text, segments, section } => {
                s(text) + s(section) + segments.as_ref().map_or(0, |v| serde_json::to_string(v).map_or(0, |j| j.len()))
            }
        };
    }
    n
}

fn empty_preview(errors: Vec<PreviewError>) -> RecipePreview {
    RecipePreview { errors, ..Default::default() }
}

/// The CPU-bound part of a preview (assemble, check, lint, parse, derive), run on the
/// blocking pool. Returns a preview with an empty `path` when the text was refused before
/// parsing (it would not be indexable: size or NUL). When the text parsed, also returns the
/// parsed recipe and its markup advice, so the pictures and the warnings reuse this parse
/// (the only `cooklang::parse` of a preview; `cooklang::lint` still scans for errors).
fn preview_work(cfg: &Config, input: &RecipeInput, existing: Option<&str>) -> (RecipePreview, Option<(cooklang::Recipe, Vec<RecipeWarning>)>) {
    let mut errors: Vec<PreviewError> = vec![];
    let err = |message: String| PreviewError { line: None, column: None, message };
    let (source, body_line_offset) = if let Some(cook) = input.cook.as_ref().filter(|s| !s.trim().is_empty()) {
        let text = ensure_newline(cook.replace("\r\n", "\n"));
        let text = match existing {
            Some(e) => match crate::metadata_edit::preserve_recipe_id(Some(e), &text) {
                Ok(t) => t,
                Err(e) => {
                    errors.push(err(meta_error(e).to_string()));
                    text
                }
            },
            None => text,
        };
        if let Err(e) = check_whole_text_lists(&text, existing) {
            errors.push(err(e.to_string()));
        }
        (text, 0)
    } else if input.body.is_some() || input.title.is_some() {
        match assemble_from_body_with_existing(input, existing).and_then(|(t, n)| apply_image_fields(&t, input, existing).map(|t| (t, n))) {
            Ok(v) => v,
            Err(e) => {
                errors.push(err(e.to_string()));
                (String::new(), 0)
            }
        }
    } else if !input.steps.is_empty() {
        match build_source_with_existing(input, existing) {
            Ok(s) => (s, 0),
            Err(e) => {
                errors.push(err(e.to_string()));
                (String::new(), 0)
            }
        }
    } else {
        errors.push(err("provide a title and a recipe body".into()));
        (String::new(), 0)
    };

    if !source.is_empty() {
        if let Err(e) = write::validate_indexable(&source, cfg.security.index_max_file_bytes) {
            // stop here: a text the index refuses is neither parsed nor linted
            errors.push(err(e.to_string()));
            return (empty_preview(errors), None);
        }
        for i in cooklang::lint(&source) {
            errors.push(PreviewError { line: Some(i.line), column: Some(i.column), message: i.message });
        }
    }

    let path = if source.is_empty() {
        planned_path(cfg, input, ">> title: recipe\n\nplaceholder.\n")
    } else {
        planned_path(cfg, input, &source)
    };
    let slug = path.rsplit('/').next().unwrap_or(&path).trim_end_matches(".cook").to_string();

    let did_parse = !source.is_empty();
    let mut recipe = if did_parse { cooklang::parse(&source) } else { Recipe::default() };
    recipe.finalize();
    let advice = if did_parse { crate::recipe_lint::advisories_parsed(&source, &recipe) } else { vec![] };
    let derived = recipe.derive(&path);
    let preview = RecipePreview {
        ok: errors.is_empty(),
        source,
        path,
        slug,
        exists: false,
        body_line_offset,
        title: derived.title,
        servings: derived.servings,
        servings_text: derived.servings_text,
        prep_minutes: derived.prep_minutes,
        cook_minutes: derived.cook_minutes,
        total_minutes: derived.total_minutes,
        source_name: derived.source,
        author: derived.author,
        tags: derived.tags,
        categories: derived.categories,
        steps: recipe.steps(),
        ingredients: recipe.ingredients().into_iter().map(Into::into).collect(),
        cookware: recipe.cookware(),
        timers: recipe.timers(),
        sections: recipe.sections.clone(),
        image: None,
        images: vec![],
        external_images: vec![],
        source_images: vec![],
        errors,
        warnings: vec![],
    };
    (preview, did_parse.then_some((recipe, advice)))
}

/// Seconds to one decimal, for the status answer.
fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// System prompt of the general Ask ([`AppService::ask_general`]); the guide to the app
/// (src/app_help.md, the sections for the features that are on) follows it.
const GENERAL_ASK_SYSTEM: &str = "You are the assistant of Simmer, the recipe collection app this person is using. You answer two kinds of questions:\n\
1. Cooking and food: techniques, substitutions, timings and temperatures, unit conversions, food safety, storage, planning a meal.\n\
2. How to use Simmer: where to find something, how a feature works, what a button does. Answer these from the guide below and nothing else. Name buttons and menus exactly as the guide does. If the guide does not cover it, say that you do not know rather than guess, and do not invent buttons, menus, settings or features. A feature that is not in the guide is not offered on this server (it may be switched off or not exist). Some controls show only to people allowed to use them, and Settings only to administrators: say so when it matters.\n\n\
If the question is about neither, say so briefly. You cannot see the recipes in the collection: if the question is about a particular recipe from it, say that you cannot see it here and that the Ask button on that recipe's page answers questions about it.\n\n\
Answer in plain language or simple markdown (bold, italics, lists). Keep it short and practical. Do not wrap the whole answer in a code fence.\n\n\
When asked for a recipe, write it in full: a title, how many it serves, the ingredients as a list with amounts, and the method as numbered steps. When asked to change a recipe you wrote earlier in the conversation, write the whole recipe again with the change.\n\n\
# Guide to Simmer\n\n";

impl AppService {
    pub async fn connect(cfg: Config) -> AppResult<Self> {
        let pool = db::connect_and_migrate_with(&cfg.database_url, &cfg.sqlite).await?;
        Ok(Self::from_parts(pool, cfg))
    }

    pub fn from_parts(pool: db::Pool, cfg: Config) -> Self {
        let llm = Arc::new(LlmClient::new(&cfg));
        let auth = Arc::new(crate::auth::AuthState::new(&cfg, pool.clone()));
        let imagegen = Arc::new(crate::imagegen::ImageGenClient::for_config(&cfg));
        let video_cache = Arc::new(draft::VideoCache::new(cfg.drafts.video_max_concurrent));
        let mcp_tokens = Arc::new(crate::mcp_token::McpTokenStore::open(&cfg));
        let oidc = Arc::new(crate::oidc::Validator::new(cfg.mcp_oidc.clone()));
        let blobs = Arc::new(blobs::BlobPool::new(&cfg.repo_dir, cfg.images.readers, cfg.images.cache_bytes));
        let ytdlp = Arc::new(crate::ytdlp::YtdlpManager::open(&cfg.data_dir, cfg.drafts.video_ytdlp_updates));
        // the operator's additional release key: without this line only the built-in key is trusted
        ytdlp.set_extra_key(cfg.drafts.video_ytdlp_extra_key.clone());
        Self {
            pool,
            git: Arc::new(GitRepo::new(cfg.clone())),
            cfg: Arc::new(cfg),
            meta: Arc::new(Mutex::new(SyncMeta::default())),
            login_hits: Arc::new(Mutex::new(crate::auth::login_limiter())),
            llm,
            imagegen,
            auth,
            caller: Caller::internal(),
            video_cache,
            url_jobs: Arc::default(),
            picture_jobs: Arc::default(),
            plan_suggest_jobs: Arc::default(),
            mcp_tokens,
            oidc,
            ai_timing: Arc::new(crate::ai_timing::AiTiming::new()),
            blobs,
            ytdlp,
            shopping_defaults_made: Arc::default(),
            shopping_dest: Arc::default(),
            shopping_suggestions: Arc::default(),
            export_lane: Arc::default(),
            syncs: Arc::default(),
            git_imports: Arc::default(),
        }
    }

    /// Clone the repo if needed and index it (full on first start). Every step that touches
    /// the clone runs under the cross-process repository lock, so a second process (CLI,
    /// `mcp-stdio`) starting while another is mid-write waits for that write to finish.
    ///
    /// When the fetch fails but a usable clone exists (the remote is unreachable, e.g. Forgejo
    /// restarting during a deploy), the clone's current remote-tracking head (the last fetched
    /// remote state) is indexed instead, so the instance becomes ready and serves the last
    /// known recipes. `/ready` then reports the remote as unreachable (`degraded: true`), writes
    /// fail with `not_saved` until the remote is back, and [`AppService::retry_startup_sync`]
    /// keeps fetching with a short backoff. Fails only when there is no usable clone (or the
    /// database is unusable).
    pub async fn init_repo(&self) -> AppResult<SyncReport> {
        self.set_startup("fetching", None);
        if let Err(e) = self.ensure_clone().await {
            self.set_startup("retrying", None);
            return Err(e);
        }
        match self.sync_inner(false, "startup").await {
            Ok(r) => {
                self.set_startup("done", None);
                Ok(r)
            }
            Err(e) if self.remote_unreachable() => {
                tracing::warn!(error = %e, "cannot reach the recipe repository at startup; indexing the last fetched state of the local clone");
                self.set_startup("indexing_local_clone", None);
                match self.index_local_clone().await {
                    Ok(r) => {
                        tracing::warn!(head = %r.new_head, "serving the last fetched repository state; writes fail until the remote is reachable again");
                        self.set_startup("retrying", None);
                        Ok(r)
                    }
                    Err(e2) => {
                        tracing::error!(error = %e2, "indexing the local clone failed too");
                        self.set_startup("retrying", None);
                        Err(e)
                    }
                }
            }
            Err(e) => {
                self.set_startup("retrying", None);
                Err(e)
            }
        }
    }

    /// Index the clone's remote-tracking head as of the last successful fetch, without
    /// fetching (unpushed leftovers are preserved under `refs/simmer/orphaned/` first,
    /// as in a sync). Under the repository lock.
    pub async fn index_local_clone(&self) -> AppResult<SyncReport> {
        let repo = self.git.lock().await?;
        repo.reset_to_fetched_remote().await?;
        let r = self.reindex_locked(&repo, false).await?;
        drop(repo);
        let mut m = self.meta.lock().unwrap();
        m.last_sync_at = Some(Utc::now());
        m.last_trigger = Some("startup-local".into());
        m.last_report = Some(r.clone());
        Ok(r)
    }

    /// After a failed (or degraded) startup: try [`AppService::init_repo`]'s fetch-and-index
    /// again with a short exponential backoff (`first`, doubling, capped at `cap`) until it
    /// succeeds, instead of waiting for the regular poll interval. Returns the number of
    /// attempts it took. `serve` runs it in the background; the regular poller keeps running.
    pub async fn retry_startup_sync(&self, first: Duration, cap: Duration) -> u32 {
        let mut delay = first.max(Duration::from_millis(1));
        let mut attempts = 0u32;
        loop {
            {
                let mut m = self.meta.lock().unwrap();
                m.startup_state = Some("retrying".into());
                m.startup_next_retry_secs = Some(delay.as_secs().max(1));
            }
            tokio::time::sleep(delay).await;
            attempts += 1;
            self.meta.lock().unwrap().startup_attempts += 1;
            let res = match self.ensure_clone().await {
                Ok(()) => self.sync_inner(false, "startup-retry").await,
                Err(e) => Err(e),
            };
            match res {
                Ok(r) => {
                    tracing::info!(attempts, head = %r.new_head, "startup sync succeeded; the remote is reachable");
                    self.set_startup("done", None);
                    return attempts;
                }
                Err(e) => tracing::warn!(attempts, error = %e, retry_in_secs = (delay * 2).min(cap).as_secs(), "startup sync failed; retrying"),
            }
            delay = (delay * 2).min(cap);
        }
    }

    fn set_startup(&self, state: &str, next: Option<u64>) {
        let mut m = self.meta.lock().unwrap();
        m.startup_state = Some(state.into());
        m.startup_next_retry_secs = next;
    }

    /// Whether the last fetch from the remote failed.
    pub fn remote_unreachable(&self) -> bool {
        self.meta.lock().unwrap().remote_error.is_some()
    }

    /// Record the result of a fetch from the remote (for readiness and sync status).
    pub(crate) fn note_fetch(&self, res: &AppResult<()>) {
        let mut m = self.meta.lock().unwrap();
        match res {
            Ok(()) => {
                m.remote_detail = None;
                if m.remote_error.take().is_some() {
                    tracing::info!("the recipe repository is reachable again");
                }
            }
            Err(e) => {
                // `/ready` and `/api/sync/status` are open to everyone: they get a fixed text, and
                // git's own (the remote's host, ssh user, paths) goes to the log, once when the
                // remote becomes unreachable and again only when the text changes
                let detail = e.to_string();
                if m.remote_detail.as_deref() != Some(detail.as_str()) {
                    tracing::warn!(error = %detail, "cannot reach the recipe repository");
                }
                let since = m.remote_error.as_ref().map(|(_, t)| *t).unwrap_or_else(Utc::now);
                m.remote_error = Some((REMOTE_UNREACHABLE.to_string(), since));
                m.remote_detail = Some(detail);
            }
        }
    }

    /// First start with a local repository (`REPO_URL=file://...`): create it, or give an
    /// empty one its first commit, under the repository lock
    /// ([`LockedRepo::bootstrap_local_remote`]). [`Self::ensure_clone`] does this too; `main`
    /// calls it on its own first, because its error (the path holds something that is not a
    /// git repository) will not go away by retrying and must stop the start.
    pub async fn prepare_local_repo(&self) -> AppResult<crate::git::LocalRemote> {
        let repo = self.git.lock().await?;
        repo.bootstrap_local_remote().await
    }

    /// Clone the repository if it is missing (under the repository lock), after creating a
    /// local repository that does not exist yet. Does not fetch, reset or index.
    pub async fn ensure_clone(&self) -> AppResult<()> {
        let repo = self.git.lock().await?;
        repo.ensure_clone().await
    }

    /// Caller identity of this process when it serves MCP over stdio: `MCP_STDIO_ACTOR`, or
    /// `stdio:<unix user>` by default. Single line, at most 200 bytes. Mutation code passes it
    /// as the actor/caller for commit attribution of stdio writes.
    pub fn stdio_actor(&self) -> &str {
        &self.cfg.security.stdio_actor
    }

    // ----- health / version --------------------------------------------------

    /// Liveness: cheap, touches no dependency, and answers 200 whenever the process is up.
    /// Dependency state (database, clone, index) is in [`AppService::readiness`] (`GET /ready`).
    pub async fn health(&self) -> Value {
        json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
            "commit": env!("SIMMER_GIT_SHA"),
        })
    }

    /// Readiness: can this instance serve reads? Ready means the database answers, the
    /// local clone has a usable HEAD, and an index has been built at least once. Whether
    /// the index has caught up with the last fetched remote head is reported but does not
    /// make the instance unready: it still serves the last indexed state, and treating a
    /// fresh push as "not ready" would flap the instance out of rotation on every push.
    pub async fn readiness(&self) -> (bool, Value) {
        // The ping and the refs at the same time; the index state after both, as before (it is
        // compared with the refs, and a writer moves the refs before it records the index).
        let ping = async { tokio::time::timeout(Duration::from_secs(3), db::ping(&self.pool)).await.map(|r| r.is_ok()).unwrap_or(false) };
        let (db_ok, (local, remote)) = tokio::join!(ping, git_head_and_remote(&self.cfg.repo_dir, &self.cfg.repo_branch));
        let (indexed, stored_ver) = if db_ok {
            match db::get_states(&self.pool, &["indexed_head", "index_format_version"]).await {
                Ok(mut st) => (st.remove("indexed_head"), st.remove("index_format_version")),
                Err(_) => (None, None),
            }
        } else {
            (None, None)
        };
        let version_current = stored_ver.as_deref() == Some(db::INDEX_FORMAT_VERSION.to_string().as_str());
        let target = remote.clone().or_else(|| local.clone());
        let caught_up = indexed.is_some() && indexed == target && version_current;
        let clone_ok = local.is_some();
        let index_ok = indexed.is_some();
        let ready = db_ok && clone_ok && index_ok;
        let (remote_error, remote_since, startup, attempts, next_retry) = {
            let m = self.meta.lock().unwrap();
            (
                m.remote_error.as_ref().map(|(e, _)| e.clone()),
                m.remote_error.as_ref().map(|(_, t)| *t),
                m.startup_state.clone(),
                m.startup_attempts,
                m.startup_next_retry_secs,
            )
        };
        // ready but serving the last fetched state while the remote cannot be reached
        let degraded = ready && remote_error.is_some();
        let status = if degraded {
            "degraded"
        } else if ready {
            "ready"
        } else if !db_ok {
            "database_unavailable"
        } else if matches!(startup.as_deref(), Some("fetching" | "indexing" | "indexing_local_clone")) || (clone_ok && !index_ok && remote_error.is_none()) {
            "indexing"
        } else {
            "not_ready"
        };
        (
            ready,
            json!({
                "ready": ready,
                "status": status,
                "degraded": degraded,
                "version": env!("CARGO_PKG_VERSION"),
                // the build commit, as in /health, so a deploy check can ask one endpoint
                // "is the new release up AND ready" (scripts/lib/release-lib.sh wait_healthy)
                "commit": env!("SIMMER_GIT_SHA"),
                "checks": {
                    "database": { "ok": db_ok },
                    "clone": { "ok": clone_ok, "head": local, "remote_head": remote },
                    "index": {
                        "ok": index_ok,
                        "indexed_head": indexed,
                        "caught_up": caught_up,
                        "format_version": db::INDEX_FORMAT_VERSION,
                        "stored_format_version": stored_ver,
                    },
                    // reachability of the Git remote; not part of `ready` (reads work without
                    // it), but writes fail while it is unreachable
                    "remote": {
                        "ok": remote_error.is_none(),
                        "error": remote_error,
                        "unreachable_since": remote_since,
                    },
                },
                "startup": {
                    "state": startup,
                    "attempts": attempts,
                    "next_retry_secs": next_retry,
                },
            }),
        )
    }

    pub fn version(&self) -> Value {
        json!({
            "name": env!("CARGO_PKG_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "commit": env!("SIMMER_GIT_SHA"),
            "commit_short": env!("SIMMER_GIT_SHA_SHORT"),
            "dirty": env!("SIMMER_GIT_DIRTY"),
            "build_time": env!("SIMMER_BUILD_TIME"),
            "repo": self.cfg.repo_full_name,
            "branch": self.cfg.repo_branch,
            "recipes_dir": if self.cfg.recipes_subdir.is_empty() { "/" } else { self.cfg.recipes_subdir.as_str() },
        })
    }

    // ----- reading --------------------------------------------------------------

    pub async fn list_recipes(&self, mut q: ListQuery) -> AppResult<RecipeList> {
        if !self.resolve_adapted_from(&mut q).await? {
            return Ok(db::empty_list(&q));
        }
        db::list_recipes(&self.pool, &q).await
    }

    pub async fn get_recipe(&self, reference: &str) -> AppResult<RecipeDetail> {
        let path = db::resolve(&self.pool, reference).await?;
        self.detail_at(&path).await
    }

    /// The detail of the indexed recipe at `path`, with what the index row alone cannot say
    /// (`adapted_from`). Every read of a whole recipe goes through here, saves included.
    pub(crate) async fn detail_at(&self, path: &str) -> AppResult<RecipeDetail> {
        let mut detail = db::get_detail(&self.pool, path).await?;
        detail.adapted_from = self.adapted_from(detail.adapted_from_id).await;
        Ok(detail)
    }

    /// The recipe a variation was adapted from: `id` is the index column `recipes.adapted_from`
    /// (the front matter key `adapted_from` when it is a UUID other than the recipe's own id,
    /// [`crate::draft::adapted_from_id`]), resolved like any id. A recipe that is gone or a
    /// failed lookup is `None`: the provenance line is a courtesy, never a reason for an error.
    async fn adapted_from(&self, id: Option<uuid::Uuid>) -> Option<crate::models::RecipeLink> {
        let path = db::resolve(&self.pool, &id?.to_string()).await.ok()?;
        db::recipe_links(&self.pool, std::slice::from_ref(&path)).await.ok()?.remove(&path)
    }

    /// `q.adapted_from` as the id the index column holds. An id is taken as it is (its recipe
    /// may be gone: its variations still count); a path or slug is resolved, and one that names
    /// no recipe matches nothing (`Ok(false)`). Other resolve errors (an ambiguous slug) are
    /// returned.
    async fn resolve_adapted_from(&self, q: &mut ListQuery) -> AppResult<bool> {
        let Some(r) = q.adapted_from.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            q.adapted_from = None;
            return Ok(true);
        };
        if let Ok(id) = uuid::Uuid::parse_str(r) {
            q.adapted_from = Some(id.hyphenated().to_string());
            return Ok(true);
        }
        let path = match db::resolve(&self.pool, r).await {
            Ok(p) => p,
            Err(AppError::NotFound(_)) => return Ok(false),
            Err(e) => return Err(e),
        };
        match db::recipe_links(&self.pool, std::slice::from_ref(&path)).await?.remove(&path) {
            Some(link) => {
                q.adapted_from = Some(link.id.hyphenated().to_string());
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// `.cook` text for one recipe. `normalize` re-generates it from the parsed model.
    pub async fn get_cook(&self, reference: &str, normalize: bool) -> AppResult<(String, String)> {
        let path = db::resolve(&self.pool, reference).await?;
        let s = db::get_stored(&self.pool, &path).await?;
        if normalize {
            let r = cooklang::parse(&s.source_text);
            Ok((s.path, cooklang::write(&r)))
        } else {
            Ok((s.path, s.source_text))
        }
    }

    /// Every indexed recipe as `{path, content}`, from the index only (never the clone or its
    /// work tree). Only paths that pass [`safe_rel_path`] are returned (the indexer never
    /// stores others; this is a second check so an export can never name a path outside its
    /// target).
    pub async fn export_json(&self) -> AppResult<Vec<ExportFile>> {
        Ok(db::all_stored(&self.pool)
            .await?
            .into_iter()
            .filter(|s| {
                let ok = safe_rel_path(&s.path).is_ok();
                if !ok {
                    tracing::warn!(path = %s.path, "export: skipping an indexed path that is not a safe relative path");
                }
                ok
            })
            .map(|s| ExportFile { path: s.path, content: s.source_text })
            .collect())
    }

    /// Write the JSON download incrementally. The count comes last so the rows and
    /// count come from one snapshot, even when an unsafe path has to be skipped.
    pub async fn export_json_into<W: Write + Send + 'static>(&self, out: W) -> AppResult<W> {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<db::StoredRecipe>(2);
        let writer = crate::blocking::start(&crate::blocking::ARCHIVE, move || {
            let mut out = std::io::BufWriter::new(out);
            out.write_all(br#"{"files":["#)?;
            let mut count = 0usize;
            while let Some(row) = rx.blocking_recv() {
                if safe_rel_path(&row.path).is_err() {
                    tracing::warn!(path = %row.path, "export: skipping an indexed path that is not a safe relative path");
                    continue;
                }
                if count != 0 {
                    out.write_all(b",")?;
                }
                let file = ExportFile { path: row.path, content: row.source_text };
                serde_json::to_writer(&mut out, &file).map_err(std::io::Error::from)?;
                count += 1;
            }
            write!(out, r#"],"count":{count}}}"#)?;
            out.into_inner().map_err(|e| AppError::from(e.into_error()))
        }).await?;
        let fed = db::stream_stored(&self.pool, tx).await;
        let written = writer.join().await?;
        fed?;
        written
    }

    /// The most references one selection export (`POST /api/backup/export`, the MCP tool
    /// `recipes_export`) may name.
    pub const SELECTION_MAX: usize = 500;

    /// The repository paths of the recipes `refs` names (ids, slugs or paths), resolved in
    /// the index, in path order without repeats. An unknown or ambiguous reference fails the
    /// whole request, naming it. More than [`Self::SELECTION_MAX`] references are refused
    /// before any is looked up; a reference given twice is looked up once.
    pub async fn resolve_selection(&self, refs: &[String]) -> AppResult<Vec<String>> {
        if refs.len() > Self::SELECTION_MAX {
            return Err(AppError::BadRequest(format!("at most {} recipes in one export; this request names {}", Self::SELECTION_MAX, refs.len())));
        }
        // one database query per reference (a reference may be an id, a slug or a path), so
        // the list is capped above and repeats are dropped first
        let wanted: std::collections::BTreeSet<&str> = refs.iter().map(|r| r.trim()).filter(|r| !r.is_empty()).collect();
        let mut paths = std::collections::BTreeSet::new();
        for r in wanted {
            paths.insert(db::resolve(&self.pool, r).await?);
        }
        if paths.is_empty() {
            return Err(AppError::BadRequest("name at least one recipe (`recipes`: ids, slugs or paths)".into()));
        }
        Ok(paths.into_iter().collect())
    }

    /// [`Self::export_json`] for the recipes `refs` names only.
    pub async fn export_json_selected(&self, refs: &[String]) -> AppResult<Vec<ExportFile>> {
        let wanted = self.resolve_selection(refs).await?;
        // only the selected recipes are read, with the same path check as `export_json`
        Ok(db::stored_by_paths(&self.pool, &wanted)
            .await?
            .into_iter()
            .filter(|s| {
                let ok = safe_rel_path(&s.path).is_ok();
                if !ok {
                    tracing::warn!(path = %s.path, "export: skipping an indexed path that is not a safe relative path");
                }
                ok
            })
            .map(|s| ExportFile { path: s.path, content: s.source_text })
            .collect())
    }

    /// Write every indexed recipe below `dir` (the `export-dir` command). Reads the index
    /// only: the clone is not fetched, reset or locked. Refuses to write through a symbolic
    /// link inside `dir`. Returns the number of files written.
    pub async fn export_to_dir(&self, dir: &Path) -> AppResult<usize> {
        let files = self.export_json().await?;
        tokio::fs::create_dir_all(dir).await?;
        for f in &files {
            ensure_no_symlink(dir, &f.path)?;
            let p = dir.join(safe_rel_path(&f.path)?);
            if let Some(parent) = p.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            ensure_no_symlink(dir, &f.path)?;
            tokio::fs::write(&p, &f.content).await?;
        }
        Ok(files.len())
    }

    /// The zip export (`GET /api/export`) in memory. The route writes it to a temporary file
    /// instead ([`Self::export_zip_into`]).
    pub async fn export_zip(&self) -> AppResult<Vec<u8>> {
        Ok(self.export_zip_into(std::io::Cursor::new(Vec::new())).await?.into_inner())
    }

    /// Write the zip export into `out`: every indexed recipe (Deflate, in path order), then the
    /// picture files they reference with their thumbnails at their repository paths (stored,
    /// they are compressed already; docs/IMAGES.md), in path order.
    ///
    /// The archive is written on the blocking pool under a permit of
    /// [`crate::blocking::ARCHIVE`] (at most two exports or backup archives at once); no lock
    /// is held (the index and Git objects are read, the clone is not locked). The writer
    /// compresses the texts and collects their picture references; the pictures are then read
    /// one at a time through the blob pool and handed to the writer over a channel of two, so
    /// at most a few pictures are in memory at once. When the request is dropped, the feeding
    /// stops, the writer finishes with what it has (blocking work is not cancelled) and its
    /// result is thrown away. A panic in the writer is raised again here.
    pub async fn export_zip_into<W: Write + std::io::Seek + Send + 'static>(&self, out: W) -> AppResult<W> {
        let files = self.export_json().await?;
        let (refs_tx, refs_rx) = tokio::sync::oneshot::channel::<HashSet<String>>();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<(String, axum::body::Bytes)>(2);
        let writer = crate::blocking::start(&crate::blocking::ARCHIVE, move || -> AppResult<W> {
            let zip_err = |e: zip::result::ZipError| AppError::Internal(format!("zip: {e}"));
            let mut zip = zip::ZipWriter::new(std::io::BufWriter::with_capacity(64 * 1024, out));
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            let mut refs: HashSet<String> = HashSet::new();
            for f in files {
                zip.start_file(f.path.as_str(), opts).map_err(zip_err)?;
                zip.write_all(f.content.as_bytes())?;
                refs.extend(crate::images::pictures_of_text(&f.content).all());
            }
            let _ = refs_tx.send(refs);
            // referenced picture files at their repository paths (docs/IMAGES.md); already compressed
            let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            while let Some((path, bytes)) = rx.blocking_recv() {
                zip.start_file(path, stored).map_err(zip_err)?;
                zip.write_all(&bytes)?;
            }
            let buf = zip.finish().map_err(zip_err)?;
            buf.into_inner().map_err(|e| AppError::from(e.into_error()))
        })
        .await?;
        let feed = async {
            // no references: the writer stopped early (its error is reported below)
            let Ok(refs) = refs_rx.await else { return Ok(()) };
            for (path, sha) in self.export_picture_files(&refs).await? {
                if let Some(b) = self.blobs.read(&sha, crate::images::MAX_PICTURE_BLOB_BYTES, false).await?
                    && tx.send((path, b)).await.is_err()
                {
                    break; // the writer stopped
                }
            }
            Ok::<(), AppError>(())
        };
        let fed = feed.await;
        drop(tx);
        let written = writer.join().await?;
        fed?;
        written
    }

    // ----- git + index plumbing ------------------------------------------------------

    /// Index whatever changed between the last indexed commit and HEAD (or everything).
    /// The caller holds the repository lock. The work is the same as in [`Self::sync_inner`]
    /// (plan, read blobs by sha, apply in one transaction); the lock is simply held throughout.
    async fn reindex_locked(&self, repo: &LockedRepo<'_>, full: bool) -> AppResult<SyncReport> {
        for _ in 0..5 {
            match self.plan_locked(repo, full, None).await? {
                Planned::UpToDate(r) => return Ok(r),
                Planned::Work(plan) => {
                    if let Some(r) = self.apply_plan(&plan).await? {
                        return Ok(r);
                    }
                }
            }
            tracing::info!("index marker moved while indexing; planning again");
        }
        Err(AppError::Internal("the index marker kept moving during reindex; try again".into()))
    }

    /// Decide what to index. Needs the repository lock only for the short git reads
    /// (HEAD, tree listing, ancestry check, diff); nothing is read from the working tree.
    /// `head`: HEAD as the caller just read it under the same lock (read here when `None`).
    async fn plan_locked(&self, repo: &LockedRepo<'_>, full_requested: bool, head: Option<String>) -> AppResult<Planned> {
        let head = match head {
            Some(h) => h,
            None => repo.head().await?,
        };
        let base = db::get_state(&self.pool, "indexed_head").await?;
        let base_version = db::get_state(&self.pool, "index_format_version").await?;
        let current = db::INDEX_FORMAT_VERSION.to_string();
        let version_ok = base_version.as_deref() == Some(current.as_str());
        if !full_requested && version_ok && base.as_deref() == Some(head.as_str()) {
            return Ok(Planned::UpToDate(SyncReport { old_head: base, new_head: head, ..Default::default() }));
        }
        let (tree, picture_tree) = repo.ls_tree_index(&head).await?;
        let mut reason: Option<String> = None;
        let mut changes: Vec<Change> = vec![];
        if !full_requested {
            if base.is_none() {
                reason = Some("no indexed commit yet".into());
            } else if !version_ok {
                reason = Some(format!(
                    "index format version changed ({} -> {current})",
                    base_version.as_deref().unwrap_or("none")
                ));
            } else {
                let b = base.as_deref().unwrap_or_default();
                if !is_ancestor(repo.dir(), b, &head).await? {
                    reason = Some(format!("indexed commit {b} is not an ancestor of {head} (history rewritten, or unknown to the clone)"));
                } else {
                    match repo.diff_names(b, &head).await {
                        Ok(c) => changes = c,
                        Err(e) => reason = Some(format!("cannot diff from the indexed commit: {e}")),
                    }
                }
            }
        }
        if let Some(r) = &reason {
            tracing::warn!(reason = %r, "full index reconciliation");
        }
        let full = full_requested || reason.is_some();
        // `image_files` follows the indexed commit; an incremental step that changed nothing
        // under images/ leaves it as it is
        let pictures = (full || changes.iter().any(|c| crate::images::is_under_images_dir(c.path()))).then_some(picture_tree);
        let taxonomy_changed = full || changes.iter().any(|c| c.path() == crate::taxonomy::DEFINITIONS_PATH);
        let work: Vec<(String, Option<TreeEntry>)> = if full {
            let mut v: Vec<_> = tree.iter().map(|(p, e)| (p.clone(), Some(e.clone()))).collect();
            v.sort_by(|a, b| a.0.cmp(&b.0));
            v
        } else {
            changes
                .into_iter()
                .filter_map(|c| match c {
                    Change::Added(p) | Change::Modified(p) if p.ends_with(".cook") => {
                        let sha = tree.get(&p).cloned();
                        Some((p, sha))
                    }
                    Change::Deleted(p) if p.ends_with(".cook") => Some((p, None)),
                    _ => None,
                })
                .collect()
        };
        Ok(Planned::Work(IndexPlan {
            head,
            base,
            base_version,
            full,
            force: full_requested || !version_ok,
            full_reason: reason,
            tree,
            pictures,
            work,
            taxonomy_changed,
        }))
    }

    /// Read the planned blobs by sha (no repository lock needed) and write the projection
    /// in one transaction, advancing `indexed_head` to exactly the planned commit. Returns
    /// `None` without writing if another writer moved the marker since the plan was made.
    async fn apply_plan(&self, plan: &IndexPlan) -> AppResult<Option<SyncReport>> {
        let max = self.cfg.security.index_max_file_bytes;
        // Only regular files within the size limit at safe paths are read at all; the size
        // comes from the tree listing, so an oversized blob is never loaded.
        let mut shas: Vec<String> = plan
            .work
            .iter()
            .filter_map(|(p, e)| e.as_ref().filter(|e| pre_index_problem(p, e, max).is_none()).map(|e| e.sha.clone()))
            .collect();
        shas.sort();
        shas.dedup();
        // the tree listing's sizes were checked above; the cap holds git to them
        let blobs = read_blobs_capped(&self.cfg.repo_dir, &shas, max, OverCap::Fail).await?;
        // picture files at the planned commit (docs/IMAGES.md); headers of new blobs only
        let pictures = match &plan.pictures {
            None => None,
            Some(entries) => {
                let known = {
                    let mut conn = db::acquire(&self.pool).await?;
                    db::image_files(&mut conn).await?
                };
                // a forced run (new format version) reads every header again: rows written
                // under an older rule are not reused
                let reusable = if plan.force { HashMap::new() } else { known.clone() };
                let rows = images::picture_rows(&self.blobs, entries, &reusable, self.cfg.images.readers).await?;
                Some((known, rows))
            }
        };

        // the Git history lookups of `report_lost_ids`, so that the transaction does not wait
        // for them
        self.prefetch_lost_ids(plan, &blobs, max).await?;
        // the definitions file, read here for the same reason when the run changes it (and
        // in legacy mode, where it is projected on every run)
        let taxonomy_state = if plan.taxonomy_changed || db::get_state(&self.pool, crate::taxonomy::STATE_SOURCE).await?.as_deref() != Some("file") {
            Some(crate::taxonomy::read_at(&self.cfg.repo_dir, &plan.head).await?)
        } else {
            None
        };

        let mut tx = db::begin(&self.pool).await?;
        db::lock_index(&mut tx).await?;
        let cur_base = db::get_state_conn(&mut tx, "indexed_head").await?;
        let cur_version = db::get_state_conn(&mut tx, "index_format_version").await?;
        if cur_base != plan.base || cur_version != plan.base_version {
            return Ok(None); // dropping the transaction rolls it back
        }
        let mut rep = SyncReport {
            full: plan.full,
            old_head: plan.base.clone(),
            new_head: plan.head.clone(),
            full_reason: plan.full_reason.clone(),
            ..Default::default()
        };
        if plan.full {
            // a full run decides identity conflicts from Git afresh (also after a history rewrite)
            crate::identity::clear_winner_cache();
        }
        // the labels of the paths this incremental run touches, before it touches them: the
        // display names are chosen again only when some label use changed
        let touched_paths: Vec<String> = plan.work.iter().map(|(p, _)| p.clone()).collect();
        let labels_before = if plan.full || plan.force { None } else { Some(db::labels_of_paths(&mut tx, &touched_paths).await?) };
        // Moves (incremental only): a file with a persistent id that left one path and arrived
        // at another keeps its row (same id, new path, child rows follow); a swap is two moves.
        let (force_paths, unnormalised_moves) = if plan.full { Default::default() } else { self.apply_moves(&mut tx, plan, &blobs, max).await? };
        // the rows of every path to index, in one read (after the moves, which change them)
        let to_index: Vec<String> = plan.work.iter().filter(|(_, e)| e.is_some()).map(|(p, _)| p.clone()).collect();
        let prior = db::prior_rows(&mut tx, &to_index).await?;
        let ctx = IndexCtx { dir: &self.cfg.repo_dir, head: &plan.head, force: plan.force, force_paths: &force_paths, prior: &prior };
        if plan.force {
            // every recipe is written again below and adds its words: the vocabulary of the
            // search box (db::search_words) is rebuilt, without the words of removed recipes
            db::search_words::clear(&mut tx).await?;
        }
        // the words of every recipe written, added to the vocabulary once, after the loop
        let mut words = db::search_words::Vocabulary::default();
        for (path, entry) in &plan.work {
            match entry {
                None => {
                    if db::delete_by_path(&mut tx, path).await? {
                        rep.deleted += 1;
                    }
                }
                Some(e) => {
                    if let Some((class, msg)) = pre_index_problem(path, e, max) {
                        // never served: drop any earlier row for this path, keep a diagnostic
                        if db::delete_by_path(&mut tx, path).await? {
                            rep.deleted += 1;
                        }
                        let fail = db::Failure { path, blob_sha: &e.sha, class, message: &msg, raw_source: None };
                        record_failure(&mut tx, &mut rep, &ctx, &fail).await?;
                        continue;
                    }
                    let bytes = blobs
                        .get(&e.sha)
                        .ok_or_else(|| AppError::Git(format!("blob {} for {path} was not read from the clone", e.sha)))?;
                    index_blob(&mut tx, &mut rep, &ctx, &mut words, path, &e.sha, bytes).await?;
                }
            }
        }
        words.write(&mut tx).await?;
        if plan.full {
            for p in db::all_paths(&mut tx).await? {
                if !plan.tree.contains_key(&p) && db::delete_by_path(&mut tx, &p).await? {
                    rep.deleted += 1;
                }
            }
            for p in db::diagnostic_paths(&mut tx).await? {
                if !plan.tree.contains_key(&p) {
                    db::delete_diagnostic(&mut tx, &p).await?;
                }
            }
        }
        let labels_changed = match &labels_before {
            None => true,
            Some(before) => *before != db::labels_of_paths(&mut tx, &touched_paths).await?,
        };
        // --- taxonomy hook (src/taxonomy.rs): definitions file -> tags.declared
        crate::taxonomy::index_definitions_read(&mut tx, &self.cfg.repo_dir, &plan.head, taxonomy_state, labels_changed).await?;
        // --- end taxonomy hook
        let touched: HashSet<String> = plan.work.iter().map(|(p, _)| p.clone()).collect();
        ids::recompute_identity(&mut tx, &self.cfg.repo_dir, &plan.head, (!plan.full).then_some(&touched), &mut rep).await?;
        for (from, to, old_id) in &unnormalised_moves {
            let new_id = db::recipe_id(to);
            let message = format!(
                "this recipe has no persistent id and was moved from {from}, so its path-derived id changed from {old_id} to {new_id} \
                 and links to the old id no longer resolve; normalise it (POST /api/recipes/{{id}}/normalize-id) \
                 so future moves keep its id"
            );
            rep.errors.push(format!("{to}: info: {message}"));
            let still_unnormalised = db::is_unnormalised(&mut tx, to).await?;
            if still_unnormalised {
                let d = db::IdentityDiag {
                    path: to.clone(),
                    class: db::IDDIAG_MOVED_UNNORMALISED,
                    severity: "info",
                    recipe_id: Some(new_id),
                    paths: vec![from.clone(), to.clone()],
                    winner: None,
                    message,
                };
                db::insert_identity_diagnostic(&mut tx, &d, &plan.head).await?;
            }
        }
        self.report_lost_ids(&mut tx, &plan.head, &mut rep).await?;
        db::cleanup_orphan_tags(&mut tx).await?;
        if let Some((known, rows)) = &pictures {
            db::update_image_files(&mut tx, known, rows).await?;
        }
        // the HTTP validators of the index endpoints change with every index write (src/routes/etag.rs)
        db::bump_index_generation(&mut tx).await?;
        db::set_state(&mut tx, "indexed_head", &plan.head).await?;
        db::set_state(&mut tx, "index_format_version", &db::INDEX_FORMAT_VERSION.to_string()).await?;
        db::set_state(&mut tx, "last_indexed_at", &Utc::now().to_rfc3339()).await?;
        db::commit(tx).await?;
        if plan.full || rep.added + rep.updated + rep.deleted > db::ANALYZE_AFTER_ROWS {
            // fresh planner statistics; the index is written already, so a failure only logs
            if let Err(e) = db::analyze(&self.pool).await {
                tracing::warn!(error = %e, "ANALYZE after reindex failed");
            }
        }
        Ok(Some(rep))
    }

    /// Report every file that carried a persistent `id` earlier in its history and has none
    /// now (an `id_lost` identity diagnostic with the old id). The likeliest cause is an edit
    /// saved by an older release, which drops the `id` line when it saves a structured edit
    /// (docs/OPERATIONS.md, rollback). Such a file is addressed by its path-derived id until it
    /// is repaired. Derived from the indexed rows and Git history only, so an incremental run
    /// and a rebuild agree. Only runs while some files have persistent ids and others do not
    /// (never before the id migration, and not once every file has an id again).
    ///
    /// Runs inside the index transaction. The Git lookups (`last_removed_id`) were made before
    /// it by [`Self::prefetch_lost_ids`] and are read from `LOST_ID_CACHE`; a file that the
    /// prediction missed is looked up here, as before.
    async fn report_lost_ids(&self, tx: &mut db::Conn, head: &str, rep: &mut SyncReport) -> AppResult<()> {
        let rows = db::unnormalised_rows(&mut *tx).await?;
        if rows.is_empty() {
            return Ok(());
        }
        let any_persistent = db::any_persistent_id(&mut *tx).await?;
        if !any_persistent {
            return Ok(());
        }
        for (path, blob, now_id) in rows.iter().take(LOST_ID_MAX_FILES) {
            let key = (self.cfg.repo_dir.to_string_lossy().to_string(), path.clone(), blob.clone());
            let cached = LOST_ID_CACHE.lock().unwrap().get(&key).cloned();
            let found = match cached {
                Some(f) => f,
                None => {
                    let f = last_removed_id(&self.cfg.repo_dir, head, path).await;
                    LOST_ID_CACHE.lock().unwrap().insert(key, f.clone());
                    f
                }
            };
            let Some((old_id, commit)) = found else { continue };
            let repair = if old_id == *now_id {
                "normalise it to write the same id back (POST /api/recipes/{path}/normalize-id, or `simmer assign-ids`)".to_string()
            } else {
                format!(
                    "links to the old id no longer resolve; restore the line `id: {old_id}` in its front matter with a commit in the repository \
                     (an edit through the API cannot add an id), or accept the change by normalising it (POST /api/recipes/{{path}}/normalize-id)"
                )
            };
            let message = format!(
                "this file carried the persistent recipe id {old_id} until commit {short}, which removed the `id` line (an edit saved by an \
                 older release does this); it is now addressed by its path-derived id {now_id}. To repair it, {repair}",
                short = &commit[..commit.len().min(12)]
            );
            rep.errors.push(format!("{path}: warning: {message}"));
            let d = db::IdentityDiag {
                path: path.clone(),
                class: IDDIAG_ID_LOST,
                severity: "warning",
                recipe_id: Some(old_id),
                paths: vec![path.clone()],
                winner: None,
                message,
            };
            db::insert_identity_diagnostic(&mut *tx, &d, head).await?;
        }
        Ok(())
    }

    /// Make the `last_removed_id` lookups that [`Self::report_lost_ids`] will need, before the
    /// index transaction starts, and keep them in `LOST_ID_CACHE` (cleared first on a full
    /// run, as `report_lost_ids` did). The files are predicted from the rows as they are now
    /// (read without the index lock) and the plan: an id-less row the run does not touch, or
    /// a file the run indexes that declares no valid id; nothing when no file has, or will
    /// have, a persistent id. A wrong prediction (a concurrent writer, a file the database
    /// refuses) costs at most a lookup that is not used, or one made inside the transaction.
    /// A lookup reads only Git objects reachable from the planned commit, which do not change.
    async fn prefetch_lost_ids(&self, plan: &IndexPlan, blobs: &HashMap<String, Vec<u8>>, max: u64) -> AppResult<()> {
        if plan.full {
            LOST_ID_CACHE.lock().unwrap().clear();
        }
        let (rows, mut persistent) = {
            let mut conn = db::acquire(&self.pool).await?;
            (db::unnormalised_rows(&mut conn).await?, db::any_persistent_id(&mut conn).await?)
        };
        let mut candidates: std::collections::BTreeMap<String, String> = rows.into_iter().map(|(p, blob, _)| (p, blob)).collect();
        if plan.full {
            candidates.retain(|p, _| plan.tree.contains_key(p));
        }
        for (path, entry) in &plan.work {
            candidates.remove(path);
            let Some(e) = entry.as_ref().filter(|e| pre_index_problem(path, e, max).is_none()) else { continue };
            let Some(text) = blobs.get(&e.sha).and_then(|b| std::str::from_utf8(b).ok()).filter(|t| !t.contains('\0')) else { continue };
            match crate::identity::declared_id(text) {
                crate::identity::DeclaredId::Valid(_) => persistent = true,
                _ => {
                    candidates.insert(path.clone(), e.sha.clone());
                }
            }
        }
        if !persistent {
            return Ok(());
        }
        let repo = self.cfg.repo_dir.to_string_lossy().to_string();
        for (path, blob) in candidates.into_iter().take(LOST_ID_MAX_FILES) {
            let key = (repo.clone(), path, blob);
            if LOST_ID_CACHE.lock().unwrap().contains_key(&key) {
                continue;
            }
            let found = last_removed_id(&self.cfg.repo_dir, &plan.head, &key.1).await;
            LOST_ID_CACHE.lock().unwrap().insert(key, found);
        }
        Ok(())
    }

    /// Match the persistent ids of the files that left and arrived in this incremental step
    /// ([`crate::identity::match_moves`]) and move their rows before the files are indexed.
    /// Returns the destinations (to re-index even if the blob is unchanged, e.g. for the
    /// slug) and the exact-content moves of un-normalised files (old path, new path, old id),
    /// which change the recipe's id and are reported.
    async fn apply_moves(
        &self,
        tx: &mut db::Conn,
        plan: &IndexPlan,
        blobs: &HashMap<String, Vec<u8>>,
        max: u64,
    ) -> AppResult<(HashSet<String>, Vec<(String, String, uuid::Uuid)>)> {
        let paths: Vec<String> = plan.work.iter().map(|(p, _)| p.clone()).collect();
        let old_rows = db::identity_of_paths(tx, &paths).await?;
        let old: Vec<(String, Option<uuid::Uuid>)> = old_rows.iter().map(|(p, id, _)| (p.clone(), *id)).collect();
        let new: Vec<(String, Option<uuid::Uuid>)> = plan
            .work
            .iter()
            .filter_map(|(p, e)| {
                let e = e.as_ref().filter(|e| pre_index_problem(p, e, max).is_none())?;
                let text = blobs.get(&e.sha).and_then(|b| std::str::from_utf8(b).ok())?;
                match crate::identity::declared_id(text) {
                    crate::identity::DeclaredId::Valid(u) => Some((p.clone(), Some(u))),
                    _ => Some((p.clone(), None)),
                }
            })
            .collect();
        let moves = crate::identity::match_moves(&old, &new);
        let mut dests = HashSet::new();
        // two phases, so swaps and chains never collide on the path key
        for (i, (from, _)) in moves.iter().enumerate() {
            db::move_row(tx, from, &format!("//moving/{i}")).await?;
        }
        for (i, (_, to)) in moves.iter().enumerate() {
            db::delete_by_path(tx, to).await?; // whatever was indexed at `to` and did not move away is replaced
            db::move_row(tx, &format!("//moving/{i}"), to).await?;
            dests.insert(to.clone());
        }
        // un-normalised files moved with identical content: their (path-derived) id changes
        let indexed_before: HashSet<&str> = old_rows.iter().map(|(p, _, _)| p.as_str()).collect();
        let mut gone_by_blob: HashMap<&str, Vec<&str>> = HashMap::new();
        for (p, id, blob) in &old_rows {
            if id.is_none() && plan.work.iter().any(|(wp, e)| wp == p && e.is_none()) {
                gone_by_blob.entry(blob.as_str()).or_default().push(p.as_str());
            }
        }
        let mut unnormalised = vec![];
        for (p, e) in &plan.work {
            let Some(e) = e else { continue };
            if indexed_before.contains(p.as_str()) || dests.contains(p) {
                continue;
            }
            if let Some([from]) = gone_by_blob.get(e.sha.as_str()).map(|v| v.as_slice())
                && new.iter().any(|(np, id)| np == p && id.is_none())
            {
                unnormalised.push((from.to_string(), p.clone(), db::recipe_id(from)));
            }
        }
        Ok((dests, unnormalised))
    }

    // ----- sync --------------------------------------------------------------------

    /// `POST /api/sync` and MCP `repo_sync`. A full sync runs only when no other full sync
    /// runs ([`SyncRuns`]); who may ask for one is the transport's decision.
    pub async fn sync(&self, req: SyncRequest) -> AppResult<SyncReport> {
        if !req.full {
            return self.sync_inner(false, "api").await;
        }
        let _one = self.syncs.full.try_lock().map_err(|_| AppError::Conflict(FULL_SYNC_RUNNING.into()))?;
        self.sync_inner(true, "api").await
    }

    /// Fetch, then index. The repository lock is held only to reset the clone to the
    /// remote and plan the work (pin the commit, list its tree, diff); blobs are then read
    /// by sha and the index written without it, so a full reindex does not stall writes
    /// on the repository. If a concurrent writer moves the marker meanwhile, plan again.
    pub async fn sync_inner(&self, full: bool, trigger: &str) -> AppResult<SyncReport> {
        let res = async {
            for _ in 0..3 {
                let plan = {
                    let repo = self.git.lock().await?;
                    self.fetch_tracked(&repo).await?;
                    // returns HEAD; a clone already at the remote is left as it is (a no-op
                    // poll is then fetch, one rev-parse and one status before the index check)
                    let head = repo.reset_to_fetched_remote().await?;
                    match self.plan_locked(&repo, full, Some(head)).await? {
                        Planned::UpToDate(r) => return Ok(r),
                        Planned::Work(p) => p,
                    }
                };
                if let Some(r) = self.apply_plan(&plan).await? {
                    return Ok(r);
                }
                tracing::info!("index marker moved while indexing outside the lock; planning again");
            }
            // keep losing the race: finish under the lock so the sync still completes
            let repo = self.git.lock().await?;
            self.fetch_tracked(&repo).await?;
            repo.reset_to_fetched_remote().await?;
            self.reindex_locked(&repo, full).await
        }
        .await;
        if res.is_ok() {
            let persisted: AppResult<()> = async {
                let mut conn = db::acquire(&self.pool).await?;
                db::set_state(&mut conn, "last_successful_sync_at", &Utc::now().to_rfc3339()).await
            }
            .await;
            if let Err(e) = persisted {
                tracing::warn!(error = %e, "could not record the sync time");
            }
        }
        let mut m = self.meta.lock().unwrap();
        m.last_sync_at = Some(Utc::now());
        m.last_trigger = Some(trigger.to_string());
        match &res {
            Ok(r) => {
                m.last_ok = Some(true);
                m.last_error = None;
                m.last_report = Some(r.clone());
            }
            Err(e) => {
                m.last_ok = Some(false);
                // `/api/sync/status` is open: git stderr and database text stay in the log. A
                // fetch failure's public text is taken as it is: its detail is logged by
                // `note_fetch` and the caller, not again with an error id on every poll.
                m.last_error = Some(match e {
                    AppError::UnavailableDetail { message, .. } => message.clone(),
                    e => e.public_message().0,
                });
            }
        }
        res
    }

    /// Fetch from the remote and record whether it worked ([`Self::note_fetch`]).
    pub(crate) async fn fetch_tracked(&self, repo: &LockedRepo<'_>) -> AppResult<()> {
        repo.verify_ownership().await?;
        let res = repo.fetch().await;
        self.note_fetch(&res);
        res.map_err(|e| AppError::UnavailableDetail { message: REMOTE_UNREACHABLE.into(), detail: e.to_string() })
    }

    /// Sync status. Reads refs and the database only; never waits for the repository lock.
    /// `remote_head` is the remote-tracking ref as of the last fetch.
    pub async fn sync_status(&self) -> AppResult<Value> {
        // The database is read in the same order as always (state, counts, diagnostics), so
        // it can show only what reading it one statement after the other could. The refs are
        // read after the state they are compared with, while the rest of the database is read.
        let mut st = db::get_states(&self.pool, &["indexed_head", "index_format_version", "last_successful_sync_at", "last_indexed_at"]).await?;
        let (indexed, stored_version) = (st.remove("indexed_head"), st.remove("index_format_version"));
        let (last_ok_at, last_indexed_at) = (st.remove("last_successful_sync_at"), st.remove("last_indexed_at"));
        let rest = async {
            let counts = db::count_recipes_and_stale(&self.pool).await?;
            let diagnostics = db::list_diagnostics(&self.pool).await?;
            let identity_diagnostics = db::list_identity_diagnostics(&self.pool).await?;
            AppResult::Ok((counts, diagnostics, identity_diagnostics))
        };
        let ((local, remote), rest) = tokio::join!(git_head_and_remote(&self.cfg.repo_dir, &self.cfg.repo_branch), rest);
        let ((recipes, stale), diagnostics, identity_diagnostics) = rest?;
        let version_current = stored_version.as_deref() == Some(db::INDEX_FORMAT_VERSION.to_string().as_str());
        let target = remote.clone().or_else(|| local.clone());
        let pending = indexed.is_none() || indexed != target || !version_current;
        let m = self.meta.lock().unwrap();
        Ok(json!({
            "repo": self.cfg.repo_full_name,
            "branch": self.cfg.repo_branch,
            "indexed_head": indexed,
            "local_head": local,
            "remote_head": remote,
            "remote_head_known": remote,
            "in_sync": indexed.is_some() && indexed == local,
            "indexing_pending": pending,
            "index_format_version": db::INDEX_FORMAT_VERSION,
            "stored_index_format_version": stored_version,
            "recipes": recipes,
            "stale_recipes": stale,
            "diagnostics": diagnostics,
            "identity_diagnostics": identity_diagnostics,
            "poll_interval_secs": self.cfg.sync_interval_secs,
            "last_successful_sync_at": last_ok_at,
            "last_indexed_at": last_indexed_at,
            "last_sync_at": m.last_sync_at,
            "last_sync_ok": m.last_ok,
            "last_sync_error": m.last_error,
            "last_sync_trigger": m.last_trigger,
            "last_sync_report": m.last_report,
            "remote_reachable": m.remote_error.is_none(),
            "remote_error": m.remote_error.as_ref().map(|(e, _)| e.clone()),
            "remote_unreachable_since": m.remote_error.as_ref().map(|(_, t)| *t),
        }))
    }

    // ----- recipe CRUD: see service/write.rs ------------------------------------------------

    /// Parse and lint a recipe without writing, for an authenticated caller (MCP, bearer,
    /// logged-in web user): text up to `MAX_RECIPE_BYTES`. See [`Self::preview_recipe_for`].
    pub async fn preview_recipe(&self, req: PreviewRequest) -> AppResult<RecipePreview> {
        self.preview_recipe_for(req, false).await
    }

    /// Parse and lint a recipe without writing. Used by the web editor live preview.
    ///
    /// Cost bounds (the preview is open to anonymous callers): the text is limited before anything is parsed
    /// (`PREVIEW_MAX_BYTES` for an `anonymous` caller, `MAX_RECIPE_BYTES` otherwise), the
    /// parsing and linting run on the bounded lane [`crate::blocking::COMPUTE`] (never on an
    /// async worker), anonymous
    /// previews run at most `PREVIEW_MAX_CONCURRENT` at a time (more get 429 `busy` with
    /// `Retry-After`), and a text the index would refuse (size, NUL) is reported without
    /// being parsed or linted.
    pub async fn preview_recipe_for(&self, mut req: PreviewRequest, anonymous: bool) -> AppResult<RecipePreview> {
        let sec = &self.cfg.security;
        let _slot = if anonymous {
            let slots = preview_slots(sec.preview_max_concurrent);
            Some(slots.try_acquire_owned().map_err(|_| AppError::Busy("too many previews are being computed; try again in a moment".into()))?)
        } else {
            None
        };
        let (limit, setting) = if anonymous { (sec.preview_max_bytes, "PREVIEW_MAX_BYTES; logged-in users may preview larger recipes") } else { (sec.max_recipe_bytes, "MAX_RECIPE_BYTES") };
        let size = recipe_input_bytes(&req.recipe);
        if size > limit {
            return Ok(empty_preview(vec![PreviewError {
                line: None,
                column: None,
                message: format!("the recipe is {size} bytes; the limit is {limit} bytes ({setting})"),
            }]));
        }
        // editing: preview what the save will write, which starts from the existing
        // file (the save reads it from Git at the fetched head; the preview, an open read,
        // uses the indexed copy of the current text)
        // the recipe being edited, resolved once (also the `editing_path` of the warnings)
        let editing_path: Option<String> = match req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(r) => db::resolve(&self.pool, r).await.ok(),
            None => None,
        };
        let existing: Option<String> = match editing_path.as_deref() {
            Some(path) => db::get_stored(&self.pool, path).await.ok().map(|s| s.source_text),
            None => None,
        };
        // the same partial-update rule as the save (update_recipe_opts)
        req.recipe.partial = existing.is_some();
        let cfg = self.cfg.clone();
        let input = req.recipe.clone();
        // the bounded lane for CPU work: at most two parses and lints of a whole text at a time
        let (mut preview, parsed) = crate::blocking::run_or(&crate::blocking::COMPUTE, move || preview_work(&cfg, &input, existing.as_deref()), |e| {
            AppError::Internal(format!("preview task failed: {e}"))
        })
        .await?;
        if preview.path.is_empty() {
            return Ok(preview); // refused before parsing (size, NUL)
        }

        let path = preview.path.clone();
        let slug = preview.slug.clone();
        let mut exists = false;
        let hit = match db::resolve(&self.pool, &path).await {
            Ok(p) => Ok(p),
            // a slug several files share is taken as well
            Err(_) => match db::resolve(&self.pool, &slug).await {
                Err(AppError::StaleWrite { .. }) => Ok(String::new()),
                other => other,
            },
        };
        if let Ok(existing) = hit {
            if req.id.is_some() {
                exists = editing_path.as_deref() != Some(existing.as_str());
            } else {
                exists = true;
            }
        }
        if exists {
            preview.errors.push(PreviewError {
                line: None,
                column: None,
                message: format!("{path} already exists; pick a different title or slug"),
            });
        }
        preview.exists = exists;
        let (recipe, advice) = match parsed {
            Some((r, a)) => (Some(r), a),
            None => (None, vec![]),
        };
        self.preview_pictures(&mut preview, recipe.as_ref()).await?;
        // a failed lookup leaves the references unresolved (null); the preview still answers
        let known = ref_check::link_references(&self.pool, &path, &mut preview.ingredients).await.ok();
        preview.warnings =
            self.recipe_warnings_parsed(&preview.source, advice, recipe.as_ref(), &path, editing_path.as_deref(), known.as_ref()).await;
        preview.ok = preview.errors.is_empty();
        Ok(preview)
    }

    /// Fail fast, before anything is parsed, when a create or update request carries more
    /// recipe text than `MAX_RECIPE_BYTES` (400, like the other size limits of create and
    /// update). The write path calls it first ([`Self::create_recipe_opts`],
    /// [`Self::update_recipe_labelled`]), so every way in gets the same answer; a draft's check
    /// uses it too.
    pub fn check_recipe_input(&self, input: &RecipeInput) -> AppResult<()> {
        let max = self.cfg.security.max_recipe_bytes;
        let size = recipe_input_bytes(input);
        if size > max {
            return Err(AppError::BadRequest(format!("the recipe is {size} bytes; the limit is {max} bytes (MAX_RECIPE_BYTES)")));
        }
        Ok(())
    }

    /// `GET /api/operations/{id}` and `operations_get`, bounded because every miss costs a Git fetch: the id is
    /// validated first; an id the operations cache knows is answered from the database
    /// without fetching; otherwise at most one Git-backed lookup (fetch under the repository
    /// lock) runs at a time per repository, and a concurrent one gets 429 `busy` with
    /// `Retry-After` instead of queueing. An `unknown` answer does not carry git's error text.
    pub async fn operation_status_checked(&self, op_id: &str) -> AppResult<OperationStatus> {
        validate_idempotency_key(op_id)?;
        let cached = db::operations::is_recent(&self.pool, op_id, OP_REPLAY_WINDOW_DAYS as i32).await;
        let st = if matches!(cached, Ok(true)) {
            self.operation_status(op_id).await?
        } else {
            let slot = op_lookup_slot(&self.cfg.repo_dir);
            let _permit = slot
                .try_acquire_owned()
                .map_err(|_| AppError::Busy("another operation lookup is checking the recipe repository; try again in a few seconds".into()))?;
            self.operation_status(op_id).await?
        };
        Ok(public_operation_status(st))
    }

    /// Tests only: hold the Git-backed operation lookup slot of this repository (a lookup in
    /// flight), so a concurrent uncached lookup is refused with 429.
    #[doc(hidden)]
    pub fn hold_operation_lookup_slot(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        op_lookup_slot(&self.cfg.repo_dir).try_acquire_owned().ok()
    }

    /// LDAP bind + allow-list/group check; returns the uid, admin flag and session epochs.
    pub async fn login(&self, uid: &str, password: &str) -> AppResult<crate::auth::LoginOutcome> {
        self.auth.login(uid, password).await
    }

    /// End every session of one user (admin or bearer).
    pub async fn revoke_user_sessions(&self, uid: &str) -> AppResult<Value> {
        let epoch = self.auth.revoke_user(uid).await?;
        Ok(json!({ "revoked": uid.trim().to_ascii_lowercase(), "epoch": epoch }))
    }

    /// End every session of every user (admin or bearer).
    pub async fn revoke_all_sessions(&self) -> AppResult<Value> {
        let epoch = self.auth.revoke_all().await?;
        Ok(json!({ "revoked": "all", "epoch": epoch }))
    }

    /// Login limiter for `POST /api/login` and `PUT /api/me/password`, keyed on the derived
    /// client address ([`crate::auth::ClientAddr::key`]) as an address key
    /// ([`crate::auth::login_addr_key`]): an IPv4 address, or the /64 network of an IPv6
    /// address (one home line has a whole /64). Policy (docs/LOGIN.md, "Too many attempts";
    /// docs/HTTPS_ROLLOUT.md, section 1a); the numbers are constants in `src/auth.rs`:
    ///
    /// * 30 attempts / 5 minutes per address key, so one address cannot spray user names. This
    ///   bucket is **not** applied to a shared address, i.e. loopback or unknown (no socket
    ///   peer): behind a same-host proxy whose address is not in `TRUSTED_PROXIES`, every
    ///   client appears as 127.0.0.1, and a per-address bucket there would let 30 bad
    ///   attempts lock out every user. Startup warns about this configuration
    ///   ([`crate::auth::proxy_warnings`]). An attempt this bucket refuses is not counted in
    ///   the next ones.
    /// * 8 attempts / 5 minutes per address key + user name: only that name is refused from
    ///   that address (two people behind one address both log in).
    /// * 20 attempts / 15 minutes per user name across all addresses, so many addresses do not
    ///   give 8 guesses each without a ceiling. It does **not** apply to an attempt from an
    ///   address key the name has logged in from successfully before (the last 32 such keys,
    ///   each for 180 days after its last login; [`crate::db::known_logins`], written by
    ///   [`Self::note_login_ok`]), and such an attempt is not counted in it. So a stranger who
    ///   keeps sending can keep a name refused for new places, never for more than 15 minutes
    ///   after they stop, and can guess at most 20 × 96 = 1920 times a day against it; the
    ///   owner still logs in from home. From a new place during such an attack the name stays
    ///   refused there: `simmer set-admin-password` gives `admin` a new password but does not
    ///   lift this (the counts live in this process). A shared address key is remembered like
    ///   any other: an attempt from it is still under the 8 per address key + name.
    ///
    /// The user name part must pass [`crate::auth::valid_uid`]; anything else (too long, odd
    /// characters) shares one `<invalid>` bucket per address, has no bucket per name, and is
    /// refused by the login itself. The map holds at most [`crate::auth::LOGIN_RATE_MAX_ENTRIES`]
    /// keys: expired entries are dropped first, then the oldest below its limit, so refused
    /// attempts with ever-new user names or addresses cannot grow memory without bound. When
    /// every key is at its limit, a new key is refused until the first one expires
    /// ([`crate::fixed_window::WhenFull::Refuse`]).
    ///
    /// Whether the address key is known for the name is one read by primary key, made only for
    /// an attempt the limits of its address let through. When it cannot be read the address
    /// counts as unknown. A refusal is answered at once with `Retry-After`, the time until the
    /// refusing bucket's window ends; nothing sleeps.
    pub async fn check_login_rate(&self, ip: &str, uid: &str) -> Result<(), crate::auth::LoginRefused> {
        let refused = |retry_after| crate::auth::LoginRefused { retry_after };
        let now = crate::auth::now();
        crate::auth::login_rate_hit_here(&mut self.login_hits.lock().unwrap_or_else(|e| e.into_inner()), now, ip, uid).map_err(refused)?;
        let Some(name) = crate::auth::login_name_key(uid) else { return Ok(()) };
        let addr = crate::auth::login_addr_key(ip);
        let since = now.saturating_sub(crate::auth::KNOWN_ADDR_MAX_AGE_SECS) as i64;
        let known = crate::db::known_logins::is_known(&self.pool, &name, &addr, since).await.unwrap_or_else(|e| {
            tracing::warn!(error = %e, "cannot read where this name logged in from; counting the attempt against the name's limit");
            false
        });
        if known {
            return Ok(());
        }
        crate::auth::login_rate_hit_name(&mut self.login_hits.lock().unwrap_or_else(|e| e.into_inner()), now, &name).map_err(refused)
    }

    /// A login of `uid` from client `ip` succeeded: remember the address key for the name, so
    /// the limit per name spares it ([`Self::check_login_rate`]). A failure is logged and
    /// changes nothing else: the login stands.
    pub async fn note_login_ok(&self, ip: &str, uid: &str) {
        let Some(name) = crate::auth::login_name_key(uid) else { return };
        let addr = crate::auth::login_addr_key(ip);
        let now = crate::auth::now();
        let since = now.saturating_sub(crate::auth::KNOWN_ADDR_MAX_AGE_SECS) as i64;
        if let Err(e) = crate::db::known_logins::remember(&self.pool, &name, &addr, now as i64, crate::auth::KNOWN_ADDR_KEEP, since).await {
            tracing::warn!(error = %e, "cannot remember where this name logged in from");
        }
    }

    /// The idle time after which a model counts as cold (`ai.idle_cold_secs`).
    pub fn ai_idle_cold(&self) -> Duration {
        Duration::from_secs(self.cfg.llm_idle_cold_secs)
    }

    /// Start timing one AI call ([`crate::ai_timing`]); hand the result to `ai_timing.finish`
    /// once the call succeeded.
    pub(crate) fn ai_start(&self, task: Task, model: &str) -> crate::ai_timing::Started {
        self.ai_timing.start(task, model, self.ai_idle_cold())
    }

    /// `GET /api/ai/status?task=`: the wait-time estimate of one AI task.
    pub fn ai_status(&self, task: &str) -> AppResult<AiStatus> {
        let Some(t) = Task::parse(task) else {
            let ids: Vec<&str> = Task::ALL.iter().map(|t| t.id()).collect();
            return Err(AppError::BadRequest(format!("unknown task {task:?}; use one of {}", ids.join(", "))));
        };
        let (model, configured, busy) = match t {
            Task::PictureGen => (self.imagegen.model.clone(), self.imagegen.enabled(), self.imagegen.available_slots() == 0),
            Task::DraftPicture => (self.llm.vision_model.clone().unwrap_or_default(), self.cfg.ai_configured(), self.llm.available_slots() == 0),
            _ => (self.llm.model.clone(), self.cfg.ai_configured(), self.llm.available_slots() == 0),
        };
        let model = model.trim().to_string();
        let idle = self.ai_idle_cold();
        let est = if configured && self.cfg.ai.enabled { self.ai_timing.estimate(t, &model, idle) } else { self.ai_timing.estimate(t, "", idle) };
        Ok(AiStatus {
            task: t.id().to_string(),
            model: (!model.is_empty()).then_some(model),
            state: est.state,
            busy,
            samples: est.samples,
            typical_secs: est.typical_secs.map(round1),
            upper_secs: est.upper_secs.map(round1),
            idle_cold_secs: self.cfg.llm_idle_cold_secs,
        })
    }

    pub async fn scale_recipe(&self, reference: &str, req: ScaleRequest, allow_ai: bool) -> AppResult<ScaleResult> {
        if req.small_amounts && req.weights == WeightMode::Off {
            return Err(AppError::BadRequest("`small_amounts` works only with `weights` dry or all".into()));
        }
        if req.lookup {
            if req.weights == WeightMode::Off {
                return Err(AppError::BadRequest("`lookup` works only with `weights` dry or all".into()));
            }
            // the density lookup rides on smart scaling: the same model, switch and access group
            self.require_feature(crate::features::Feature::SmartScale)?;
            if !allow_ai {
                return Err(AppError::unauthorized());
            }
        }
        let (result, source) = self.scale_amounts(reference, &req, allow_ai).await?;
        let mut result = self.convert_weights(result, req.weights, req.small_amounts, req.lookup).await?;
        if scale::converts_as_is(&req) {
            // the stored file with only the converted tokens changed, or nothing (never a wrong text);
            // two parses of the file: on the bounded lane
            let (written, back) = crate::blocking::run(&crate::blocking::COMPUTE, move || (crate::density::cook_as_written(&source, &result), result)).await?;
            result = back;
            result.cook_as_written = match written {
                Ok(text) => Some(text),
                Err(why) => {
                    tracing::warn!(recipe = %reference, reason = %why, "the weights could not be written into the file as it is; cook_as_written is null");
                    None
                }
            };
        }
        Ok(result)
    }

    /// The scale result and the stored text it was made from.
    async fn scale_amounts(&self, reference: &str, req: &ScaleRequest, allow_ai: bool) -> AppResult<(ScaleResult, String)> {
        let req = req.clone();
        let path = db::resolve(&self.pool, reference).await?;
        let stored = db::get_stored(&self.pool, &path).await?;
        // parsing and scaling the whole file runs on the bounded lane, not on an async worker
        let compute = &crate::blocking::COMPUTE;
        let source = stored.source_text;
        let result = match req.mode {
            ScaleMode::Linear => {
                let (r, source) = crate::blocking::run(compute, move || (scale::scale_linear(&source, &req, false), source)).await?;
                (r?, source)
            }
            ScaleMode::Ai => {
                self.require_feature(crate::features::Feature::SmartScale)?;
                if !allow_ai {
                    return Err(AppError::unauthorized());
                }
                let constraints = req.constraints.clone();
                let (base, user, source) = crate::blocking::run(compute, move || {
                    let base = scale::scale_linear(&source, &req, true);
                    let user = base.as_ref().ok().map(|b| scale::llm_user_prompt(&source, b, constraints.as_deref()));
                    (base, user, source)
                })
                .await?;
                let (base, user) = (base?, user.unwrap_or_default());
                // Transport failures (busy/unreachable/timeout/oversized) are errors; content that is
                // not usable JSON falls back to the heuristic rule defaults per occurrence.
                let timing = self.ai_start(Task::Scale, &self.llm.model);
                let ai = self.llm.chat_json(scale::LLM_SYSTEM, &user).await?;
                self.ai_timing.finish(timing);
                let (r, source) = crate::blocking::run(compute, move || (scale::apply_ai_factors(&base, &source, ai), source)).await?;
                (r?, source)
            }
        };
        Ok(result)
    }

    pub async fn ask_recipe(&self, reference: &str, req: AskRequest) -> AppResult<AskResponse> {
        self.require_feature(crate::features::Feature::Ask)?;
        // validate roles and sizes before touching the database or the model
        let messages = crate::llm::ask_messages(&self.llm.limits, &req.question, &req.history)?;
        let path = db::resolve(&self.pool, reference).await?;
        let stored = db::get_stored(&self.pool, &path).await?;
        let mut recipe = crate::cooklang::parse(&stored.source_text);
        recipe.finalize();
        let derived = recipe.derive(&stored.path);
        let ings: Vec<String> = recipe.ingredients().iter().map(|i| {
            format!("{} {} {}", i.quantity.as_deref().unwrap_or(""), i.unit.as_deref().unwrap_or(""), i.name)
        }).collect();
        let steps: Vec<String> = recipe.steps().iter().map(|s| s.text.clone()).collect();
        let system = format!(
            "You are a helpful cooking assistant answering questions about one recipe. Stay on this recipe; if the question is unrelated, say so briefly.\n\
             Title: {}\nIngredients:\n{}\nSteps:\n{}\n\nCanonical .cook source:\n{}\n\nAnswer in plain language or simple markdown (bold, italics, lists). Do not invent ingredients that are not in the recipe unless asked about a substitution. Do not wrap the whole answer in a code fence.",
            derived.title.unwrap_or(stored.title.clone()),
            ings.iter().map(|s| format!("- {s}")).collect::<Vec<_>>().join("\n"),
            steps.iter().enumerate().map(|(i, s)| format!("{}. {s}", i + 1)).collect::<Vec<_>>().join("\n"),
            stored.source_text
        );
        let timing = self.ai_start(Task::Ask, &self.llm.model);
        let answer = self.llm.chat_text(&system, &messages).await?;
        self.ai_timing.finish(timing);
        Ok(AskResponse { answer, model: self.llm.model.clone() })
    }

    /// A question that is not about one recipe (the home screen's Ask): cooking, or how to use the
    /// app (the model gets the guide of [`crate::app_help`]). The model gets no recipe and does not
    /// see the collection; same validation and limits as [`Self::ask_recipe`].
    ///
    /// `sees_plan`: the caller may see the meal plan (`meal_plan_read`), decided by the route
    /// before this runs. Then, with the plan on and the asker's day in `req.today`, the plan
    /// follows the guide (`service/meal_plan/ask.rs`, docs/MEAL_PLAN.md 14.6).
    pub async fn ask_general(&self, req: AskRequest, sees_plan: bool) -> AppResult<AskResponse> {
        self.require_feature(crate::features::Feature::Ask)?;
        let messages = crate::llm::ask_messages(&self.llm.limits, &req.question, &req.history)?;
        let plan = match sees_plan {
            true => self.meal_plan_ask_context(req.today.as_deref()).await?,
            false => None,
        };
        let timing = self.ai_start(Task::Ask, &self.llm.model);
        let mut system = format!("{GENERAL_ASK_SYSTEM}{}", crate::app_help::guide(&crate::app_help::Switches::of(self)));
        if let Some(plan) = plan {
            system.push_str("\n\n");
            system.push_str(&plan);
        }
        let answer = self.llm.chat_text(&system, &messages).await?;
        self.ai_timing.finish(timing);
        Ok(AskResponse { answer, model: self.llm.model.clone() })
    }

    // ----- multi-file operations: see service/bulk.rs -------------------------------------
    //
    // Every operation below has a plain form (trusted in-process callers such as the CLI and
    // tests: no preview, applied to the latest state) and an `_opts` form used by HTTP and
    // MCP (preview, preview token, idempotency key; refuses to execute without a preview
    // while REQUIRE_REVISION is on).

    // ----- import -------------------------------------------------------------------------

    pub async fn import_files(&self, files: Vec<ImportFile>) -> AppResult<ImportReport> {
        Ok(expect_done(self.import_files_opts(files, BulkOptions::latest()).await?))
    }

    /// Import `.cook` files as one operation and one commit.
    ///
    /// Create preconditions per file, against the fetched Git state: the path must be absent
    /// (identical content already there is `unchanged`; a different recipe there is a
    /// `conflict` and that file is skipped, never overwritten), the content must not
    /// duplicate an existing recipe (`duplicate`), and an `id` key must be a valid UUID not
    /// used by another recipe. Files that fail are reported per file and skipped; the
    /// others are committed together, all or nothing.
    pub async fn import_files_opts(&self, files: Vec<ImportFile>, opts: BulkOptions) -> AppResult<BulkResponse<ImportReport>> {
        self.import_inner(files, vec![], opts).await
    }

    /// [`Self::import_files_opts`] with per-file results decided before the import (for
    /// example an uploaded file that is not UTF-8: [`import_error_note`]); they are reported
    /// with the other files and do not stop them.
    pub async fn import_files_with_notes(&self, files: Vec<ImportFile>, notes: Vec<ImportFileResult>, opts: BulkOptions) -> AppResult<BulkResponse<ImportReport>> {
        self.import_inner(files, notes, opts).await
    }

    async fn import_inner(&self, files: Vec<ImportFile>, notes: Vec<ImportFileResult>, opts: BulkOptions) -> AppResult<BulkResponse<ImportReport>> {
        if files.is_empty() && notes.is_empty() {
            return Err(AppError::BadRequest("no files given".into()));
        }
        if files.is_empty() {
            // nothing importable (e.g. only symlinks in a directory): no repository access
            let errors = notes.iter().filter(|n| n.status == "error").count();
            return Ok(BulkResponse::Done(ImportReport { errors, files: notes, ..Default::default() }));
        }
        let pre = validate_import_batch(&files, &self.cfg.security)?;
        let params = json!({
            "subdir": self.cfg.recipes_subdir,
            "files": files.iter().map(|f| json!([f.name, db::content_hash(&f.content)])).collect::<Vec<_>>(),
            "notes": notes.iter().map(|n| json!([n.name, n.status])).collect::<Vec<_>>(),
        });
        let subject = if files.len() == 1 { format!("Import recipe: {}", commit_text(&files[0].name)) } else { format!("Import {} recipes", files.len()) };
        let spec = bulk::BulkSpec { op_type: "import".into(), params, kind: bulk::BulkKind::Import { files, pre, notes }, subject };
        Ok(match self.run_bulk(spec, opts).await? {
            bulk::BulkRun::Preview(p) => BulkResponse::Preview(p),
            bulk::BulkRun::Done(d) => BulkResponse::Done(d.import_report()),
        })
    }

    /// Import every `.cook` file below a directory on the server.
    /// The directory must be inside `IMPORT_ROOTS` after canonicalisation; symlinks are
    /// skipped and reported; `IMPORT_MAX_*` limits apply.
    pub async fn import_dir(&self, dir: &str) -> AppResult<ImportReport> {
        Ok(expect_done(self.import_dir_opts(dir, BulkOptions::latest()).await?))
    }

    pub async fn import_dir_opts(&self, dir: &str, opts: BulkOptions) -> AppResult<BulkResponse<ImportReport>> {
        let canon = resolve_import_dir(dir, &self.cfg.import_roots).await?;
        let (files, notes) = collect_import_dir(&canon, &self.cfg.security).await?;
        if files.is_empty() && notes.is_empty() {
            return Ok(BulkResponse::Done(ImportReport::default()));
        }
        self.import_inner(files, notes, opts).await
    }

    // ----- tags & categories ------------------------------------------------------------------

    /// Tags or categories with their recipe counts and `defined` flags (the index's view).
    pub async fn list_tags(&self, kind: &str) -> AppResult<Vec<TagInfo>> {
        db::list_tags(&self.pool, kind).await
    }

    /// [`Self::list_tags`] plus the definitions file's state (revision to send when
    /// creating an empty tag or category, validity) and informational diagnostics.
    pub async fn tag_listing(&self, kind: &str) -> AppResult<TagListing> {
        let mut items = db::list_tags(&self.pool, kind).await?;
        // every state key this listing may need, in one statement after the tags (the order of
        // the reads as before); `indexed_head` is used only when there is no revision
        let mut st = db::get_states(
            &self.pool,
            &[taxonomy::STATE_GROUPS, taxonomy::STATE_SOURCE, taxonomy::STATE_STALE, taxonomy::STATE_ERROR, taxonomy::STATE_REVISION, "indexed_head"],
        )
        .await?;
        // groups are for tags only; members show the index's display name where the tag exists
        let mut groups = if kind == "category" { vec![] } else { taxonomy::groups_from_state(st.get(taxonomy::STATE_GROUPS).map(String::as_str)) };
        for g in &mut groups {
            for m in &mut g.tags {
                if let Some(t) = items.iter_mut().find(|t| label_key(&t.name) == label_key(m)) {
                    t.group = Some(g.name.clone());
                    *m = t.name.clone();
                }
            }
        }
        let source = st.remove(taxonomy::STATE_SOURCE).unwrap_or_default();
        let stale = st.remove(taxonomy::STATE_STALE).as_deref() == Some("true");
        let error = st.remove(taxonomy::STATE_ERROR).filter(|e| !e.is_empty());
        let revision = match st.remove(taxonomy::STATE_REVISION) {
            Some(r) if !r.is_empty() => r,
            _ => match st.remove("indexed_head") {
                Some(h) => taxonomy::read_at(&self.cfg.repo_dir, &h).await.map(|s| s.revision()).unwrap_or_else(|_| taxonomy::ABSENT_REVISION.into()),
                None => taxonomy::ABSENT_REVISION.into(),
            },
        };
        let exists = revision != taxonomy::ABSENT_REVISION;
        let plural = if kind == "category" { "categories" } else { "tags" };
        let mut diagnostics = vec![];
        if let Some(e) = &error {
            diagnostics.push(format!("{} is invalid ({e}); the {plural} below use the last valid definitions", taxonomy::DEFINITIONS_PATH));
        }
        let source = if source == "file" { "file" } else { "legacy" };
        if source == "legacy" && items.iter().any(|t| t.defined) {
            diagnostics.push(format!(
                "defined {plural} are still stored in the database only; run `simmer export-taxonomy` (or POST /api/taxonomy/export) to move them into {}",
                taxonomy::DEFINITIONS_PATH
            ));
        }
        for t in items.iter().filter(|t| !t.defined) {
            diagnostics.push(format!(
                "{kind} {:?} is used by {} recipe(s) but not defined in {} (ad-hoc; it disappears with its last use)",
                t.name,
                t.recipes,
                taxonomy::DEFINITIONS_PATH
            ));
        }
        Ok(TagListing {
            items,
            groups,
            definitions: DefinitionsInfo { path: taxonomy::DEFINITIONS_PATH.into(), revision, exists, valid: error.is_none(), stale, error, source: source.into() },
            diagnostics,
        })
    }

    /// The tag groups as indexed (the projection of the definitions file's `tag_groups`).
    async fn tag_groups(&self) -> AppResult<Vec<taxonomy::TagGroup>> {
        Ok(taxonomy::groups_from_state(db::get_state(&self.pool, taxonomy::STATE_GROUPS).await?.as_deref()))
    }

    /// Replace the whole tag group list in the definitions file, in one commit. It changes
    /// nothing but that file, so the file's `expected_revision` is accepted instead of a
    /// preview token (the "definitions file only" contract, as for creating an empty tag).
    pub async fn set_tag_groups_opts(&self, req: TagGroupsSet, opts: BulkOptions) -> AppResult<BulkResponse<Value>> {
        let groups: Vec<taxonomy::TagGroup> = req
            .groups
            .iter()
            .map(|g| taxonomy::TagGroup { name: g.name.trim().to_string(), tags: g.tags.iter().map(|t| t.trim().to_string()).collect() })
            .collect();
        taxonomy::check_groups(&groups).map_err(AppError::BadRequest)?;
        let spec = bulk::BulkSpec {
            op_type: "tag_groups_set".into(),
            params: json!({ "groups": groups }),
            kind: bulk::BulkKind::Groups { groups: groups.clone() },
            subject: format!("Set tag groups: {}", commit_text(&groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>().join(", "))),
        };
        let op_type = spec.op_type.clone();
        Ok(match self.run_bulk(spec, opts).await? {
            bulk::BulkRun::Preview(p) => BulkResponse::Preview(p),
            bulk::BulkRun::Done(d) => BulkResponse::Done(json!({ "groups": groups, "edit": d.edit_report(&op_type) })),
        })
    }

    pub async fn set_tag_groups(&self, req: TagGroupsSet) -> AppResult<Value> {
        Ok(expect_done(self.set_tag_groups_opts(req, BulkOptions::latest()).await?))
    }

    /// The counts behind the Home screen's filter menus, for the text search, ingredient,
    /// `category` and tags of `q` (`limit` and `offset` are ignored).
    ///
    /// Every menu allows one choice, so a menu's counts answer "how many recipes would I see
    /// if I chose this option instead": they apply every filter except the menu's own
    /// selection. Categories are one menu; each tag group is one; the tags that are in no
    /// group are one more (`other`). Counted in memory from one row per recipe, so the client
    /// never pages through recipes.
    ///
    /// A label is matched by [`facet_key`], the lowercase name the recipe list's `tag`, `tags`
    /// and `category` filters match, so an option's count is what choosing it lists.
    pub async fn facets(&self, mut q: ListQuery) -> AppResult<Facets> {
        let groups = self.tag_groups().await?;
        let any = self.resolve_adapted_from(&mut q).await?;
        let selected = q.tag_filters();
        // a blank category is no filter, as in the recipe list
        let category = q.category.as_deref().filter(|c| !c.trim().is_empty()).map(facet_key);
        let blank = |s: &Option<String>| s.as_deref().is_none_or(|s| s.trim().is_empty());
        let unfiltered = selected.is_empty() && category.is_none() && blank(&q.q) && blank(&q.ingredient) && q.variation.is_none() && q.adapted_from.is_none() && any;
        let grouped: HashSet<String> = groups.iter().flat_map(|g| g.tags.iter().map(|t| facet_key(t))).collect();
        // every tag of the index that no group holds, and every selected one (a tag of the
        // route that no recipe has is still this menu's own selection)
        let loose: Vec<String> = selected.iter().filter(|t| !grouped.contains(*t)).cloned().collect();
        // No filter: every count is a plain count, so no row per recipe is read: the label
        // lists carry each label's number of recipes. The same numbers as with rows and every
        // filter true: `total` is every recipe (those with no label too), a label's count the
        // recipes carrying it.
        // With a filter: one row per recipe, each menu counted in one pass over the rows.
        let (total, category_names, tag_names, category_counts, other_counts, group_counts) = if unfiltered {
            let (cats, tags) = (db::list_tags(&self.pool, "category").await?, db::list_tags(&self.pool, "tag").await?);
            let plain = |list: &[TagInfo]| {
                let mut m: HashMap<String, i64> = HashMap::new();
                for t in list {
                    *m.entry(facet_key(&t.name)).or_default() += t.recipes;
                }
                m
            };
            let (cat_counts, tag_counts) = (plain(&cats), plain(&tags));
            let group_counts = vec![tag_counts.clone(); groups.len()];
            let names = |list: Vec<TagInfo>| list.into_iter().map(|t| t.name).collect::<Vec<String>>();
            (db::count_recipes(&self.pool).await?, names(cats), names(tags), cat_counts, tag_counts, group_counts)
        } else {
            let rows = if any { db::facet_rows(&self.pool, &q).await? } else { vec![] };
            let has_category = |cats: &[String]| category.as_ref().is_none_or(|c| cats.contains(c));
            // the selected tags must all be present, except those `skip` lists (a menu's own)
            let has_tags = |tags: &[String], skip: &[String]| selected.iter().filter(|t| !skip.contains(t)).all(|t| tags.contains(t));
            let total = rows.iter().filter(|(t, c)| has_category(c) && has_tags(t, &[])).count() as i64;
            // each label a recipe carries counts once for it (a list never names one twice)
            fn tally(m: &mut HashMap<String, i64>, labels: &[String]) {
                for (i, l) in labels.iter().enumerate() {
                    if !labels[..i].contains(l) {
                        *m.entry(l.clone()).or_default() += 1;
                    }
                }
            }
            let mut cat_counts: HashMap<String, i64> = HashMap::new();
            for (t, cats) in &rows {
                if has_tags(t, &[]) {
                    tally(&mut cat_counts, cats);
                }
            }
            // a tag menu whose members are `own`: the rows every other filter keeps
            let menu = |own: &[String]| {
                let mut m: HashMap<String, i64> = HashMap::new();
                for (t, c) in &rows {
                    if has_category(c) && has_tags(t, own) {
                        tally(&mut m, t);
                    }
                }
                m
            };
            let other_counts = menu(&loose);
            let group_counts: Vec<HashMap<String, i64>> = groups.iter().map(|g| menu(&g.tags.iter().map(|t| facet_key(t)).collect::<Vec<_>>())).collect();
            let (cats, tags) = (db::list_tag_names(&self.pool, "category").await?, db::list_tag_names(&self.pool, "tag").await?);
            (total, cats, tags, cat_counts, other_counts, group_counts)
        };
        let count = |m: &HashMap<String, i64>, key: &str| m.get(key).copied().unwrap_or(0);
        let categories = category_names
            .into_iter()
            .map(|name| FacetCount { recipes: count(&category_counts, &facet_key(&name)), name })
            .collect();
        let tag_keys: Vec<(String, &String)> = tag_names.iter().map(|n| (facet_key(n), n)).collect();
        let other = tag_keys
            .iter()
            .filter(|(key, _)| !grouped.contains(key))
            .map(|(key, name)| FacetCount { name: (*name).clone(), recipes: count(&other_counts, key) })
            .collect();
        let groups = groups
            .into_iter()
            .zip(&group_counts)
            .map(|(g, counts)| {
                let own: Vec<String> = g.tags.iter().map(|t| facet_key(t)).collect();
                let tags = g
                    .tags
                    .iter()
                    .zip(&own)
                    .map(|(m, key)| FacetCount {
                        // the index's display name, as in `GET /api/tags`
                        name: tag_keys.iter().find(|(k, _)| k == key).map_or_else(|| m.clone(), |(_, n)| (*n).clone()),
                        recipes: count(counts, key),
                    })
                    .collect();
                FacetGroup { name: g.name, tags }
            })
            .collect();
        Ok(Facets { total, categories, groups, other })
    }

    pub async fn create_tag(&self, kind: &str, req: TagCreate) -> AppResult<Value> {
        Ok(expect_done(self.create_tag_opts(kind, req, BulkOptions::latest()).await?))
    }

    /// Define a tag or category in the definitions file and, with `recipes`, assign it to
    /// those recipes, in one commit. Without recipes it changes only the definitions file, so
    /// the file's `expected_revision` is accepted instead of a preview token.
    pub async fn create_tag_opts(&self, kind: &str, req: TagCreate, opts: BulkOptions) -> AppResult<BulkResponse<Value>> {
        let kind = norm_kind(kind);
        let name = validate_tag_name(&req.name)?;
        let assign: Vec<String> = req.recipes.iter().map(|r| r.trim().to_string()).filter(|r| !r.is_empty()).collect();
        let spec = bulk::BulkSpec {
            op_type: format!("{kind}_create"),
            params: json!({ "kind": kind, "name": name, "recipes": assign }),
            kind: bulk::BulkKind::Labels { kind, sources: vec![], target: Some(name.clone()), create: true, assign },
            subject: format!("Create {kind}: {}", commit_text(&name)),
        };
        let op_type = spec.op_type.clone();
        Ok(match self.run_bulk(spec, opts).await? {
            bulk::BulkRun::Preview(p) => BulkResponse::Preview(p),
            bulk::BulkRun::Done(d) => {
                let rep = d.edit_report(&op_type);
                BulkResponse::Done(json!({ "name": name, "kind": kind, "defined": true, "recipes": rep.changed_recipes, "edit": rep }))
            }
        })
    }

    pub async fn rename_tag(&self, kind: &str, from: &str, req: TagRename) -> AppResult<EditReport> {
        Ok(expect_done(self.rename_tag_opts(kind, from, req, BulkOptions::latest()).await?))
    }

    pub async fn rename_tag_opts(&self, kind: &str, from: &str, req: TagRename, opts: BulkOptions) -> AppResult<BulkResponse<EditReport>> {
        let kind = norm_kind(kind);
        let from = validate_tag_name(from)?;
        let to = validate_tag_name(&req.new_name)?;
        let msg = format!("Rename {kind}: {} → {}", commit_text(&from), commit_text(&to));
        self.rewrite_tags(kind, vec![from], Some(to), format!("{kind}_rename"), msg, opts).await
    }

    pub async fn merge_tags(&self, kind: &str, req: TagMerge) -> AppResult<EditReport> {
        Ok(expect_done(self.merge_tags_opts(kind, req, BulkOptions::latest()).await?))
    }

    pub async fn merge_tags_opts(&self, kind: &str, req: TagMerge, opts: BulkOptions) -> AppResult<BulkResponse<EditReport>> {
        let kind = norm_kind(kind);
        let target = validate_tag_name(&req.target)?;
        if req.sources.is_empty() {
            return Err(AppError::BadRequest("sources must not be empty".into()));
        }
        let sources = req.sources.iter().map(|s| validate_tag_name(s)).collect::<AppResult<Vec<_>>>()?;
        let msg = format!("Merge {kind}s {} → {}", commit_text(&sources.join(", ")), commit_text(&target));
        self.rewrite_tags(kind, sources, Some(target), format!("{kind}_merge"), msg, opts).await
    }

    pub async fn delete_tag(&self, kind: &str, name: &str) -> AppResult<EditReport> {
        Ok(expect_done(self.delete_tag_opts(kind, name, BulkOptions::latest()).await?))
    }

    pub async fn delete_tag_opts(&self, kind: &str, name: &str, opts: BulkOptions) -> AppResult<BulkResponse<EditReport>> {
        let kind = norm_kind(kind);
        let name = validate_tag_name(name)?;
        let msg = format!("Delete {kind}: {}", commit_text(&name));
        self.rewrite_tags(kind, vec![name], None, format!("{kind}_delete"), msg, opts).await
    }

    /// Replace (or remove, when `target` is None) the `sources` in every recipe that uses
    /// them, in every matching key and both metadata styles, and in the definitions file,
    /// in one commit.
    async fn rewrite_tags(&self, kind: &'static str, sources: Vec<String>, target: Option<String>, op_type: String, subject: String, opts: BulkOptions) -> AppResult<BulkResponse<EditReport>> {
        let spec = bulk::BulkSpec {
            params: json!({ "kind": kind, "sources": sources, "target": target }),
            kind: bulk::BulkKind::Labels { kind, sources, target, create: false, assign: vec![] },
            op_type: op_type.clone(),
            subject,
        };
        self.edit_response(spec, opts).await
    }

    async fn edit_response(&self, spec: bulk::BulkSpec, opts: BulkOptions) -> AppResult<BulkResponse<EditReport>> {
        let op_type = spec.op_type.clone();
        Ok(match self.run_bulk(spec, opts).await? {
            bulk::BulkRun::Preview(p) => BulkResponse::Preview(p),
            bulk::BulkRun::Done(d) => BulkResponse::Done(d.edit_report(&op_type)),
        })
    }

    // ----- taxonomy migration ------------------------------------------------------------------

    /// Move the database-only tag and category definitions (declared rows from before the
    /// definitions file) into the definitions file, in one commit through the standard write
    /// path, then compare the rebuilt taxonomy with the original. `preview: true` is the dry
    /// run. Safe to repeat: once everything is in the file it changes nothing.
    pub async fn export_taxonomy_opts(&self, opts: BulkOptions) -> AppResult<BulkResponse<TaxonomyExportReport>> {
        let before = self.taxonomy_entries().await?;
        let mut defs = taxonomy::Definitions::default();
        for e in before.iter().filter(|e| e.defined) {
            defs.list_mut(&e.kind).push(e.name.clone());
        }
        let exported: Vec<TaxonomyEntry> = before.iter().filter(|e| e.defined).cloned().collect();
        let spec = bulk::BulkSpec {
            op_type: "taxonomy_export".into(),
            params: json!({ "definitions": defs }),
            kind: bulk::BulkKind::Define { defs: defs.clone() },
            subject: "Export tag and category definitions".into(),
        };
        let op_type = spec.op_type.clone();
        let done = match self.run_bulk(spec, opts).await? {
            bulk::BulkRun::Preview(mut p) => {
                p.detail = Some(json!({ "definitions": defs, "entries": exported }));
                return Ok(BulkResponse::Preview(p));
            }
            bulk::BulkRun::Done(d) => d,
        };
        let edit = done.edit_report(&op_type);
        let comparison = if done.changed && !done.indexed {
            TaxonomyComparison {
                identical: false,
                compared: false,
                missing: vec![],
                added: vec![],
                message: "the definitions file was committed but the index has not caught up yet; run the export again (a dry run is enough) once `repo_sync` has indexed it, to compare".into(),
            }
        } else {
            let after = self.taxonomy_entries().await?;
            let missing: Vec<TaxonomyEntry> = before.iter().filter(|e| !after.contains(e)).cloned().collect();
            let added: Vec<TaxonomyEntry> = after.iter().filter(|e| !before.contains(e)).cloned().collect();
            let identical = missing.is_empty() && added.is_empty();
            let source = db::get_state(&self.pool, taxonomy::STATE_SOURCE).await?.unwrap_or_default();
            let message = if !identical {
                "the rebuilt taxonomy differs from the original; see `missing` and `added`".to_string()
            } else if source != "file" {
                "identical, but the definitions file is not the source of the definitions yet (see the diagnostics in repo_sync_status)".to_string()
            } else {
                format!("identical: every definition is now in {}", taxonomy::DEFINITIONS_PATH)
            };
            TaxonomyComparison { identical, compared: true, missing, added, message }
        };
        Ok(BulkResponse::Done(TaxonomyExportReport { exported, edit, comparison }))
    }

    /// Every tag and category with its recipe count and defined flag, sorted.
    async fn taxonomy_entries(&self) -> AppResult<Vec<TaxonomyEntry>> {
        let mut out = vec![];
        for kind in ["tag", "category"] {
            for t in db::list_tags(&self.pool, kind).await? {
                out.push(TaxonomyEntry { kind: t.kind, name: t.name, recipes: t.recipes, defined: t.defined });
            }
        }
        out.sort();
        Ok(out)
    }

    // ----- ingredients -----------------------------------------------------------------------------

    pub async fn list_ingredients(&self, q: IngredientListQuery) -> AppResult<Vec<IngredientInfo>> {
        db::list_ingredients(&self.pool, &q).await
    }

    pub async fn find_recipes_by_ingredient(&self, name: &str, mut q: ListQuery) -> AppResult<RecipeList> {
        q.ingredient = Some(name.to_string());
        self.list_recipes(q).await
    }

    pub async fn rename_ingredient(&self, req: IngredientRename) -> AppResult<EditReport> {
        Ok(expect_done(self.rename_ingredient_opts(req, BulkOptions::latest()).await?))
    }

    pub async fn rename_ingredient_opts(&self, req: IngredientRename, opts: BulkOptions) -> AppResult<BulkResponse<EditReport>> {
        let to = validate_ingredient_name(&req.to)?;
        let from = req.from.trim().to_string();
        if from.is_empty() {
            return Err(AppError::BadRequest("`from` must not be empty".into()));
        }
        let msg = format!("Rename ingredient: {} → {}", commit_text(&from), commit_text(&to));
        self.rewrite_ingredients(vec![from], to, "ingredient_rename", msg, opts).await
    }

    pub async fn merge_ingredients(&self, req: IngredientMerge) -> AppResult<EditReport> {
        Ok(expect_done(self.merge_ingredients_opts(req, BulkOptions::latest()).await?))
    }

    pub async fn merge_ingredients_opts(&self, req: IngredientMerge, opts: BulkOptions) -> AppResult<BulkResponse<EditReport>> {
        let to = validate_ingredient_name(&req.target)?;
        let sources: Vec<String> = req.sources.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if sources.is_empty() {
            return Err(AppError::BadRequest("invalid merge request: sources must not be empty".into()));
        }
        let msg = format!("Merge ingredients {} → {}", commit_text(&sources.join(", ")), commit_text(&to));
        self.rewrite_ingredients(sources, to, "ingredient_merge", msg, opts).await
    }

    /// Rename every ingredient token named like one of `sources` (case-insensitive) to
    /// `to`, in every recipe, in one commit. Only the name inside each token changes (see
    /// [`bulk::rename_ingredient_tokens`]).
    async fn rewrite_ingredients(&self, sources: Vec<String>, to: String, op_type: &str, subject: String, opts: BulkOptions) -> AppResult<BulkResponse<EditReport>> {
        let spec = bulk::BulkSpec {
            op_type: op_type.into(),
            params: json!({ "sources": sources, "target": to }),
            kind: bulk::BulkKind::Ingredients { sources, target: to },
            subject,
        };
        self.edit_response(spec, opts).await
    }

    // ----- webhook ---------------------------------------------------------------------------------------

    /// Decide what a Forgejo push webhook should do. Returns a short status string.
    pub async fn handle_push_webhook(&self, payload: &Value) -> AppResult<&'static str> {
        let repo_name = payload.pointer("/repository/full_name").and_then(|v| v.as_str()).unwrap_or("");
        // REPO_FULL_NAME unset: no repository is expected, so no payload can name it
        if self.cfg.repo_full_name.is_empty() || repo_name != self.cfg.repo_full_name {
            return Ok("ignored: other repository");
        }
        let want_ref = format!("refs/heads/{}", self.cfg.repo_branch);
        if payload.get("ref").and_then(|v| v.as_str()) != Some(want_ref.as_str()) {
            return Ok("ignored: other branch");
        }
        let after = payload.get("after").and_then(|v| v.as_str()).unwrap_or("");
        // "our own push" means a commit this process pushed (it knows their ids), not a commit
        // whose author email matches the bot's: anyone with push access can set that email,
        // and skipping their push would delay its indexing until the next poll
        let own = self.git.pushed_by_us(after);
        let indexed = db::get_state(&self.pool, "indexed_head").await?;
        if own || (!after.is_empty() && indexed.as_deref() == Some(after)) {
            return Ok("ignored: own push or already indexed");
        }
        // coalesced ([`SyncRuns`]): a delivery while a webhook sync runs only asks for one more
        if !self.syncs.webhook_wanted() {
            return Ok(WEBHOOK_QUEUED);
        }
        let svc = self.clone();
        tokio::spawn(async move { svc.run_webhook_syncs().await });
        Ok("accepted: sync started")
    }

    /// The webhook's runner: one sync, then one more as long as deliveries came during the last.
    async fn run_webhook_syncs(self) {
        let mut turn = WebhookTurn(self.syncs.clone(), false);
        loop {
            self.syncs.webhook_runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Err(e) = self.sync_inner(false, "webhook").await {
                tracing::error!(error = %e, "webhook sync failed");
            }
            if !self.syncs.webhook_done() {
                turn.1 = true;
                return;
            }
        }
    }

    /// Is a full sync running now (`POST /api/sync` or MCP with `full`)?
    #[doc(hidden)]
    pub fn full_sync_running(&self) -> bool {
        self.syncs.full.try_lock().is_err()
    }

    /// Webhook syncs started since the process started.
    #[doc(hidden)]
    pub fn webhook_sync_runs(&self) -> usize {
        self.syncs.webhook_runs.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Wait until no webhook sync runs or is due (for tests).
    #[doc(hidden)]
    pub async fn webhook_syncs_idle(&self) {
        loop {
            let idle = self.syncs.webhook_idle.notified();
            tokio::pin!(idle);
            idle.as_mut().enable();
            if !self.syncs.webhook.lock().unwrap_or_else(|e| e.into_inner()).running {
                return;
            }
            idle.await;
        }
    }
}

// ----- indexing helpers --------------------------------------------------------------

/// Identity diagnostic class: the file had a persistent id earlier in its history and has none now.
pub const IDDIAG_ID_LOST: &str = "id_lost";
/// At most this many id-less files are checked for a lost id per index run.
const LOST_ID_MAX_FILES: usize = 200;
type LostIdKey = (String, String, String);
static LOST_ID_CACHE: std::sync::LazyLock<Mutex<HashMap<LostIdKey, Option<(uuid::Uuid, String)>>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// The id that the newest commit (reachable from `head`) touching an `id` metadata line of
/// `path` removed, with that commit, if that commit removed an id and added none.
async fn last_removed_id(dir: &Path, head: &str, path: &str) -> Option<(uuid::Uuid, String)> {
    let args = ["--literal-pathspecs", "log", "--no-renames", "--no-color", "--format=commit %H", "-p", "--unified=0", "-G", "[iI][dD][[:space:]]*:", head, "--", path];
    let (ok, out) = git_output(dir, &args).await.ok()?;
    if !ok {
        return None;
    }
    let out = String::from_utf8_lossy(&out);
    let mut commit: Option<&str> = None;
    let (mut removed, mut added): (Vec<uuid::Uuid>, Vec<uuid::Uuid>) = (vec![], vec![]);
    let id_of = |line: &str| -> Option<uuid::Uuid> {
        let l = line.trim().strip_prefix(">>").unwrap_or(line.trim()).trim();
        let (k, v) = l.split_once(':')?;
        (k.trim().eq_ignore_ascii_case("id")).then_some(())?;
        uuid::Uuid::parse_str(v.trim().trim_matches(|c| c == '"' || c == '\'')).ok()
    };
    for line in out.lines() {
        if let Some(c) = line.strip_prefix("commit ") {
            if commit.is_some() && (!removed.is_empty() || !added.is_empty()) {
                break; // the newest commit that changed an id line has been read
            }
            commit = Some(c.trim());
            continue;
        }
        if line.starts_with("---") || line.starts_with("+++") {
            continue;
        }
        if let Some(l) = line.strip_prefix('-') {
            removed.extend(id_of(l));
        } else if let Some(l) = line.strip_prefix('+') {
            added.extend(id_of(l));
        }
    }
    match (removed.first(), added.is_empty(), commit) {
        (Some(id), true, Some(c)) => Some((*id, c.to_string())),
        _ => None,
    }
}

struct IndexPlan {
    /// The commit being indexed; the marker advances to exactly this commit.
    head: String,
    /// `indexed_head` and format version observed when planning (compare-and-set on apply).
    base: Option<String>,
    base_version: Option<String>,
    full: bool,
    /// Re-parse rows even when their blob is unchanged (format bump or explicit full).
    force: bool,
    full_reason: Option<String>,
    /// Every `.cook` entry at `head`, regular or not.
    tree: HashMap<String, TreeEntry>,
    /// Every entry under `images/` at `head`, when `image_files` must be brought up to date
    /// (a full run, or a step that changed something there); `None` leaves it alone.
    pictures: Option<HashMap<String, TreeEntry>>,
    /// (path, Some(entry) to index | None to delete)
    work: Vec<(String, Option<TreeEntry>)>,
    /// The definitions file may differ from the indexed commit's: a full run, or an
    /// incremental step whose diff names it. Otherwise its projection is still current.
    taxonomy_changed: bool,
}

enum Planned {
    UpToDate(SyncReport),
    Work(IndexPlan),
}

/// What every per-file step of one index run needs to know.
struct IndexCtx<'a> {
    dir: &'a Path,
    head: &'a str,
    force: bool,
    /// Re-parse these paths even when their blob is unchanged (moved rows).
    force_paths: &'a HashSet<String>,
    /// The row of each path to index as it was before this run's files were written
    /// (`db::prior_rows`). Each path is indexed once per run, so the entry stays valid.
    prior: &'a HashMap<String, db::PriorRow>,
}

/// Problems found from the tree entry alone, before reading the blob: (class, message).
/// Such files are never read, indexed or served.
fn pre_index_problem(path: &str, e: &TreeEntry, max: u64) -> Option<(&'static str, String)> {
    if let Err(err) = safe_rel_path(path) {
        return Some((
            db::DIAG_REJECTED_PATH,
            format!("path rejected: {err}; rename the file (no hidden or dot components, no backslashes)"),
        ));
    }
    if !e.is_regular_file() {
        return Some((
            db::DIAG_NOT_REGULAR,
            format!("not a regular file: it is {}; only regular files are indexed or served. Replace it with the recipe file itself or remove it", e.describe()),
        ));
    }
    match e.size {
        Some(n) if n > max => Some((
            db::DIAG_TOO_LARGE,
            format!("file is {n} bytes; the limit is {max} bytes (INDEX_MAX_FILE_BYTES). Shorten or split the recipe"),
        )),
        _ => None,
    }
}

/// Is this error specific to the row being written (bad data, a size limit), so that it
/// should become a diagnostic for that file rather than abort the whole run? Connection,
/// resource and transaction-state errors are not.
fn is_per_file_error(e: &AppError) -> bool {
    match e {
        AppError::BadRequest(_) | AppError::Internal(_) => true,
        e => db::is_data_error(e),
    }
}

/// Run `index_recipe` inside a savepoint, so a failing statement rolls back only this file's
/// changes and leaves the surrounding transaction usable. An error that also prevents the
/// savepoint rollback is returned as `Err(Err(e))` (the transaction is unusable).
async fn index_in_savepoint(
    tx: &mut db::Conn,
    path: &str,
    text: &str,
    sha: &str,
    ctx: &IndexCtx<'_>,
    words: &mut db::search_words::Vocabulary,
    search_limit: Option<usize>,
) -> Result<IndexOutcome, Result<AppError, AppError>> {
    let force = ctx.force || ctx.force_paths.contains(path);
    db::index_recipe_in_savepoint_with(tx, path, text, sha, Some(ctx.head), force, search_limit, ctx.prior.get(path), Some(words)).await
}

async fn record_failure(tx: &mut db::Conn, rep: &mut SyncReport, ctx: &IndexCtx<'_>, f: &db::Failure<'_>) -> AppResult<()> {
    let file_commit = last_commit_for(ctx.dir, ctx.head, f.path).await;
    let stale = db::record_failure(tx, f, Some(ctx.head), file_commit.as_deref()).await?;
    rep.failed += 1;
    rep.errors.push(if stale {
        format!("{}: {} (last-known-good version kept and marked stale)", f.path, f.message)
    } else {
        format!("{}: {}", f.path, f.message)
    });
    Ok(())
}

/// Index one blob. Every per-file failure (not UTF-8, NUL byte, a database error caused by
/// this file's data) is recorded as a diagnostic, and an existing row is kept but marked
/// stale; the run continues with the next file. A search document too large for Postgres is
/// retried with a truncated search document, and the recipe is indexed with a warning. Only
/// failures of the database connection or transaction abort the run.
async fn index_blob(
    tx: &mut db::Conn,
    rep: &mut SyncReport,
    ctx: &IndexCtx<'_>,
    words: &mut db::search_words::Vocabulary,
    path: &str,
    sha: &str,
    bytes: &[u8],
) -> AppResult<()> {
    let raw = || String::from_utf8_lossy(bytes).replace('\0', "\u{FFFD}");
    let fail = |class: &'static str, message: String| (class, message);
    let failure: Option<(&'static str, String)> = match std::str::from_utf8(bytes) {
        Err(e) => Some(fail(
            db::DIAG_INVALID_UTF8,
            format!("not valid UTF-8 (first invalid byte at offset {}); save the file as UTF-8", e.valid_up_to()),
        )),
        Ok(text) if text.contains('\0') => Some(fail(
            db::DIAG_NUL_BYTE,
            format!(
                "file contains a NUL byte (first at offset {}), which the index cannot store; remove it",
                text.find('\0').unwrap_or(0)
            ),
        )),
        Ok(text) => match index_in_savepoint(tx, path, text, sha, ctx, words, None).await {
            Ok(o) => {
                count(rep, o);
                None
            }
            Err(Err(fatal)) => return Err(fatal),
            Err(Ok(e)) if db::is_search_doc_too_large(&e) => {
                match index_in_savepoint(tx, path, text, sha, ctx, words, Some(db::SEARCH_DOC_LIMIT_BYTES)).await {
                    Ok(o) => {
                        count(rep, o);
                        tracing::info!(path = %path, error = %e, "search document too large; indexing with a truncated search text");
                        let msg = format!(
                            "search document too large for Postgres; indexed with the search text truncated to {} bytes, so words near the end of the recipe are not searchable",
                            db::SEARCH_DOC_LIMIT_BYTES
                        );
                        let file_commit = last_commit_for(ctx.dir, ctx.head, path).await;
                        db::record_warning(tx, path, sha, Some(ctx.head), file_commit.as_deref(), db::DIAG_SEARCH_TRUNCATED, &msg).await?;
                        rep.errors.push(format!("{path}: warning: {msg}"));
                        None
                    }
                    Err(Err(fatal)) => return Err(fatal),
                    Err(Ok(e2)) if is_per_file_error(&e2) => Some(fail(db::DIAG_DATABASE, index_rejection(path, &e2))),
                    Err(Ok(e2)) => return Err(e2),
                }
            }
            Err(Ok(AppError::BadRequest(m))) => Some(fail(db::DIAG_PARSE, m)),
            Err(Ok(e)) if is_per_file_error(&e) => Some(fail(db::DIAG_DATABASE, index_rejection(path, &e))),
            Err(Ok(e)) => return Err(e),
        },
    };
    if let Some((class, message)) = failure {
        let raw = raw();
        let f = db::Failure { path, blob_sha: sha, class, message: &message, raw_source: Some(&raw) };
        record_failure(tx, rep, ctx, &f).await?;
    }
    Ok(())
}

/// The diagnostic for a file the database refused: a fixed text and an error id; the
/// database's own message (which can quote the data) is only logged. Diagnostics are open
/// reads (`/api/sync/status`, recipe details).
fn index_rejection(path: &str, e: &AppError) -> String {
    let id = crate::error::new_error_id();
    tracing::warn!(error_id = %id, path = %path, error = %e, "the index rejected a file");
    format!("the index rejected this file (a value it cannot store, or a database limit); error id {id}, the details are in the server log")
}

fn count(rep: &mut SyncReport, o: IndexOutcome) {
    match o {
        IndexOutcome::Created => rep.added += 1,
        IndexOutcome::Updated => rep.updated += 1,
        IndexOutcome::Unchanged => rep.unchanged += 1,
    }
}

/// The commit that last changed `path` as of `head` (for diagnostics), if it can be found.
async fn last_commit_for(dir: &Path, head: &str, path: &str) -> Option<String> {
    match git_output(dir, &["--literal-pathspecs", "log", "-1", "--format=%H", head, "--", path]).await {
        Ok((true, out)) => Some(String::from_utf8_lossy(&out).trim().to_string()).filter(|s| !s.is_empty()),
        _ => None,
    }
}

// Read-only git access that does not take the repository lock. Objects are immutable
// and refs are read atomically, so these are safe while another task fetches, resets or
// commits under the lock.

async fn git_output(dir: &Path, args: &[&str]) -> AppResult<(bool, Vec<u8>)> {
    crate::git::note_git_spawn(dir, args.iter().find(|a| !a.starts_with('-')).copied().unwrap_or(""));
    let out = tokio::time::timeout(
        Duration::from_secs(60),
        crate::git::command(Some(dir)).args(args).output(),
    )
    .await
    .map_err(|_| AppError::Git(format!("git {} timed out", args.first().unwrap_or(&""))))?
    .map_err(|e| AppError::Git(format!("cannot run git: {e}")))?;
    Ok((out.status.success(), out.stdout))
}

/// Commit sha of `rev`, or None if it does not resolve (or the clone is unusable).
async fn git_rev(dir: &Path, rev: &str) -> Option<String> {
    let spec = format!("{rev}^{{commit}}");
    match git_output(dir, &["rev-parse", "--verify", "--quiet", &spec]).await {
        Ok((true, out)) => Some(String::from_utf8_lossy(&out).trim().to_string()).filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// [`git_rev`] of `HEAD` and of `origin/<branch>`, with one `git rev-parse` when both name a
/// commit. Otherwise (a missing remote-tracking ref, no clone, any other output) the two
/// separate lookups, so each name resolves or is reported missing exactly as `git_rev` does.
async fn git_head_and_remote(dir: &Path, branch: &str) -> (Option<String>, Option<String>) {
    let remote = format!("origin/{branch}");
    let (head_spec, remote_spec) = ("HEAD^{commit}".to_string(), format!("{remote}^{{commit}}"));
    // `--` makes both names revisions; the output is one sha per name (and the `--`)
    if let Ok((true, out)) = git_output(dir, &["rev-parse", &head_spec, &remote_spec, "--"]).await {
        let text = String::from_utf8_lossy(&out);
        let shas: Vec<&str> = text.lines().map(str::trim).filter(|l| *l != "--").collect();
        if let [head, remote] = shas[..]
            && crate::git::is_full_sha(head)
            && crate::git::is_full_sha(remote)
        {
            return (Some(head.to_string()), Some(remote.to_string()));
        }
    }
    (git_rev(dir, "HEAD").await, git_rev(dir, &remote).await)
}

/// True when `ancestor` is known to the clone and reachable from `rev`.
async fn is_ancestor(dir: &Path, ancestor: &str, rev: &str) -> AppResult<bool> {
    Ok(git_output(dir, &["merge-base", "--is-ancestor", ancestor, rev]).await?.0)
}

/// The most bytes [`read_blobs`] reads into memory for one object when its caller names no
/// cap of its own: far above any recipe text (`INDEX_MAX_FILE_BYTES`, default 4 MB) or picture
/// (`IMAGE_MAX_BYTES`, default 3 MB) the server writes, so an ordinary repository reads as it
/// always did, but a repository cannot make the server allocate whatever size git reports.
pub const READ_BLOB_DEFAULT_CAP: u64 = 64 * 1024 * 1024;

/// What [`read_blobs_capped`] does with an object larger than its cap. Its content is never
/// read into memory either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverCap {
    /// Stop: the whole read fails with a fixed message ([`blob_too_large`]).
    Fail,
    /// Leave it out of the answer (a warning in the log) and read the others.
    Skip,
}

/// Objects larger than their cap that [`read_blobs_capped`] met since the process started
/// (skipped or failed), for tests and the log.
pub static BLOBS_OVER_CAP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The answer when a read of the repository meets an object larger than it may read (422):
/// a fixed text that names the limit, never the object or a path.
pub fn blob_too_large(cap: u64) -> AppError {
    AppError::Unprocessable {
        message: format!("a file in the recipe repository is larger than {cap} bytes, the most this server reads of one file; nothing was changed"),
        reason: "file_too_large",
        path: None,
    }
}

/// Read blobs by sha with one `git cat-file --batch` session, at most
/// [`READ_BLOB_DEFAULT_CAP`] bytes each ([`read_blobs_capped`] with [`OverCap::Fail`]).
async fn read_blobs(dir: &Path, shas: &[String]) -> AppResult<HashMap<String, Vec<u8>>> {
    read_blobs_capped(dir, shas, READ_BLOB_DEFAULT_CAP, OverCap::Fail).await
}

/// Read blobs by sha with one [`blobs::CatFile`] session. The size in git's header is checked
/// against `cap` before any content is read, so an object over it is never allocated: with
/// [`OverCap::Fail`] the read stops ([`blob_too_large`]); with [`OverCap::Skip`] it is left out
/// of the answer (drained when small, else the session is replaced) and the others are read.
/// A sha that is missing or not a blob is an error, as it always was.
#[doc(hidden)]
pub async fn read_blobs_capped(dir: &Path, shas: &[String], cap: u64, over: OverCap) -> AppResult<HashMap<String, Vec<u8>>> {
    let mut map = HashMap::new();
    if shas.is_empty() {
        return Ok(map);
    }
    crate::git::note_git_spawn(dir, "cat-file --batch");
    let work = async {
        let mut cat = blobs::CatFile::start(dir)?;
        for sha in shas {
            match cat.header(sha).await? {
                blobs::Header::Object { kind, size } if kind == "blob" => {
                    if size > cap {
                        BLOBS_OVER_CAP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if over == OverCap::Fail {
                            tracing::warn!(blob = %sha, size, cap, "a blob in the repository is larger than this read allows; the operation stops");
                            return Err(blob_too_large(cap));
                        }
                        tracing::warn!(blob = %sha, size, cap, "a blob in the repository is larger than this read allows; it is left out");
                        if size <= blobs::DRAIN_MAX {
                            cat.finish(size).await?;
                        } else {
                            // reading it through would take as long as reading it: a new session instead
                            std::mem::replace(&mut cat, blobs::CatFile::start(dir)?).close().await;
                        }
                        continue;
                    }
                    let mut buf = Vec::with_capacity(size as usize);
                    cat.read_into(size, &mut buf).await?;
                    cat.finish(0).await?;
                    map.insert(sha.clone(), buf);
                }
                _ => return Err(AppError::Git(format!("blob {sha} is not readable from the clone"))),
            }
        }
        cat.close().await;
        Ok::<_, AppError>(())
    };
    tokio::time::timeout(Duration::from_secs(120), work).await.map_err(|_| AppError::Git("git cat-file timed out".into()))??;
    Ok(map)
}
