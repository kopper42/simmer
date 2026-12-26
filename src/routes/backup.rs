//! The routes of Export backup and Import (docs/BACKUP.md). The rows are added to the route
//! table in one block ([`rows`]).
//!
//! Access: the export follows `read`. The export with accounts needs the administrator role,
//! whatever the level of the `admin` group is, with `read` and `admin` not off
//! ([`Rule::Administrator`]). Every import route follows `add`; a choice of "use imported"
//! also needs `modify`, and the accounts part the administrator role with `admin` not off,
//! which the handlers ask of the gate's [`Granted`] because the route's rule cannot see the
//! request body. With `admin = "user"` an ordinary user reaches the administration features,
//! but never the accounts: their password hashes, or an account of their own making.
//!
//! The shopping part is not chosen: a whole export carries it when the visitor may see the
//! shopping lists (`shopping_read`, or the administrator role), and an import takes it when
//! the visitor may change them (`shopping_write`, or the administrator role). Otherwise it is
//! left out, and an import's report says `not_allowed`. The meal plan part follows
//! `meal_plan_read` and `meal_plan_write` in the same way.

use std::collections::BTreeMap;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Extension, Multipart, Path, Query};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, MethodRouter};
use axum::Json;
use serde_json::json;
use tokio::io::AsyncWriteExt;

use super::{caller_of, ep, header_str, Endpoint, Granted, State};
use crate::access::{Decision, Group, Rule};
use crate::access::Visitor;
use crate::auth::{Actor, SessionCheck};
use crate::backup::{Choice, Choices, Source};
use crate::error::{AppError, AppResult};
use crate::models::BulkOptions;
use crate::service::live::Live;
use crate::service::{AppService, BackupImportRequest, GitSource, ImportRights, ImportSource, SourceRules};

