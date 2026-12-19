//! The routes of Export backup and Import (docs/BACKUP.md). The rows are added to the route
//! table in one block ([`rows`]).
//!
//! Access: the export follows `read`, and the export with accounts `read` and `admin`. Every
//! import route follows `add`; a choice of "use imported" also needs `modify` and the
//! accounts part `admin`, which the handlers ask of the gate's [`Granted`] because the
//! route's rule cannot see the request body.
//!
//! The shopping part is not chosen: a whole export carries it when the visitor may see the
//! shopping lists (`shopping_read`, or an administrator), and an import takes it when the
//! visitor may change them (`shopping_write`, or an administrator). Otherwise it is left out,
//! and an import's report says `not_allowed`.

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
use crate::access::{Group, Rule};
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
                "a zip: simmer-backup.json, recipes/<the repository's files>; streamed; docs/BACKUP.md; CLI: simmer export-backup; not exposed over MCP",
            ),
            get(|State(s): State<AppService>, granted: Option<Extension<Granted>>, headers: HeaderMap| async move {
                let lists = may_see_lists(&s, &granted, &headers).await;
                export_with(s, Export::All, lists).await
            }),
        ),
        (
            ep(
                Rule::Group(Group::Read),
                "Export chosen recipes (Home: Select, then Export)",
                "POST",
                "/api/backup/export",
                "",
                "JSON {recipes: [id, slug or path, ...]}; the same archive with only those recipes and the pictures they use, no tag definitions, never accounts; goes back in through Import; an unknown reference is a 404; docs/BACKUP.md; the MCP tool recipes_export takes the same optional recipes list (as JSON, not an archive)",
            ),
            post(|State(s): State<AppService>, Json(b): Json<SelectionExport>| async move { export_with(s, Export::Selection(b.recipes), false).await }),
        ),
        (
            ep(
                Rule::AllOf(&[Group::Read, Group::Admin]),
                "Export backup with accounts",
                "GET",
                "/api/backup/export/full",
                "",
                "the same archive plus accounts/user-state.json (password hashes, never passwords; no settings, tokens or keys); CLI: simmer export-backup --with-accounts; not exposed over MCP",
            ),
            get(|State(s): State<AppService>, granted: Option<Extension<Granted>>, headers: HeaderMap| async move {
                let lists = may_see_lists(&s, &granted, &headers).await;
                export_with(s, Export::WithAccounts, lists).await
            }),
        ),
        (
            ep(
                Rule::Group(Group::Add),
                "Import: upload and preview",
                "POST",
                "/api/backup/import",
                "",
                "multipart/form-data: a backup archive, a zip of .cook files, .cook files, or the export of another recipe app (Paprika, Mealie, Tandoor, Nextcloud Cookbook, schema.org Recipe JSON; converted to Cooklang); changes nothing; answers the report with upload.id and preview_token; the upload waits on the server (SIMMER_IMPORT_STAGING_TTL_SECS); not exposed over MCP",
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
                "{git: {url, ref, subdir, username, password}} or {path, subdir}; https/http/ssh addresses must be public unless SIMMER_IMPORT_GIT_ALLOW_PRIVATE; file:// and paths inside SIMMER_IMPORT_ROOTS; changes nothing; answers like the upload, with upload.origin; CLI: simmer import --git; not exposed over MCP",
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
                "{preview_token, choices: {\"<index>\": keep_mine | use_imported | keep_both}, on_certain, on_probable, accounts, preview}; one commit; use_imported also needs modify, accounts needs admin; Idempotency-Key; CLI: simmer import; not exposed over MCP",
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

/// What this visitor may do beyond `add`. Without the gate (tests through `api_router`)
/// nobody is known and nothing is refused here.
fn rights(granted: &Option<Extension<Granted>>) -> ImportRights {
    match granted {
        Some(Extension(g)) => ImportRights { modify: g.require(Group::Modify).is_ok(), admin: g.require(Group::Admin).is_ok() },
        None => ImportRights::all(),
    }
}

/// May this visitor see the shopping lists (the shopping part of an export)? `shopping_read`
/// or an administrator. Without the gate, yes.
///
/// Where reading is open to anyone, the gate lets a read through without looking at the
/// session, so it knows the visitor only as anonymous; the session is looked at here then (a
/// read needs no CSRF token), so a logged-in visitor gets the lists they may see.
async fn may_see_lists(s: &AppService, granted: &Option<Extension<Granted>>, headers: &HeaderMap) -> bool {
    let Some(Extension(g)) = granted else { return true };
    let mut visitor = g.visitor;
    if visitor == Visitor::Anonymous
        && let Some(secret) = s.cfg.session_secret.as_deref()
        && let Some(sess) = super::session_from(headers, secret)
        && let SessionCheck::Valid { admin } = s.auth.validate(&sess).await
    {
        visitor = if admin { Visitor::Admin } else { Visitor::User };
    }
    [Group::ShoppingRead, Group::Admin].into_iter().any(|grp| Rule::Group(grp).decide(&s.cfg.access, visitor).allowed())
}

/// May this visitor change the shopping lists (the shopping part of an import)?
/// `shopping_write` or an administrator. Without the gate, yes.
fn may_change_lists(granted: &Option<Extension<Granted>>) -> bool {
    match granted {
        Some(Extension(g)) => g.require(Group::ShoppingWrite).is_ok() || g.require(Group::Admin).is_ok(),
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

async fn export_with(s: AppService, what: Export, lists: bool) -> AppResult<Response> {
    // the archive is written to an unnamed temporary file and streamed from there
    let dir = s.import_staging().dir().to_path_buf();
    let tmp = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)?;
        tempfile::tempfile_in(&dir)
    })
    .await
    .map_err(|e| AppError::Internal(format!("temporary file: {e}")))??;
    let selection = matches!(what, Export::Selection(_));
    let (manifest, mut file) = match what {
        Export::All => s.export_backup_with(tmp, false, lists).await?,
        Export::WithAccounts => s.export_backup_with(tmp, true, lists).await?,
        Export::Selection(refs) => s.export_selection(tmp, &refs).await?,
    };
    // a stat and a seek of the archive file: blocking calls, off the async workers
    let (len, file) = crate::blocking::unbounded(move || -> std::io::Result<_> {
        let len = file.metadata()?.len();
        std::io::Seek::rewind(&mut file)?;
        Ok((len, file))
    })
    .await??;
    let kind = if selection { "recipes" } else { "backup" };
    let name = format!("simmer-{kind}-{}.zip", manifest.created_at.format("%Y%m%d-%H%M%S"));
    let stream = tokio_util::io::ReaderStream::with_capacity(tokio::fs::File::from_std(file), 64 * 1024);
    let mut resp = Body::from_stream(stream).into_response();
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/zip"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(v) = HeaderValue::from_str(&super::content_disposition("attachment", &name)) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(resp)
}

/// Receive the files of a multipart upload into the upload's directory. The total is capped
/// while reading, so nothing larger than `max` is ever written.
async fn receive(mp: &mut Multipart, pending: &crate::backup::Pending, max: u64, max_files: usize) -> AppResult<Vec<Source>> {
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
        }
        out.flush().await?;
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
    let pending = {
        let (staging, svc) = (staging.clone(), s.clone());
        tokio::task::spawn_blocking(move || {
            svc.sweep_import_staging();
            staging.check_room(declared.unwrap_or(0))?;
            staging.begin()
        })
        .await
        .map_err(|e| AppError::Internal(format!("staging area: {e}")))??
    };
    let sources = match receive(&mut mp, &pending, max, s.cfg.security.import_max_files).await {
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
    let report = s.backup_import_with(&staged.id, BackupImportRequest::default(), rights(&granted), may_change_lists(&granted), BulkOptions { preview: true, ..Default::default() }).await;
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
    let s = s.as_caller(caller_of(&actor));
    let rules = SourceRules { allow_private: s.cfg.security.import_git_allow_private, any_path: false };
    let staged = s.stage_import_source(source, rules).await?;
    let report = s.backup_import_with(&staged.id, BackupImportRequest::default(), rights(&granted), may_change_lists(&granted), BulkOptions { preview: true, ..Default::default() }).await;
    match report {
        Ok(r) => Ok((StatusCode::CREATED, Json(r)).into_response()),
        Err(e) => {
            s.import_staging().remove_async(&staged.id).await;
            Err(e)
        }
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
            && let Err(refusal) = g.require(Group::Admin)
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
    match s.as_caller(caller_of(&actor)).backup_import_with(&id, req, rights(&granted), may_change_lists(&granted), opts).await {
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