pub(super) fn rows() -> Vec<(Endpoint, MethodRouter<Live>)> {
    vec![
        (
            ep(
                Rule::Group(Group::Read),
                "Export backup (recipes, pictures, tag definitions)",
                "GET",
                "/api/backup/export",
                "",
                "a zip: simmer-backup.json, recipes/<the repository's files>; streamed; at most 4 exports at once (2 without a login), else 503 with Retry-After; docs/BACKUP.md; CLI: simmer export-backup; not exposed over MCP",
            ),
            get(|State(s): State<AppService>, granted: Option<Extension<Granted>>, headers: HeaderMap| async move {
                let visitor = visitor_of(&s, &granted, &headers).await;
                let seen = seen_by(&s, visitor);
                export_with(s, Export::All, seen, visitor).await
            }),
        ),
        (
            ep(
                Rule::Group(Group::Read),
                "Export chosen recipes (Home: Select, then Export)",
                "POST",
                "/api/backup/export",
                "",
                "JSON {recipes: [id, slug or path, ...]} (at most 500); the same archive with only those recipes and the pictures they use, no tag definitions, never accounts; goes back in through Import; an unknown reference is a 404; docs/BACKUP.md; the MCP tool recipes_export takes the same optional recipes list (as JSON, not an archive)",
            ),
            post(|State(s): State<AppService>, granted: Option<Extension<Granted>>, headers: HeaderMap, Json(b): Json<SelectionExport>| async move {
                let visitor = visitor_of(&s, &granted, &headers).await;
                export_with(s, Export::Selection(b.recipes), Seen::default(), visitor).await
            }),
        ),
        (
            ep(
                Rule::Administrator(&[Group::Read, Group::Admin]),
                "Export backup with accounts",
                "GET",
                "/api/backup/export/full",
                "",
                "the same archive plus accounts/user-state.json (password hashes, never passwords; no settings, tokens or keys); the export limits as above; the administrator role whatever access.admin says; CLI: simmer export-backup --with-accounts; not exposed over MCP",
            ),
            get(|State(s): State<AppService>, granted: Option<Extension<Granted>>, headers: HeaderMap| async move {
                let visitor = visitor_of(&s, &granted, &headers).await;
                let seen = seen_by(&s, visitor);
                export_with(s, Export::WithAccounts, seen, visitor).await
            }),
        ),
        (
            ep(
                Rule::Group(Group::Add),
                "Import: upload and preview",
                "POST",
                "/api/backup/import",
                "",
                "multipart/form-data: a backup archive, a zip of .cook files, .cook files, or the export of another recipe app (Paprika, Mealie, Tandoor, Nextcloud Cookbook, schema.org Recipe JSON; converted to Cooklang); changes nothing; answers the report with upload.id and preview_token; the upload waits on the server (SIMMER_IMPORT_STAGING_TTL_SECS); room for the declared length, or IMPORT_UPLOAD_MAX_BYTES without one, is reserved before it is read (503 when there is none); not exposed over MCP",
            ),
            // the handler enforces IMPORT_UPLOAD_MAX_BYTES while it receives
            post(upload).layer(DefaultBodyLimit::disable()),
        ),
        (
            ep(
                Rule::Group(Group::Add),
                "Import: from a git repository or a folder on the server",
                "POST",
                "/api/backup/import/source",
                "",
                "{git: {url, ref, subdir, username, password}} or {path, subdir}; an https or http address for add; an ssh address (the server's own key), a file:// address, a path or {path} needs the administrator role whatever access.admin says; https/http/ssh addresses must be public unless SIMMER_IMPORT_GIT_ALLOW_PRIVATE; file:// and paths inside SIMMER_IMPORT_ROOTS; changes nothing; answers like the upload, with upload.origin; a git address: one import per user and 3 on the server at once (429 busy), room for IMPORT_UNPACKED_MAX_BYTES reserved (503), the clone stopped once it grows past that (413); CLI: simmer import --git; not exposed over MCP",
            ),
            post(from_source),
        ),
        (
            ep(
                Rule::Group(Group::Add),
                "Import: from web addresses",
                "POST",
                "/api/backup/import/urls",
                "",
                "{urls: [\"https://...\", ...]} (1 to SIMMER_IMPORT_URLS_MAX, duplicates read once); 202 with upload.id and progress; the addresses are read in the background, a few side by side (at most 2 per site, one AI request at a time) (schema.org data without AI, else the AI model, which needs the ai group: without it such an address is a failed item) and staged; poll the progress, then preview and apply as for an upload; CLI: simmer import --urls; not exposed over MCP",
            ),
            post(from_urls),
        ),
        (
            ep(
                Rule::Group(Group::Add),
                "Import: progress of reading web addresses",
                "GET",
                "/api/backup/import/{id}/progress",
                "",
                "state (reading, ready, failed, cancelled), done, total, current, items [{url, status, title, method, reason}]; not exposed over MCP",
            ),
            get(url_progress),
        ),
        (
            ep(
                Rule::Group(Group::Add),
                "Import: apply with choices",
                "POST",
                "/api/backup/import/{id}",
                "",
                "{preview_token, choices: {\"<index>\": keep_mine | use_imported | keep_both}, on_certain, on_probable, accounts, preview}; one commit; use_imported also needs modify, accounts needs the administrator role whatever access.admin says, and admin not off; Idempotency-Key; CLI: simmer import; not exposed over MCP",
            ),
            post(apply),
        ),
        (
            ep(
                Rule::Group(Group::Add),
                "Import: add the sample recipes",
                "POST",
                "/api/import/samples",
                "",
                "the twelve sample recipes built into the server, with their tag definitions and pictures, through the same import; ?preview=true changes nothing; recipes the collection has already are kept, so a second run adds nothing; definitions need modify; not exposed over MCP",
            ),
            post(samples),
        ),
        (
            ep(Rule::Group(Group::Add), "Import: discard an upload", "DELETE", "/api/backup/import/{id}", "", "removes the waiting upload; not exposed over MCP"),
            delete(discard),
        ),
        (
            ep(
                Rule::Group(Group::Add),
                "Import: read an uploaded recipe",
                "GET",
                "/api/backup/import/{id}/recipes/{index}",
                "",
                "the uploaded text of one recipe (text/plain), to show next to the collection's; not exposed over MCP",
            ),
            get(staged_text),
        ),
    ]
}

/// What this visitor may do beyond `add`. The accounts part needs the administrator role and
/// `admin` not off, never only the level of `admin`. Without the gate (tests through
/// `api_router`) nobody is known and nothing is refused here.
fn rights(granted: &Option<Extension<Granted>>) -> ImportRights {
    match granted {
        Some(Extension(g)) => ImportRights {
            modify: g.require(Group::Modify).is_ok(),
            accounts: g.require_administrator(ACCOUNTS).is_ok(),
            admin: g.is_administrator(),
        },
        None => ImportRights::all(),
    }
}

/// The groups that must be on for the accounts part of an import, beside the administrator
/// role.
const ACCOUNTS: &[Group] = &[Group::Admin];

/// What of the household's state this visitor may see, for an export.
#[derive(Debug, Clone, Copy, Default)]
struct Seen {
    /// The shopping lists: `shopping_read` or the administrator role.
    lists: bool,
    /// The meal plan: `meal_plan_read` or the administrator role.
    plan: bool,
}

/// Who is asking, for an export: the gate's visitor, with the session looked at when the gate
/// did not. `None` without the gate (tests through the bare router), which counts as logged
/// in with every right.
///
/// Where reading is open to anyone, the gate lets a read through without looking at the
/// session, so it knows the visitor only as anonymous; the session is looked at here then (a
/// read needs no CSRF token), so a logged-in visitor gets what they may see, and the export
/// slot of a logged-in visitor ([`crate::export_lane`]).
pub(super) async fn visitor_of(s: &AppService, granted: &Option<Extension<Granted>>, headers: &HeaderMap) -> Option<Visitor> {
    let Some(Extension(g)) = granted else { return None };
    let mut visitor = g.visitor;
    if visitor == Visitor::Anonymous
        && let Some(secret) = s.cfg.session_secret.as_deref()
        && let Some(sess) = super::session_from(headers, secret)
        && let SessionCheck::Valid { admin } = s.auth.validate(&sess).await
    {
        visitor = if admin { Visitor::Admin } else { Visitor::User };
    }
    Some(visitor)
}

/// May this visitor see the shopping lists and the meal plan (the shopping and meal plan parts
/// of an export)? `shopping_read`, `meal_plan_read`, or the administrator role (not the level
/// of `admin`). Without the gate (`None`), yes.
fn seen_by(s: &AppService, visitor: Option<Visitor>) -> Seen {
    let Some(visitor) = visitor else { return Seen { lists: true, plan: true } };
    let may = |grp: Group| visitor == Visitor::Admin || Rule::Group(grp).decide(&s.cfg.access, visitor).allowed();
    Seen { lists: may(Group::ShoppingRead), plan: may(Group::MealPlanRead) }
}

/// May this visitor change the shopping lists (the shopping part of an import)?
/// `shopping_write` or the administrator role. Without the gate, yes.
fn may_change_lists(granted: &Option<Extension<Granted>>) -> bool {
    match granted {
        Some(Extension(g)) => g.is_administrator() || g.require(Group::ShoppingWrite).is_ok(),
        None => true,
    }
}

/// May this visitor change the meal plan (the meal plan part of an import)? `meal_plan_write`
/// or the administrator role. Without the gate, yes.
fn may_change_plan(granted: &Option<Extension<Granted>>) -> bool {
    match granted {
        Some(Extension(g)) => g.is_administrator() || g.require(Group::MealPlanWrite).is_ok(),
        None => true,
    }
}

/// `POST /api/backup/export`: the recipes to put into the archive.
#[derive(Debug, serde::Deserialize)]
struct SelectionExport {
    recipes: Vec<String>,
}

/// What an export puts into the archive.
enum Export {
    All,
    WithAccounts,
    /// These recipes only (references), never accounts.
    Selection(Vec<String>),
}

/// An export through the export lane ([`crate::export_lane`]): a slot first (503 at once when
/// none is free), then the archive, written to a temporary file whose bytes are reserved,
/// then a producer task that streams it under the idle timeout and the deadline.
async fn export_with(s: AppService, what: Export, seen: Seen, visitor: Option<Visitor>) -> Response {
    let lane = s.export_lane.clone();
    let slot = match lane.try_enter(visitor == Some(Visitor::Anonymous)) {
        Ok(slot) => slot,
        Err(refused) => return refused,
    };
    let selection = matches!(what, Export::Selection(_));
    let svc = s.clone();
    let written = lane
        .write_archive(&slot, s.import_staging(), |tmp| async move {
            match what {
                Export::All => svc.export_backup_with(tmp, false, seen.lists, seen.plan).await,
                Export::WithAccounts => svc.export_backup_with(tmp, true, seen.lists, seen.plan).await,
                Export::Selection(refs) => svc.export_selection(tmp, &refs).await,
            }
        })
        .await;
    let (manifest, download) = match written {
        Ok(w) => w,
        Err(refused) => return refused,
    };
    let kind = if selection { "recipes" } else { "backup" };
    let name = format!("simmer-{kind}-{}.zip", manifest.created_at.format("%Y%m%d-%H%M%S"));
    let mut headers = vec![(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))];
    if let Ok(v) = HeaderValue::from_str(&super::content_disposition("attachment", &name)) {
        headers.push((header::CONTENT_DISPOSITION, v));
    }
    lane.respond(slot, download, "application/zip", &headers)
}

/// `GET /api/export` (the zip, or `json` for `{count, files}`) through the export lane, like
/// the backup exports: a slot first, then the archive or the JSON, then the producer task.
pub(super) async fn export_recipes(s: AppService, granted: &Option<Extension<Granted>>, headers: &HeaderMap, json: bool) -> Response {
    let visitor = visitor_of(&s, granted, headers).await;
    let lane = s.export_lane.clone();
    let slot = match lane.try_enter(visitor == Some(Visitor::Anonymous)) {
        Ok(slot) => slot,
        Err(refused) => return refused,
    };
    if json {
        let svc = s.clone();
        let built = lane.write_archive(&slot, s.import_staging(), |tmp| async move {
            svc.export_json_into(tmp).await.map(|f| ((), f))
        }).await;
        return match built {
            Ok(((), download)) => lane.respond(slot, download, "application/json", &[]),
            Err(refused) => refused,
        };
    }
    // written to an unnamed temporary file and streamed from there, so the archive (pictures
    // included) is never held in memory as a whole
    let svc = s.clone();
    let written = lane.write_archive(&slot, s.import_staging(), |tmp| async move { svc.export_zip_into(tmp).await.map(|f| ((), f)) }).await;
    match written {
        Ok(((), download)) => {
            let headers = [(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"recipes.zip\""))];
            lane.respond(slot, download, "application/zip", &headers)
        }
        Err(refused) => refused,
    }
}

/// The answer when the bytes an upload may still write cannot be reserved (503).
pub(super) const NO_ROOM_FOR_UPLOAD: &str =
    "there is not enough room on the server for this upload right now; finish or discard an import that waits here, or try again later (an upload that is not applied is removed by itself)";

/// Receive the files of a multipart upload into the upload's directory. The total is capped
/// while reading, so nothing larger than `max` is ever written. `room` holds what the upload
/// may still write ([`upload`]): it is given back as the bytes reach the disk, where the staging
/// area's own count sees them, so nothing is counted twice.
async fn receive(mp: &mut Multipart, pending: &crate::backup::Pending, max: u64, max_files: usize, room: &mut crate::export_lane::Reservation) -> AppResult<Vec<Source>> {
    let reserved = room.bytes();
    let too_large = || AppError::PayloadTooLarge(format!("the upload is larger than {max} bytes (IMPORT_UPLOAD_MAX_BYTES)"));
    let mut sources = vec![];
    let mut total = 0u64;
    while let Some(mut field) = mp.next_field().await.map_err(|e| AppError::BadRequest(format!("multipart: {e}")))? {
        let name = field.file_name().map(str::to_string).or_else(|| field.name().map(str::to_string)).unwrap_or_default();
        if sources.len() >= max_files {
            return Err(AppError::BadRequest(format!("more than {max_files} files in one upload (IMPORT_MAX_FILES); put them into one zip archive")));
        }
        let path = pending.raw_path(sources.len());
        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create_new(true).mode(0o600);
        // buffered: each write of a tokio file is a trip to the blocking pool, and multipart
        // chunks are small. The cap is checked before a chunk is buffered, so nothing beyond
        // it is ever written; on an error the caller removes the whole upload directory.
        let mut out = tokio::io::BufWriter::with_capacity(256 * 1024, opts.open(&path).await?);
        while let Some(chunk) = field.chunk().await.map_err(|e| AppError::BadRequest(format!("multipart: {e}")))? {
            total += chunk.len() as u64;
            if total > max {
                return Err(too_large());
            }
            out.write_all(&chunk).await?;
            // what the buffer passed on is on the disk now
            room.shrink_to(reserved.saturating_sub(total - out.buffer().len() as u64));
        }
        out.flush().await?;
        room.shrink_to(reserved.saturating_sub(total));
        sources.push(Source { name, path });
    }
    Ok(sources)
}

async fn upload(State(s): State<AppService>, actor: Option<Extension<Actor>>, granted: Option<Extension<Granted>>, headers: HeaderMap, mut mp: Multipart) -> AppResult<Response> {
    let s = s.as_caller(caller_of(&actor));
    let max = s.cfg.security.import_upload_max_bytes;
    let declared = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
    // the multipart framing adds a little to the files themselves
    if declared.is_some_and(|n| n > max.saturating_add(1024 * 1024)) {
        return Err(AppError::PayloadTooLarge(format!("the upload is larger than {max} bytes (IMPORT_UPLOAD_MAX_BYTES)")));
    }
    let staging = s.import_staging();
    // Room for everything the upload may still write is reserved before a byte is read, in
    // the budget the exports reserve in: the declared length, or the route's cap when the
    // body comes without one (chunked). Reserving the whole cap up front, rather than in
    // steps, refuses an upload that could not finish before it has written anything, and
    // bounds the uploads that run side by side by the room there is. The reservation is
    // given back as the bytes reach the disk, and the rest when the upload ends either way.
    let want = declared.map_or(max, |n| n.min(max));
    let (pending, mut room) = {
        let (staging, svc) = (staging.clone(), s.clone());
        tokio::task::spawn_blocking(move || {
            svc.sweep_import_staging();
            let room = svc.export_lane.reserve_incoming(&staging, want).ok_or_else(|| AppError::Unavailable(NO_ROOM_FOR_UPLOAD.into()))?;
            Ok::<_, AppError>((staging.begin()?, room))
        })
        .await
        .map_err(|e| AppError::Internal(format!("staging area: {e}")))??
    };
    let received = receive(&mut mp, &pending, max, s.cfg.security.import_max_files, &mut room).await;
    drop(room);
    let sources = match received {
        Ok(v) if v.is_empty() => {
            pending.discard_async().await;
            return Err(AppError::BadRequest("no files given: send a backup archive, a zip of .cook files, .cook files or another app's export as multipart/form-data".into()));
        }
        Ok(v) => v,
        Err(e) => {
            pending.discard_async().await;
            return Err(e);
        }
    };
    let staged = s.stage_import(pending, sources).await?;
    let report = s.backup_import_with(&staged.id, BackupImportRequest::default(), rights(&granted), may_change_lists(&granted), may_change_plan(&granted), BulkOptions { preview: true, ..Default::default() }).await;
    match report {
        Ok(r) => Ok((StatusCode::CREATED, Json(r)).into_response()),
        Err(e) => {
            staging.remove_async(&staged.id).await;
            Err(e)
        }
    }
}

/// `POST /api/backup/import/source`. No `Debug`: it carries a password.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceBody {
    git: Option<GitBody>,
    /// A folder on the server.
    path: Option<String>,
    /// A folder inside `path`.
    subdir: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct GitBody {
    url: String,
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    subdir: Option<String>,
    username: Option<String>,
    password: Option<String>,
}

/// Body of the source route: at most this many bytes.
const SOURCE_BODY_LIMIT: usize = 64 * 1024;

async fn from_source(State(s): State<AppService>, actor: Option<Extension<Actor>>, granted: Option<Extension<Granted>>, headers: HeaderMap, body: Body) -> AppResult<Response> {
    let Some(bytes) = super::read_capped(&headers, body, SOURCE_BODY_LIMIT).await else {
        return Err(AppError::PayloadTooLarge(format!("request body larger than {SOURCE_BODY_LIMIT} bytes")));
    };
    // the parse error never quotes the body: it may hold a password
    let b: SourceBody = serde_json::from_slice(&bytes).map_err(|e| {
        AppError::BadRequest(format!(
            "the request body is not the expected JSON (line {}, column {}); send {{\"git\": {{\"url\": ...}}}} or {{\"path\": ...}}",
            e.line(),
            e.column()
        ))
    })?;
    let source = match (b.git, b.path) {
        (Some(g), None) => {
            if b.subdir.is_some() {
                return Err(AppError::BadRequest("for a git repository the folder inside it goes in `git.subdir`".into()));
            }
            ImportSource::Git(GitSource { url: g.url, git_ref: g.git_ref, subdir: g.subdir, username: g.username, password: g.password })
        }
        (None, Some(path)) => ImportSource::Directory { path, subdir: b.subdir },
        _ => return Err(AppError::BadRequest("give either `git` (a repository) or `path` (a folder on the server), not both".into())),
    };
    // a folder on the server, a repository on its disk, or one reached with its own ssh key:
    // the administrator role, decided before anything touches the disk or the network
    if let Some(Extension(g)) = &granted
        && reaches_the_server(&source)?
        && let Some(refusal) = server_side_refusal(g)
    {
        return Ok(refusal);
    }
    let s = s.as_caller(caller_of(&actor));
    let rules = SourceRules { allow_private: s.cfg.security.import_git_allow_private, any_path: false };
    let staged = s.stage_import_source(source, rules).await?;
    let report = s.backup_import_with(&staged.id, BackupImportRequest::default(), rights(&granted), may_change_lists(&granted), may_change_plan(&granted), BulkOptions { preview: true, ..Default::default() }).await;
    match report {
        Ok(r) => Ok((StatusCode::CREATED, Json(r)).into_response()),
        Err(e) => {
            s.import_staging().remove_async(&staged.id).await;
            Err(e)
        }
    }
}

/// The groups that must be on for an import that uses the server itself (a folder on its disk,
/// a repository on its disk or over ssh with its own key), beside the administrator role: the
/// route's own `add`, as for `POST /api/import/dir`.
pub(super) const SERVER_SIDE: &[Group] = &[Group::Add];

/// Does this source use what only the server has: its disk (a folder, a local path or
/// `file://` repository) or its ssh key? An https or http address is what any visitor could
/// read themselves. An address that cannot be parsed is the parser's own error, for anyone.
fn reaches_the_server(source: &ImportSource) -> AppResult<bool> {
    Ok(match source {
        ImportSource::Directory { .. } => true,
        ImportSource::Git(g) => !matches!(crate::git::remote::parse(&g.url)?.kind(), crate::git::remote::Kind::Http),
    })
}

/// The refusal of an import that uses the server itself, for a visitor without the
/// administrator role: the gate's answer ([`Rule::Administrator`] with [`SERVER_SIDE`]), with a
/// message that says what to do instead. `None`: allowed.
fn server_side_refusal(g: &Granted) -> Option<Response> {
    match Rule::Administrator(SERVER_SIDE).decide(&g.access, g.visitor) {
        Decision::Allow => None,
        d @ Decision::Forbidden(group) => {
            let message = "only an administrator may import from an ssh address or from a folder on this server (both use the server's own key or disk); use an https:// address, or ask an administrator";
            Some((d.status(), Json(json!({ "error": { "code": d.code(), "message": message, "group": group.name() } }))).into_response())
        }
        d => Some(d.refusal(false)),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct UrlsBody {
    urls: Vec<String>,
}

/// Body of the web addresses route: at most this many bytes (1000 addresses of 2000
/// characters fit).
const URLS_BODY_LIMIT: usize = 2 * 1024 * 1024 + 64 * 1024;

/// `POST /api/backup/import/urls`. The route needs the `add` group. A page without recipe data
/// is read by the AI model, which needs the `ai` group as on the draft route: for a visitor
/// without it the batch is read with AI drafts withheld
/// ([`crate::features::AiSwitches::drafts_withheld`]), so the pages that carry recipe data are
/// read and every other address is a failed item that says why. The model is never asked.
async fn from_urls(State(s): State<AppService>, actor: Option<Extension<Actor>>, granted: Option<Extension<Granted>>, headers: HeaderMap, body: Body) -> AppResult<Response> {
    // without the gate (tests through `api_router`) nobody is known and nothing is withheld
    let s = match granted.is_some_and(|Extension(g)| g.require(Group::Ai).is_err()) {
        false => s,
        true => {
            let mut cfg = (*s.cfg).clone();
            cfg.ai.drafts_withheld = true;
            let mut s = s;
            s.cfg = std::sync::Arc::new(cfg);
            s
        }
    };
    let Some(bytes) = super::read_capped(&headers, body, URLS_BODY_LIMIT).await else {
        return Err(AppError::PayloadTooLarge(format!("request body larger than {URLS_BODY_LIMIT} bytes")));
    };
    let b: UrlsBody = serde_json::from_slice(&bytes).map_err(|e| AppError::BadRequest(format!("the request body is not the expected JSON ({e}); send {{\"urls\": [\"https://...\"]}}")))?;
    let started = s.as_caller(caller_of(&actor)).start_url_import(b.urls).await?;
    Ok((StatusCode::ACCEPTED, Json(started)).into_response())
}

async fn url_progress(State(s): State<AppService>, actor: Option<Extension<Actor>>, Path(id): Path<String>) -> AppResult<Response> {
    let p = s.as_caller(caller_of(&actor)).url_import_progress_async(&id).await?;
    let mut resp = Json(p).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyBody {
    /// Compute the report with these choices and change nothing.
    #[serde(default)]
    preview: bool,
    preview_token: Option<String>,
    on_certain: Option<Choice>,
    on_probable: Option<Choice>,
    /// Recipe `index` (as text) -> choice.
    #[serde(default)]
    choices: BTreeMap<String, Choice>,
    /// Take in the accounts part.
    #[serde(default)]
    accounts: bool,
}

async fn apply(
    State(s): State<AppService>,
    actor: Option<Extension<Actor>>,
    granted: Option<Extension<Granted>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<ApplyBody>>,
) -> Response {
    let b = body.map(|b| b.0).unwrap_or_default();
    let mut choices = Choices { on_certain: b.on_certain, on_probable: b.on_probable, items: BTreeMap::new() };
    for (k, c) in &b.choices {
        match k.trim().parse::<usize>() {
            Ok(i) => {
                choices.items.insert(i, *c);
            }
            Err(_) => return AppError::BadRequest(format!("choices: {k:?} is not a recipe number (the `index` of an item of the preview)")).into_response(),
        }
    }
    // the gate's own answers (401, 403, switched off) for what the route's rule does not cover
    if let Some(Extension(g)) = &granted {
        if choices.replaces()
            && let Err(refusal) = g.require(Group::Modify)
        {
            return refusal;
        }
        if b.accounts
            && let Err(refusal) = g.require_administrator(ACCOUNTS)
        {
            return refusal;
        }
    }
    let key = match header_str(&headers, "idempotency-key") {
        Ok(k) => k.map(str::to_string),
        Err(e) => return e.into_response(),
    };
    let opts = BulkOptions { preview: b.preview, preview_token: b.preview_token, expected_revision: None, idempotency_key: key, latest: false };
    let req = BackupImportRequest { choices, accounts: b.accounts };
    match s.as_caller(caller_of(&actor)).backup_import_with(&id, req, rights(&granted), may_change_lists(&granted), may_change_plan(&granted), opts).await {
        Ok(r) => Json(r).into_response(),
        Err(e) => e.into_response(),
    }
}

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SamplesQuery {
    #[serde(default)]
    preview: bool,
}

/// `POST /api/import/samples`: preview or apply the import of the sample recipes.
async fn samples(State(s): State<AppService>, actor: Option<Extension<Actor>>, granted: Option<Extension<Granted>>, Query(q): Query<SamplesQuery>) -> AppResult<Json<crate::service::BackupImportReport>> {
    s.as_caller(caller_of(&actor)).import_samples(rights(&granted), q.preview).await.map(Json)
}

async fn discard(State(s): State<AppService>, actor: Option<Extension<Actor>>, Path(id): Path<String>) -> AppResult<Json<serde_json::Value>> {
    // reads upload.json and removes the upload's directory: on the blocking pool
    let s = s.as_caller(caller_of(&actor));
    crate::blocking::unbounded(move || s.discard_import(&id)).await??;
    Ok(Json(json!({ "ok": true })))
}

async fn staged_text(State(s): State<AppService>, actor: Option<Extension<Actor>>, Path((id, index)): Path<(String, usize)>) -> AppResult<Response> {
    let s = s.as_caller(caller_of(&actor));
    let (name, text) = crate::blocking::unbounded(move || s.staged_recipe_text(&id, index)).await??;
    let file = name.rsplit('/').next().unwrap_or(&name).to_string();
    let mut resp = text.into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(v) = HeaderValue::from_str(&super::content_disposition("inline", &file)) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(resp)
}
