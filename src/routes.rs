//! HTTP routes. The router is built from [`table`], the single list of
//! "UI action -> HTTP endpoint -> MCP tool" rows, so the parity document in
//! docs/MCP.md and the test in tests/parity.rs can never drift from what is served.
//! Every row also names who may call it (an access group or a fixed rule, [`crate::access`]);
//! the gate ([`auth`]) looks up the group's level in the `[access]` settings.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Extension, FromRequestParts, Multipart, Path, Query, RawQuery, Request, State as AxState};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put, MethodRouter};
use axum::{Json, Router};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use tower_http::trace::TraceLayer;

use crate::access::{self, AccessConfig, Decision, Group, OpenWriteLimiter, Rule, Visitor};
use crate::auth::{self, Actor, ClientAddr, SessionCheck};
use crate::error::{AppError, AppResult};
use crate::models::*;
use crate::service::live::Live;
use crate::service::AppService;

mod backup;
mod compression;
mod meal_plan;
mod meal_plan_feed;
mod shopping;
mod shopping_sync;
pub mod etag;


/// One row of the parity table.
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub ui_action: &'static str,
    pub method: &'static str,
    pub path: &'static str,
    /// MCP tool with the same behaviour ("" = intentionally not exposed over MCP).
    pub tool: &'static str,
    /// Who may call it: the access group whose level the gate looks up, or one of the fixed
    /// rules (docs/ACCESS.md). There is no default: a row cannot be written without one.
    pub rule: Rule,
    pub note: &'static str,
}

fn ep(rule: Rule, ui_action: &'static str, method: &'static str, path: &'static str, tool: &'static str, note: &'static str) -> Endpoint {
    Endpoint { ui_action, method, path, tool, rule, note }
}

/// The caller a write is attributed to and its idempotency keys are bound to: the web
/// session's uid, or `visitor` for someone who is not logged in (where the access settings
/// let them write). The gate inserts the [`Actor`] of every request it lets through;
/// `internal` is only seen through [`api_router`] in tests. `bearer` no longer occurs on the
/// web API (the token is for `/mcp` only).
fn caller_of(actor: &Option<Extension<Actor>>) -> Caller {
    match actor {
        Some(Extension(Actor::User(uid))) => Caller::user(uid),
        Some(Extension(Actor::Api)) => Caller::bearer(),
        Some(Extension(Actor::Visitor)) => Caller::visitor(),
        None => Caller::internal(),
    }
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> AppResult<Option<&'a str>> {
    match h.get(name) {
        None => Ok(None),
        Some(v) => v.to_str().map(|s| Some(s.trim()).filter(|s| !s.is_empty())).map_err(|_| AppError::BadRequest(format!("{name} must be visible ASCII"))),
    }
}

/// `Idempotency-Key` header plus the expected revision from the body/query and/or
/// `If-Match` (they must agree when both are sent).
fn write_options(h: &HeaderMap, revision: Option<String>) -> AppResult<WriteOptions> {
    let idempotency_key = header_str(h, "idempotency-key")?.map(str::to_string);
    let from_body = crate::service::normalize_revision(revision.as_deref());
    let from_header = crate::service::normalize_revision(header_str(h, "if-match")?);
    let expected_revision = match (from_body, from_header) {
        (Some(a), Some(b)) if a != b => {
            return Err(AppError::BadRequest("expected_revision and If-Match disagree; send one of them".into()));
        }
        (a, b) => a.or(b),
    };
    Ok(WriteOptions { idempotency_key, expected_revision })
}

/// A multi-file operation's request body: the operation's own fields plus the preview
/// fields ([`BulkParams`]).
#[derive(Debug, serde::Deserialize)]
struct WithBulk<T> {
    #[serde(flatten)]
    inner: T,
    #[serde(flatten)]
    bulk: BulkParams,
}

/// Options of a multi-file operation: preview fields plus the `Idempotency-Key` header.
fn bulk_options(h: &HeaderMap, p: &BulkParams) -> AppResult<BulkOptions> {
    Ok(BulkOptions::from_params(p, header_str(h, "idempotency-key")?.map(str::to_string)))
}

macro_rules! kind_routes {
    ($kind:literal, $base:literal, $ui:literal, $plural:literal, $lst:literal, $crt:literal, $ren:literal, $del:literal, $mrg:literal, $asg:literal, $una:literal) => {{
        let mut v: Vec<(Endpoint, MethodRouter<Live>)> = vec![];
        v.push((
            ep(Rule::Group(Group::Read), concat!("List ", $plural, " (filter chips in the UI)"), "GET", $base, $lst, "weak ETag; If-None-Match answers 304 (after the access check); Cache-Control: no-cache, private unless read is open to anyone"),
            get(|State(s): State<AppService>, headers: HeaderMap| async move {
                let dir = s.cfg.repo_dir.to_string_lossy().into_owned();
                etag::conditional(&s, &headers, $base, &[&dir], || s.tag_listing($kind)).await
            }),
        ));
        v.push((
            ep(Rule::Group(Group::Modify), concat!("Create ", $ui), "POST", $base, $crt, "defines it in recipe-taxonomy.json (one commit); preview / preview_token, or expected_revision of the definitions file when no recipes are given; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<WithBulk<TagCreate>>| async move {
                let opts = bulk_options(&headers, &b.bulk)?;
                s.as_caller(caller_of(&actor)).create_tag_opts($kind, b.inner, opts).await.map(Json)
            }),
        ));
        v.push((
            ep(Rule::Group(Group::Modify), concat!("Rename ", $ui), "PUT", concat!($base, "/{name}"), $ren, "recipes and definitions in one commit; preview, then preview_token; Idempotency-Key"),
            put(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Path(n): Path<String>, Json(b): Json<WithBulk<TagRename>>| async move {
                let opts = bulk_options(&headers, &b.bulk)?;
                s.as_caller(caller_of(&actor)).rename_tag_opts($kind, &n, b.inner, opts).await.map(Json)
            }),
        ));
        v.push((
            ep(Rule::Group(Group::Modify), concat!("Delete ", $ui), "DELETE", concat!($base, "/{name}"), $del, "?preview=true, then ?preview_token=; Idempotency-Key"),
            delete(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Path(n): Path<String>, Query(q): Query<BulkParams>| async move {
                let opts = bulk_options(&headers, &q)?;
                s.as_caller(caller_of(&actor)).delete_tag_opts($kind, &n, opts).await.map(Json)
            }),
        ));
        v.push((
            ep(Rule::Group(Group::Modify), concat!("Merge ", $plural), "POST", concat!($base, "/merge"), $mrg, "preview, then preview_token; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<WithBulk<TagMerge>>| async move {
                let opts = bulk_options(&headers, &b.bulk)?;
                s.as_caller(caller_of(&actor)).merge_tags_opts($kind, b.inner, opts).await.map(Json)
            }),
        ));
        v.push((
            ep(Rule::Group(Group::Modify), concat!("Add ", $ui, " to a recipe"), "POST", concat!("/api/recipes/{id}/", $plural), $asg, "edits the current file in Git; optional expected_revision / If-Match; Idempotency-Key"),
            post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Path(id): Path<String>, Json(b): Json<TagAssign>| async move {
                let opts = write_options(&headers, b.expected_revision.clone())?;
                s.as_caller(caller_of(&actor)).assign_tag_opts(&id, $kind, &b.name, true, opts).await.map(Json)
            }),
        ));
        v.push((
            ep(Rule::Group(Group::Modify), concat!("Remove ", $ui, " from a recipe"), "DELETE", concat!("/api/recipes/{id}/", $plural, "/{name}"), $una, "edits the current file in Git; optional ?expected_revision= / If-Match; Idempotency-Key"),
            delete(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Path((id, n)): Path<(String, String)>, Query(q): Query<RevisionQuery>| async move {
                let opts = write_options(&headers, q.expected_revision)?;
                s.as_caller(caller_of(&actor)).assign_tag_opts(&id, $kind, &n, false, opts).await.map(Json)
            }),
        ));
        v
    }};
}

/// Every endpoint with its handler. The router is generated from this list.
pub fn table() -> Vec<(Endpoint, MethodRouter<Live>)> {
    let mut t: Vec<(Endpoint, MethodRouter<Live>)> = vec![];

    t.push((
        ep(Rule::Always, "Open the web UI", "GET", "/", "", "static HTML page, no data of its own; gzip or Brotli by Accept-Encoding; one ETag per encoding, Cache-Control: no-cache, 304 on If-None-Match"),
        get(|State(s): State<AppService>, headers: HeaderMap| async move { crate::assets::respond_index(&headers, &s.cfg.security.frame_origins) }),
    ));
    t.push((
        ep(Rule::Always, "The web UI's service worker", "GET", "/sw.js", "", "with shopping.offline on: the worker that keeps the page and its scripts and styles for use without a connection (generated by build.rs from static/sw.js); off: a worker that unregisters itself and deletes what was kept; gzip or Brotli by Accept-Encoding; ETag, Cache-Control: no-cache, 304 on If-None-Match"),
        get(|State(s): State<AppService>, headers: HeaderMap| async move { crate::assets::respond_sw(s.shopping_offline(), &headers) }),
    ));
    t.push((
        ep(Rule::Always, "Web UI scripts and styles", "GET", "/assets/{*path}", "", "files embedded from static/assets (plus css/app.css, the page's stylesheets in one file); text files gzip or Brotli by Accept-Encoding (Vary); one ETag per encoding, 304 on If-None-Match; Cache-Control: no-cache, or immutable at v/<version>/<file> for this build's version (another version is 404); 404 otherwise"),
        get(|Path(path): Path<String>, headers: HeaderMap| async move { crate::assets::respond(&path, &headers) }),
    ));
    t.push((
        ep(
            Rule::Group(Group::Read),
            "Show a recipe picture",
            "GET",
            "/images/{hh}/{file}",
            "",
            "images/<hh>/<sha256>[.thumb].<jpg, png or webp> from the repository at the indexed commit, else from the pending uploads; nosniff, CSP default-src 'none', Cache-Control (immutable for full pictures and for a thumbnail whose ?v= names its blob, as thumb_url gives it; no-cache for other thumbnails; private unless read is open to anyone), ETag / 304; 404 otherwise; docs/IMAGES.md",
        ),
        get(serve_image),
    ));
    t.push((
        ep(Rule::Always, "Health check", "GET", "/health", "", "always open; not an MCP tool (server_version answers whenever the server is up)"),
        get(|State(s): State<AppService>| async move { Json(s.health().await) }),
    ));
    t.push((
        ep(Rule::Always, "Readiness check", "GET", "/ready", "", "always open; 503 until the database, clone and index are usable"),
        get(|State(s): State<AppService>| async move {
            let (ready, body) = s.readiness().await;
            (if ready { StatusCode::OK } else { StatusCode::SERVICE_UNAVAILABLE }, Json(body))
        }),
    ));
    t.push((
        ep(Rule::Always, "Sign-in details for MCP clients", "GET", crate::oidc::settings::METADATA_PATH, "", "RFC 9728 protected resource metadata of /mcp (resource, authorization_servers, scopes_supported) while sign-in for MCP (mcp.oidc) is on, also while mcp.mode is off; 404 while sign-in is off; open, no login or token; Cache-Control: no-store; not an MCP tool"),
        get(protected_resource_metadata),
    ));
    t.push((
        ep(Rule::Always, "Sign-in details for MCP clients (root form)", "GET", crate::oidc::settings::METADATA_PATH_ROOT, "", "the same document as /.well-known/oauth-protected-resource/mcp, for clients that look here; not an MCP tool"),
        get(protected_resource_metadata),
    ));
    t.push((
        ep(Rule::Always, "Show version (footer)", "GET", "/api/version", "server_version", ""),
        get(|State(s): State<AppService>| async move { Json(s.version()) }),
    ));
    t.push((
        ep(Rule::Always, "Log in (a local account, else LDAP)", "POST", "/api/login", "", "body {\"uid\", \"password\"}; a name with a local account is checked against it only, any other name against LDAP; sets a signed HttpOnly session cookie; answers uid, csrf, admin, local; docs/LOGIN.md; not exposed over MCP"),
        post(login).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
    ));
    t.push((
        ep(Rule::Always, "Log out", "POST", "/api/logout", "", "clears the session cookie and ends that user's sessions on all devices; 503 (cookie still cleared) when the sessions cannot be ended"),
        post(logout).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
    ));
    t.push((
        ep(Rule::Always, "Show the current web session", "GET", "/api/me", "", "returns uid, CSRF token and admin flag when logged in; always `drafts` (which draft sources are available, and their limits) and `images` (picture limits and types; `generate`: whether a picture-making AI model is set up); for an administrator `ytdlp_update`, the newer yt-dlp release the last check found, or null"),
        get(me),
    ));
    t.push((
        ep(Rule::Group(Group::Admin), "Revoke one user's sessions", "POST", "/api/sessions/revoke", "", "access group admin; body {\"uid\": \"...\"}; not exposed over MCP"),
        post(revoke_user),
    ));
    t.push((
        ep(Rule::Group(Group::Admin), "Revoke all sessions", "POST", "/api/sessions/revoke-all", "", "access group admin; logs every web user out; not exposed over MCP"),
        post(revoke_all),
    ));
    // MCP: the "Connect an AI assistant" dialog (src/mcp_token.rs)
    t.push((
        ep(
            Rule::Group(Group::Admin),
            "Show how to connect an MCP client (menu, \"Connect an AI assistant\")",
            "GET",
            "/api/mcp/connection",
            "",
            "access group admin; {\"url\": the Streamable HTTP address of `/mcp` (from SIMMER_PUBLIC_ORIGIN, else this request's Host), \"mode\": off, read-only or read-write, \"token\": the MCP bearer token, null when there is none or the caller is not an administrator, \"token_fixed\": true when the token is set in the settings (mcp.token_file / SIMMER_MCP_TOKEN) and so cannot be replaced here, \"token_admin\": true when the caller may see and replace the token}; the token is a credential for every recipe, so it is only shown to administrators; Cache-Control: no-store; not exposed over MCP",
        ),
        get(mcp_connection).layer(middleware::map_response(crate::security_headers::no_store)),
    ));
    t.push((
        ep(
            Rule::Group(Group::Admin),
            "Generate the MCP token (the dialog's \"Generate a token\")",
            "POST",
            "/api/mcp/token",
            "",
            "administrators only, whatever the level of group admin; makes a random token (32 bytes from the system's random source, URL-safe text), stores it in `<data directory>/secrets/mcp-token` (mode 600) and uses it at once; answers like `GET /api/mcp/connection`; 409 when a token exists already (replace it instead) or when the token is set in the settings; does not change `mcp.mode`; not exposed over MCP",
        ),
        post(mcp_token_generate).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)).layer(middleware::map_response(crate::security_headers::no_store)),
    ));
    t.push((
        ep(
            Rule::Group(Group::Admin),
            "Replace the MCP token (the dialog's \"Replace token\")",
            "POST",
            "/api/mcp/token/replace",
            "",
            "administrators only, whatever the level of group admin; makes a new token as `POST /api/mcp/token` does; the token before it stops working at once, without a restart; 409 when the token is set in the settings; not exposed over MCP",
        ),
        post(mcp_token_replace).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)).layer(middleware::map_response(crate::security_headers::no_store)),
    ));

    // ----- local accounts (docs/LOGIN.md): one block, see `accounts_routes` ---------------------
    t.extend(accounts_routes());
    t.extend(settings_routes());
    t.extend(shopping::routes());
    t.extend(shopping_sync::routes());
    t.extend(meal_plan::routes());
    t.extend(meal_plan_feed::routes());

    // recipes
    t.push((
        ep(Rule::Group(Group::Read), "List and search recipes (search box, tag/category filters)", "GET", "/api/recipes", "recipes_search", "q (at most 256 characters, 32 terms, 8 alternatives; more answers 400), tag, tags (comma-separated: all of them), category, ingredient, variation (true: only variations, false: none), adapted_from (the variations of this recipe: id, path or slug), limit, offset; each summary says variation: true|false; weak ETag; If-None-Match answers 304 (after the access check); Cache-Control: no-cache, private unless read is open to anyone"),
        get(|State(s): State<AppService>, headers: HeaderMap, Query(q): Query<ListQuery>| async move {
            let key = etag::list_query_identity(&q, true);
            etag::conditional(&s, &headers, "/api/recipes", &[&key], || s.list_recipes(q)).await
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Add), "Create a recipe", "POST", "/api/recipes", "recipes_create", "structured JSON or a raw .cook text; optional Idempotency-Key header; commits to Forgejo"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<RecipeInput>| async move {
            let opts = write_options(&headers, None)?;
            s.as_caller(caller_of(&actor)).create_recipe_opts(b, opts).await.map(|r| (StatusCode::CREATED, Json(r)))
        }),
    ));
    t.push((
        ep(
            Rule::Group(Group::Modify),
            "Upload a recipe picture (main, gallery or step picture)",
            "POST",
            "/api/images",
            "images_upload",
            "JSON {media_type, data (base64), thumb?}; 201 pending (committed with the next recipe save that references it) or 200 already in the repository; SIMMER_IMAGE_MAX_BYTES / SIMMER_IMAGE_THUMB_MAX_BYTES (413); docs/IMAGES.md",
        ),
        post(upload_image),
    ));
    t.push((
        ep(
            Rule::AllOf(&[Group::Modify, Group::Ai]),
            "Create a picture with AI (main picture of a recipe or of the editor's draft)",
            "POST",
            "/api/images/generate",
            "images_generate",
            "JSON {recipe: id/slug/path} or {draft: {title, description?, body?, tags?, categories?}}, plus hint? (how the picture should look, at most 300 characters, else 400; folded into the prompt as data, not stored); 202 {job, state: running, elapsed_secs}: the picture is made in the background (follow it with GET /api/images/generate/{job}); 503 unless SIMMER_IMAGE_GEN_BASE_URL is set; SIMMER_IMAGE_GEN_MAX_CONCURRENT at a time (429 busy); MCP images_generate waits and answers the picture (201 body: pending picture like an upload, with generated, model, prompt); docs/IMAGES.md",
        ),
        post(generate_image),
    ));
    t.push((
        ep(
            Rule::AllOf(&[Group::Modify, Group::Ai]),
            "Follow a picture being made with AI",
            "GET",
            "/api/images/generate/{job}",
            "",
            "?wait=N (seconds, at most 20) answers as soon as the job ends; {job, state: running | done | failed, elapsed_secs}, done with picture (the pending picture with generated, model, prompt), failed with error {status, code, message} (502 bad_gateway when the picture service fails, 502 picture_key_refused when it refuses the key); a finished job is kept 10 minutes; 404 for a job that is unknown, another user's, cancelled, expired or lost in a restart; Cache-Control: no-store; not exposed over MCP (images_generate waits); docs/IMAGES.md",
        ),
        get(picture_job),
    ));
    t.push((
        ep(
            Rule::AllOf(&[Group::Modify, Group::Ai]),
            "Cancel a picture being made with AI",
            "DELETE",
            "/api/images/generate/{job}",
            "",
            "204; stops a running job (the generation slot is free at once) or forgets a finished one; 404 as for GET; not exposed over MCP; docs/IMAGES.md",
        ),
        delete(cancel_picture_job),
    ));
    t.push((
        ep(Rule::Group(Group::Read), "Live-preview a recipe without saving", "POST", "/api/recipes/preview", "recipes_preview", "does not write or commit; reports parse issues with line numbers and slug collisions; anonymous: SIMMER_PREVIEW_MAX_BYTES body, SIMMER_PREVIEW_MAX_CONCURRENT at a time (429 busy)"),
        post(preview),
    ));
    t.push((
        ep(
            Rule::Group(Group::Add),
            "Draft a recipe from a web address, pasted text or pictures (fills the New recipe form)",
            "POST",
            "/api/recipes/draft",
            "recipes_draft, recipes_draft_variation",
            "does not write or commit; answers kind=draft, or kind=choose (choices: 2-12 recipes) when choices=true and the material holds several; send one back as pick to draft it; combine=true drafts everything as one recipe; source=url uses the page's schema.org data, else the AI; a draft that needs the AI also needs the access group ai (a page with schema.org data does not); a video link (YouTube, Facebook, Instagram, TikTok, Vimeo, Dailymotion) is read as a video when SIMMER_DRAFT_VIDEO_YTDLP is set (else 503); text and image need the AI (image: SIMMER_LLM_VISION_MODEL); a draft from pictures keeps them (re-encoded, without metadata) as pending uploads in draft.source_images; source=variation rewrites a saved recipe (recipe, instruction, optional context, optional copy_image to keep the original's main picture) as a new draft with adapted_from, and needs the Ask feature too; source=dish writes a new recipe for a dish that is not in the collection (dish: {title, description, servings, wishes}, as a meal plan suggestion names it); body limit sized for SIMMER_DRAFT_MAX_IMAGES pictures; one AI request at a time (429 busy); docs/DRAFTS.md",
        ),
        post(draft),
    ));
    t.push((
        // the draft route takes this path, so the recipe whose slug is `draft` gets a row of its own
        ep(Rule::Group(Group::Read), "View a recipe whose slug is `draft`", "GET", "/api/recipes/draft", "recipes_get", "the same answer as GET /api/recipes/{id}"),
        get(|State(s): State<AppService>, headers: HeaderMap| async move { etag::conditional(&s, &headers, "/api/recipes/{id}", &["draft"], || s.get_recipe("draft")).await }),
    ));
    t.push((
        ep(Rule::Group(Group::Read), "View a recipe", "GET", "/api/recipes/{id}", "recipes_get", "id is a uuid, slug or repo path; weak ETag; If-None-Match answers 304 (after the access check); Cache-Control: no-cache, private unless read is open to anyone"),
        get(|State(s): State<AppService>, headers: HeaderMap, Path(id): Path<String>| async move {
            etag::conditional(&s, &headers, "/api/recipes/{id}", &[&id], || s.get_recipe(&id)).await
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Read), "Scale a recipe by a factor, to servings or to an ingredient amount (view only)", "POST", "/api/recipes/{id}/scale", "recipes_scale", "linear scaling and weights (weights = dry or all, from the built-in table and the cache) are part of reading; mode=ai and lookup=true (ask the model about unknown ingredients) also need the access group ai; does not commit"),
        post(scale).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
    ));
    t.push((
        ep(Rule::AllOf(&[Group::Read, Group::Ai]), "Ask a question about a recipe", "POST", "/api/recipes/{id}/ask", "", "needs the access group ai; does not commit; not an MCP tool (the MCP client is the assistant)"),
        post(ask),
    ));
    t.push((
        ep(Rule::Group(Group::Ai), "Ask a cooking question or one about the app (no recipe)", "POST", "/api/ask", "", "needs the access group ai; the model sees no recipe and not the collection, only a guide to the web UI (src/app_help.md, the sections for the features that are on); with the meal plan on and the access group meal_plan_read, every question also carries the plan to the AI provider: the shelf and the days from the day before today to two weeks after it, with servings, ticks and the text of notes (docs/MEAL_PLAN.md 14.6); today is the asker's day, sent as today (YYYY-MM-DD; without it no plan is sent); reads the plan, changes nothing; same question and history limits as POST /api/recipes/{id}/ask; not an MCP tool (the MCP client is the assistant); does not commit"),
        post(|State(s): State<AppService>, granted: Option<Extension<Granted>>, Json(b): Json<AskRequest>| async move {
            // who may see the plan is decided here, before the service puts any of it together;
            // without the gate (tests through `api_router`) nobody is known, so no plan
            let sees_plan = granted.is_some_and(|Extension(g)| g.require(Group::MealPlanRead).is_ok());
            s.ask_general(b, sees_plan).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Modify), "Edit a recipe", "PUT", "/api/recipes/{id}", "recipes_update", "replaces the .cook file; needs expected_revision (body) or If-Match; optional variation_instruction (the text replaces the recipe with an AI variation; commit subject Replace recipe with a variation); optional converted_to_weights (true: the amounts were converted to weights; commit subject Convert recipe amounts to weights; not with variation_instruction); optional Idempotency-Key; commits to Forgejo"),
        put(|State(s): State<AppService>, Path(id): Path<String>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<UpdateRequest>| async move {
            let opts = write_options(&headers, b.expected_revision)?;
            s.as_caller(caller_of(&actor)).update_recipe_labelled(&id, b.recipe, b.variation_instruction.as_deref(), b.converted_to_weights, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Remove), "Delete a recipe", "DELETE", "/api/recipes/{id}", "recipes_delete", "removes the .cook file; needs ?expected_revision= or If-Match; optional Idempotency-Key; commits to Forgejo"),
        delete(|State(s): State<AppService>, Path(id): Path<String>, actor: Option<Extension<Actor>>, headers: HeaderMap, Query(q): Query<RevisionQuery>| async move {
            let opts = write_options(&headers, q.expected_revision)?;
            s.as_caller(caller_of(&actor)).delete_recipe_opts(&id, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(
            Rule::Group(Group::Remove),
            "Remove several recipes (Home: Select, then Remove)",
            "POST",
            "/api/remove",
            "recipes_delete_many",
            "{recipes: [id, slug or path, ...]}; removes the .cook files and, in the same commit, the picture files no remaining recipe uses; preview (detail: recipes with status remove or error, pictures, warnings), then preview_token; 409 target_set_changed; Idempotency-Key",
        ),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<WithBulk<RecipesRemove>>| async move {
            let opts = bulk_options(&headers, &b.bulk)?;
            s.as_caller(caller_of(&actor)).remove_recipes_opts(b.inner, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Read), "Download the .cook file", "GET", "/api/recipes/{id}/cook", "", "?normalize=true regenerates the file from the parsed model; not an MCP tool (recipes_get carries the stored text)"),
        get(|State(s): State<AppService>, Path(id): Path<String>, Query(q): Query<std::collections::HashMap<String, String>>| async move {
            let normalize = q.get("normalize").map(|v| v == "true" || v == "1").unwrap_or(false);
            let (path, text) = s.get_cook(&id, normalize).await?;
            let name = path.rsplit('/').next().unwrap_or("recipe.cook").to_string();
            Ok::<_, AppError>((
                [
                    (header::CONTENT_TYPE, "text/plain; charset=utf-8".to_string()),
                    (header::CONTENT_DISPOSITION, content_disposition("inline", &name)),
                ],
                text,
            ))
        }),
    ));

    t.push((
        ep(Rule::Group(Group::Note), "Add a note to a recipe (no editor)", "POST", "/api/recipes/{id}/notes", "recipes_add_note", "appends one `>` line with the date and, for a web user, their name to a `== Notes ==` section at the end of the file; body {\"text\", optional \"date\" (the writer's local YYYY-MM-DD)}; edits the current file in Git; optional expected_revision / If-Match; Idempotency-Key; notes are removed by editing the recipe"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Path(id): Path<String>, Json(b): Json<NoteAdd>| async move {
            let opts = write_options(&headers, b.expected_revision.clone())?;
            s.as_caller(caller_of(&actor)).add_note_opts(&id, &b.text, b.date, opts).await.map(Json)
        }),
    ));

    // history and restore (src/service/history.rs, src/service/write/restore.rs)
    t.push((
        ep(Rule::Group(Group::Read), "Recipe history: list its versions", "GET", "/api/recipes/{id}/history", "recipes_history", "the commits that changed the file, newest first, following renames: {recipe, versions[{commit, time, subject, created_by, op_type, revision, path}], has_more}; ?limit= (default 50, at most 200), ?before=<commit> for the next page; read from Git at the indexed commit"),
        get(|State(s): State<AppService>, Path(id): Path<String>, Query(q): Query<HistoryQuery>| async move { s.recipe_history(&id, q).await.map(Json) }),
    ));
    t.push((
        ep(Rule::Group(Group::Read), "Recipe history: show one version (and what it changed)", "GET", "/api/recipes/{id}/history/{commit}", "recipes_history_get", "the recipe as of that commit in the shape of GET /api/recipes/{id}, plus version and revision; pictures carry available (false: no longer in the repository); ?diff=true answers {commit, path, old_path, diff} instead (unified diff of the file made by that commit); commit is full or abbreviated hex, an ancestor of the indexed commit that changed the file, else 404"),
        get(|State(s): State<AppService>, Path((id, commit)): Path<(String, String)>, Query(q): Query<std::collections::HashMap<String, String>>| async move {
            let diff = q.get("diff").map(|v| v == "true" || v == "1").unwrap_or(false);
            if diff {
                s.recipe_version_diff(&id, &commit).await.map(|d| Json(d).into_response())
            } else {
                s.recipe_version(&id, &commit).await.map(|v| Json(v).into_response())
            }
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Modify), "Recipe history: restore a version", "POST", "/api/recipes/{id}/restore", "recipes_restore", "body {\"commit\", \"expected_revision\", optional \"drop_missing_pictures\"}; writes the file as of that commit as a new commit (op type restore; history is never rewritten), keeping the recipe's current id; pictures it references that are gone are restored from that commit in the same commit, a picture found nowhere is 422 missing_pictures unless drop_missing_pictures; identical content: unchanged: true, no commit; needs expected_revision or If-Match; Idempotency-Key"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Path(id): Path<String>, Json(b): Json<RestoreRequest>| async move {
            let opts = write_options(&headers, b.expected_revision.clone())?;
            s.as_caller(caller_of(&actor)).restore_recipe_opts(&id, b, opts).await.map(Json)
        }),
    ));

    // stable recipe ids
    t.push((
        ep(Rule::Group(Group::Modify), "Give a recipe a persistent id (normalise)", "POST", "/api/recipes/{id}/normalize-id", "", "writes the recipe's current path-derived id into its front matter (a random id if another recipe holds it); optional expected_revision / If-Match, convert_meta_lines; Idempotency-Key"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Path(id): Path<String>, body: Option<Json<IdWriteRequest>>| async move {
            let b = body.map(|b| b.0).unwrap_or_default();
            let opts = write_options(&headers, b.expected_revision.clone())?;
            s.as_caller(caller_of(&actor)).normalize_recipe_id(&id, b, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Modify), "Give a recipe a new random id (repair a duplicate id)", "POST", "/api/recipes/{id}/new-id", "", "address the file by its path when its id is shared; optional expected_revision / If-Match, convert_meta_lines; Idempotency-Key"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Path(id): Path<String>, body: Option<Json<IdWriteRequest>>| async move {
            let b = body.map(|b| b.0).unwrap_or_default();
            let opts = write_options(&headers, b.expected_revision.clone())?;
            s.as_caller(caller_of(&actor)).assign_new_recipe_id(&id, b, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Admin), "Give every recipe a persistent id (one-time migration)", "POST", "/api/admin/assign-ids", "", "access group admin; {\"dry_run\": true} lists every change without writing; one commit; Idempotency-Key; CLI: simmer assign-ids"),
        post(assign_ids),
    ));

    // recently deleted recipes (src/service/deleted.rs, src/service/write/undelete.rs)
    t.push((
        ep(Rule::Group(Group::Admin), "Recently deleted recipes: list them", "GET", "/api/admin/deleted", "recipes_deleted", "access group admin; the recipe files commits deleted that are still deleted, newest first, from Git's log at the indexed commit (renames are not deletions; a recipe whose persistent id a recipe carries again is left out, a file without an id when its path is in use again; of several deletions of one recipe only the newest): {recipes[{title, path, id, deleted_at, deleted_by, op_type, commit, subject, tags, picture_count, cursor}], has_more, next_before}; ?limit= (default 50, at most 200), ?before=<next_before> for the next page"),
        get(|State(s): State<AppService>, Query(q): Query<DeletedQuery>| async move { s.deleted_recipes(q).await.map(Json) }),
    ));
    t.push((
        ep(Rule::Group(Group::Admin), "Recently deleted recipes: show one", "GET", "/api/admin/deleted/preview", "recipes_deleted", "access group admin; ?commit=&path= (an entry of the list); the recipe as it was just before that commit, in the shape of a history version, plus revision and deleted (the list entry); pictures carry available; 404 unless the commit is in the history and deleted that .cook file; over MCP recipes_deleted with commit and path"),
        get(|State(s): State<AppService>, Query(q): Query<DeletedPreviewQuery>| async move { s.deleted_recipe_preview(&q.commit, &q.path).await.map(Json) }),
    ));
    t.push((
        ep(Rule::Group(Group::Admin), "Recently deleted recipes: restore one", "POST", "/api/admin/deleted/restore", "recipes_undelete", "access group admin; body {\"commit\", \"path\", optional \"new_path\", optional \"drop_missing_pictures\"}; writes the file as it was before that commit as a new commit (op type undelete; history is never rewritten); 409 path_taken when the path holds a file (send new_path); keeps the old persistent id unless a recipe carries it (id_kept); pictures as recipes_restore (422 missing_pictures); Idempotency-Key"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<UndeleteRequest>| async move {
            let opts = write_options(&headers, None)?;
            s.as_caller(caller_of(&actor)).undelete_recipe_opts(b, opts).await.map(Json)
        }),
    ));

    // the density cache of weight conversion (src/service/weights.rs, src/density.rs)
    t.push((
        ep(Rule::Group(Group::Admin), "Weight conversion: list the density cache", "GET", "/api/admin/densities", "", "access group admin; {entries[{name, verdict (density, same_as or not_weighed), density, same_as, liquid, source (ai or admin), model, updated_at}], table[{key, density, g_per_cup, liquid, aliases}]}: what lookups and administrators stored for ingredients the built-in table does not know, and that table; not exposed over MCP"),
        get(|State(s): State<AppService>| async move { s.densities_list().await.map(Json) }),
    ));
    t.push((
        ep(Rule::Group(Group::Admin), "Weight conversion: set a density", "PUT", "/api/admin/densities/{name}", "", "access group admin; name = the ingredient name (URL-encoded; stored normalised); body exactly one of {\"same_as\": \"<table key>\"}, {\"density\": 0.1 to 1.6 g/ml, \"liquid\": bool} or {\"not_weighed\": true}, else 400; 400 for a name the built-in table knows (the table always wins); replaces the name's entry (source admin); {created, entry}; not exposed over MCP"),
        put(|State(s): State<AppService>, Path(name): Path<String>, Json(b): Json<Value>| async move { s.density_set(&name, &b).await.map(Json) }).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
    ));
    t.push((
        ep(Rule::Group(Group::Admin), "Weight conversion: remove a density", "DELETE", "/api/admin/densities/{name}", "", "access group admin; removes the cache entry of that name (ai or admin); 404 when there is none; the next lookup may ask the model again; not exposed over MCP"),
        delete(|State(s): State<AppService>, Path(name): Path<String>| async move { s.density_delete(&name).await.map(Json) }),
    ));

    // import / export
    t.push((
        ep(Rule::Group(Group::Add), "Import .cook files (JSON body)", "POST", "/api/import", "recipes_import", "files[{name, content}]; one commit; per-file results; preview, then preview_token; Idempotency-Key"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<ImportRequest>| async move {
            let opts = bulk_options(&headers, &b.bulk)?;
            s.as_caller(caller_of(&actor)).import_files_opts(b.files, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Add), "Upload .cook files (multipart form)", "POST", "/api/import/upload", "recipes_import", "same operation as /api/import with multipart/form-data; ?preview=true / ?preview_token="),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Query(q): Query<BulkParams>, mut mp: Multipart| async move {
            let opts = bulk_options(&headers, &q)?;
            let s = s.as_caller(caller_of(&actor));
            // limits are enforced while streaming, before a field is fully buffered
            let sec = s.cfg.security.clone();
            let mut files = vec![];
            let mut notes = vec![];
            let mut total = 0usize;
            while let Some(mut field) = mp.next_field().await.map_err(|e| AppError::BadRequest(format!("multipart: {e}")))? {
                let name = field.file_name().map(|s| s.to_string()).or_else(|| field.name().map(|s| s.to_string())).unwrap_or_default();
                if files.len() + notes.len() >= sec.import_max_files {
                    return Err(AppError::BadRequest(format!("more than {} files in one upload (IMPORT_MAX_FILES)", sec.import_max_files)));
                }
                let mut buf: Vec<u8> = Vec::new();
                while let Some(chunk) = field.chunk().await.map_err(|e| AppError::BadRequest(format!("multipart: {e}")))? {
                    buf.extend_from_slice(&chunk);
                    if buf.len() > sec.import_file_limit() {
                        return Err(AppError::BadRequest(format!(
                            "{name}: file is larger than {} bytes (IMPORT_MAX_FILE_BYTES / MAX_RECIPE_BYTES)",
                            sec.import_file_limit()
                        )));
                    }
                }
                total += buf.len();
                if total > sec.import_max_total_bytes {
                    return Err(AppError::BadRequest(format!("upload is larger than {} bytes (IMPORT_MAX_TOTAL_BYTES)", sec.import_max_total_bytes)));
                }
                match String::from_utf8(buf) {
                    Ok(content) => files.push(ImportFile { name, content }),
                    // one unreadable file is a per-file error, not a refusal of the whole upload
                    Err(_) => notes.push(crate::service::import_error_note(&name, "not UTF-8 text; the file was not imported")),
                }
            }
            s.import_files_with_notes(files, notes, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Administrator(backup::SERVER_SIDE), "Import a directory on the server", "POST", "/api/import/dir", "", "path must be inside SIMMER_IMPORT_ROOTS; the administrator role whatever access.admin says (a folder on the server's disk); preview, then preview_token; CLI: simmer import-dir"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<ImportDirRequest>| async move {
            let opts = bulk_options(&headers, &b.bulk)?;
            s.as_caller(caller_of(&actor)).import_dir_opts(&b.path, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Read), "Export all recipes", "GET", "/api/export", "recipes_export", "?format=zip (default) or ?format=json; at most 4 exports at once (2 without a login), else 503 with Retry-After; docs/BACKUP.md"),
        // through the export lane (src/export_lane.rs): a slot, reserved bytes, a deadline
        get(|State(s): State<AppService>, granted: Option<Extension<Granted>>, headers: HeaderMap, Query(q): Query<std::collections::HashMap<String, String>>| async move {
            let json = q.get("format").map(|f| f == "json").unwrap_or(false);
            backup::export_recipes(s, &granted, &headers, json).await
        }),
    ));
    // Export backup and Import with match finding (docs/BACKUP.md)
    t.extend(backup::rows());

    // tags & categories
    t.extend(kind_routes!("tag", "/api/tags", "tag", "tags", "labels_list", "labels_create", "labels_rename", "labels_delete", "labels_merge", "labels_assign", "labels_unassign"));
    t.extend(kind_routes!(
        "category",
        "/api/categories",
        "category",
        "categories",
        "labels_list",
        "labels_create",
        "labels_rename",
        "labels_delete",
        "labels_merge",
        "labels_assign",
        "labels_unassign"
    ));

    // ingredients
    t.push((
        ep(Rule::Group(Group::Read), "List ingredients with usage counts", "GET", "/api/ingredients", "ingredients_list", "q, limit, offset"),
        get(|State(s): State<AppService>, Query(q): Query<IngredientListQuery>| async move { s.list_ingredients(q).await.map(|v| Json(json!({ "items": v }))) }),
    ));
    t.push((
        ep(Rule::Group(Group::Read), "Find recipes using an ingredient", "GET", "/api/ingredients/{name}/recipes", "", "limit, offset; over MCP: recipes_search with ingredient"),
        get(|State(s): State<AppService>, Path(n): Path<String>, Query(q): Query<ListQuery>| async move { s.find_recipes_by_ingredient(&n, q).await.map(Json) }),
    ));
    t.push((
        ep(Rule::Group(Group::Modify), "Rename an ingredient everywhere", "POST", "/api/ingredients/rename", "ingredients_rename", "rewrites the .cook files; one commit; preview, then preview_token"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<WithBulk<IngredientRename>>| async move {
            let opts = bulk_options(&headers, &b.bulk)?;
            s.as_caller(caller_of(&actor)).rename_ingredient_opts(b.inner, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Modify), "Merge ingredients everywhere", "POST", "/api/ingredients/merge", "ingredients_merge", "rewrites the .cook files; one commit; preview, then preview_token"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<WithBulk<IngredientMerge>>| async move {
            let opts = bulk_options(&headers, &b.bulk)?;
            s.as_caller(caller_of(&actor)).merge_ingredients_opts(b.inner, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Read), "Count the options of the filter menus (Home)", "GET", "/api/facets", "", "q, tag, tags, category, ingredient, variation, adapted_from as for the recipe list; recipes per category and per grouped tag, each menu counted without its own selection; weak ETag; If-None-Match answers 304 (after the access check); Cache-Control: no-cache, private unless read is open to anyone"),
        get(|State(s): State<AppService>, headers: HeaderMap, Query(q): Query<ListQuery>| async move {
            let key = etag::list_query_identity(&q, false);
            etag::conditional(&s, &headers, "/api/facets", &[&key], || s.facets(q)).await
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Modify), "Set the tag groups (the Home filter menus)", "PUT", "/api/tag-groups", "tag_groups_set", "replaces the whole group list in recipe-taxonomy.json (one commit); expected_revision of the definitions file, or preview / preview_token; Idempotency-Key"),
        put(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, Json(b): Json<WithBulk<TagGroupsSet>>| async move {
            let opts = bulk_options(&headers, &b.bulk)?;
            s.as_caller(caller_of(&actor)).set_tag_groups_opts(b.inner, opts).await.map(Json)
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Modify), "Move database-only tag/category definitions into the repository", "POST", "/api/taxonomy/export", "", "one commit to recipe-taxonomy.json; preview (dry run) first; compares the rebuilt taxonomy"),
        post(|State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, body: Option<Json<BulkParams>>| async move {
            let p = body.map(|b| b.0).unwrap_or_default();
            let opts = bulk_options(&headers, &p)?;
            s.as_caller(caller_of(&actor)).export_taxonomy_opts(opts).await.map(Json)
        }),
    ));

    // sync
    t.push((
        ep(Rule::Group(Group::Modify), "Sync / reindex from the repo", "POST", "/api/sync", "repo_sync", "body {\"full\": true} re-parses every file and needs the administrator role whatever access.admin says (MCP: the shared token or stdio, not a sign-in); one full sync at a time, 409 while one runs; CLI: simmer sync [--full]"),
        post(|State(s): State<AppService>, granted: Option<Extension<Granted>>, body: Option<Json<SyncRequest>>| async move {
            let req = body.map(|b| b.0).unwrap_or_default();
            // a full reindex reads and parses every file: the administrator role, not the
            // `modify` level (the rule cannot see the body, so it is asked here)
            if req.full
                && let Some(Extension(g)) = &granted
                && let Err(refusal) = g.require_administrator(&[Group::Modify])
            {
                return Ok(refusal);
            }
            s.sync(req).await.map(|r| Json(r).into_response())
        }),
    ));
    t.push((
        ep(Rule::Group(Group::Read), "Show sync status (footer)", "GET", "/api/sync/status", "repo_sync_status", ""),
        get(|State(s): State<AppService>| async move { s.sync_status().await.map(Json) }),
    ));
    t.push((
        ep(
            Rule::Group(Group::Read),
            "Estimate the wait for an AI request",
            "GET",
            "/api/ai/status",
            "",
            "task = draft_text, draft_picture, ask, scale, weights, picture_gen or plan_suggest; median and 90th percentile of recent successful calls, cold or warm, busy; null estimates with fewer than three calls; not exposed over MCP",
        ),
        get(|State(s): State<AppService>, Query(q): Query<std::collections::HashMap<String, String>>| async move {
            s.ai_status(q.get("task").map(String::as_str).unwrap_or("")).map(Json)
        }),
    ));
    t.push((
        ep(
            Rule::AnyOf(access::CHANGES),
            "Resolve a write's outcome (pending or unknown)",
            "GET",
            "/api/operations/{id}",
            "operations_get",
            "for whoever may change recipes (any of add, modify, remove, note); id is the operation_id / Idempotency-Key; answers from the cache, else from Git (one lookup at a time; 429 busy with Retry-After meanwhile): saved, not_saved or unknown",
        ),
        get(|State(s): State<AppService>, Path(id): Path<String>| async move { s.operation_status_checked(&id).await.map(Json) }),
    ));
    t.push((
        ep(Rule::Signed, "Forgejo push webhook", "POST", "/api/webhooks/forgejo", "", "called by Forgejo (HMAC signature), not a user action; 401 before the body is read when no webhook secret is set; body at most 1 MiB (413); deliveries coalesce: while a webhook sync runs a delivery is answered at once as queued and at most one more run follows"),
        post(webhook),
    ));
    t
}

// ----- local accounts ---------------------------------------------------------------------------

/// The rows of the local accounts (docs/LOGIN.md). The five administration rows carry the
/// `admin` group for the gate, and their handlers ask for an administrator again
/// ([`account_admin`]): with `access.admin = user` an ordinary user passes the gate, and a
/// user who could give out roles could make themselves an administrator.
/// The settings API of the administrator and the one setup route a running server keeps
/// ([`crate::setup`], docs/SETUP_API.md). The settings rows ask for a login here and for an
/// administrator in the handler, whatever the `admin` level says: the level must neither open
/// the settings to ordinary users (`user`) nor lock the administrator out of them (`off`).
fn settings_routes() -> Vec<(Endpoint, MethodRouter<Live>)> {
    use crate::setup::settings as h;
    const WHO: &str = "a logged-in administrator (403 for another user), whatever the admin level; not exposed over MCP; docs/SETUP_API.md";
    macro_rules! test_row {
        ($name:literal, $what:literal, $handler:path) => {
            (
                ep(Rule::Account, concat!("Settings: test ", $what), "POST", concat!("/api/settings/test/", $name), "", concat!("tries ", $what, " with values that are not saved; 200 with ok, summary and checks; never echoes a secret; ", "a logged-in administrator; not exposed over MCP; docs/SETUP_API.md")),
                post($handler).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
            )
        };
    }
    // The setup API of a server that is set up: the state says so, and every other path of it
    // answers 410 `setup_finished` to everyone (nothing is read, nothing is contacted), so a
    // setup screen that is still open somewhere learns what happened.
    macro_rules! gone_row {
        ($path:literal) => {
            (
                ep(Rule::Always, "Setup: finished", "POST", $path, "", "410 setup_finished on a running server, for everyone and whatever is sent: the setup API works in setup mode only; not exposed over MCP; docs/SETUP_API.md"),
                post(|| async { crate::setup::setup_finished() }).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
            )
        };
    }
    vec![
        (
            ep(Rule::Always, "Does this server need setup", "GET", "/api/setup/state", "", "{\"setup_required\": false} on a running server; the rest of the setup API works only in setup mode, where every other route answers 503 setup_required; docs/SETUP_API.md"),
            get(|| async { Json(json!({ "setup_required": false })) }),
        ),
        gone_row!("/api/setup/finish"),
        gone_row!("/api/setup/test/database"),
        gone_row!("/api/setup/test/store"),
        gone_row!("/api/setup/test/ai"),
        gone_row!("/api/setup/test/ldap"),
        (ep(Rule::Account, "Settings page: show the settings", "GET", "/api/settings", "", WHO), get(h::get_settings).layer(middleware::map_response(crate::security_headers::no_store))),
        (
            ep(Rule::Account, "Settings page: change settings", "PUT", "/api/settings", "", "body {\"set\", \"unset\", \"secrets\"}; checked as a whole, written to the config file, applied without a restart; 409 for a setting a variable gives; a logged-in administrator; not exposed over MCP; docs/SETUP_API.md"),
            put(h::put_settings).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        ),
        test_row!("database", "the database", h::test_database),
        test_row!("store", "the recipe store", h::test_store),
        test_row!("ai", "the AI endpoint", h::test_ai),
        test_row!("ldap", "the LDAP settings", h::test_ldap),
        // not `test_row!`: its body is a settings change, as for PUT /api/settings
        (
            ep(
                Rule::Account,
                "Settings: test the OIDC sign-in for /mcp",
                "POST",
                "/api/settings/test/oidc",
                "",
                "body {\"set\", \"unset\", \"secrets\"} as for PUT /api/settings, or {} for the settings in use; tries the provider of [mcp.oidc] with the settings the change would lead to, also while the sign-in is off; nothing is written or applied; a change the PUT would refuse gets the same error; 200 with ok, summary and checks; at most one try every 10 seconds; a logged-in administrator; not exposed over MCP; docs/MCP.md \"Sign in with an OIDC provider\"",
            ),
            post(h::test_oidc).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        ),
        (
            ep(
                Rule::Account,
                "Settings: the last sign-ins at /mcp",
                "GET",
                "/api/mcp/oidc/recent",
                "",
                "{enabled, events: [{at, outcome (accepted, refused or no_grant), reason, principal, name, client, scopes, groups, grant}]}: the last 8 sign-in tokens /mcp checked, newest first, one event per token, with the reason of a refusal; kept in memory, emptied by a change of [mcp.oidc]; never the token; a logged-in administrator; not exposed over MCP; docs/SETUP_API.md",
            ),
            get(h::oidc_recent),
        ),
        // Settings, Video import tools (src/ytdlp.rs, docs/VIDEO_TOOLS.md)
        (
            ep(
                Rule::Account,
                "Settings, Video import tools: show yt-dlp",
                "GET",
                "/api/settings/yt-dlp",
                "",
                "{enabled, mode (managed or external), active {source: bundled or managed, version, path}, bundled {path, version, error}, previous, problem, note, last_check {at, latest, error, by: admin or schedule}, latest {version, published_at, notes, url}, update_available, last_action, job {state: idle or running, action, step, version, bytes, total}, can_update, can_restore, deno {path, version}, managed_dir, limits, schedule {every: off, daily or weekly, scheduler, next_at}}; runs the configured program's --version (remembered until the file changes); contacts nobody; a logged-in administrator; not exposed over MCP; docs/VIDEO_TOOLS.md",
            ),
            get(ytdlp_status),
        ),
        (
            ep(
                Rule::Account,
                "Settings, Video import tools: check for a new yt-dlp",
                "POST",
                "/api/settings/yt-dlp/check",
                "",
                "asks the GitHub API for the latest stable release of yt-dlp/yt-dlp (HTTPS, size cap, time limit, redirects to GitHub's hosts only) and records it, also in managed = external; answers like GET; 502 bad_gateway when GitHub cannot be asked (recorded as last_check.error); a logged-in administrator with the CSRF token; not exposed over MCP; docs/VIDEO_TOOLS.md",
            ),
            post(ytdlp_check).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        ),
        (
            ep(
                Rule::Account,
                "Settings, Video import tools: update yt-dlp",
                "POST",
                "/api/settings/yt-dlp/update",
                "",
                "202 with the answer of GET while the latest release is downloaded in the background into <data directory>/tools/yt-dlp, checked against SHA2-256SUMS after its OpenPGP signature verifies with yt-dlp's release key (or drafts.video_ytdlp_extra_key), run once with --version and only then made the active copy; follow job and last_action with GET; no body; 409 conflict while an update or restore runs, when drafts.video_ytdlp_updates = external, and when drafts.video_ytdlp is unset; a logged-in administrator with the CSRF token; not exposed over MCP; docs/VIDEO_TOOLS.md",
            ),
            post(ytdlp_update).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        ),
        (
            ep(
                Rule::Account,
                "Settings, Video import tools: restore the previous yt-dlp",
                "POST",
                "/api/settings/yt-dlp/restore",
                "",
                "makes the previous copy (an earlier managed version, or the bundled program) the active one again, after checking its hash; the copy it replaces becomes the previous one; answers like GET; 409 conflict when there is none, when it is missing or changed, while an update runs, and in managed = external; a logged-in administrator with the CSRF token; not exposed over MCP; docs/VIDEO_TOOLS.md",
            ),
            post(ytdlp_restore).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        ),
        // Settings, Logs (src/logbuf.rs)
        (
            ep(
                Rule::Account,
                "Settings, Logs: show the server's recent log lines",
                "GET",
                "/api/settings/logs",
                "",
                "the last log lines this process wrote (at most 2000 and about 1 MiB, in memory only, lost at a restart; the journal keeps them all); ?after=<seq> (only newer lines), ?level=error|warn|info|debug|trace (that level and more severe), ?limit=1..2000 (default 1000; the newest when more match); 400 for a bad value; {entries [{seq, at, level, target, message, fields}], first_seq, last_seq, started_at, capacity {lines, bytes}, capturing}; Cache-Control: no-store; a logged-in administrator; not exposed over MCP; docs/OPERATIONS.md",
            ),
            get(settings_logs),
        ),
    ]
}

// ----- Settings, Logs ------------------------------------------------------------------------------

/// The server's recent log lines for an administrator (src/logbuf.rs). These lines can name
/// users, recipes and addresses, so the rule is that of the other settings: an administrator,
/// whatever the access levels say.
async fn settings_logs(_admin: crate::setup::settings::Admin, axum::extract::RawQuery(q): axum::extract::RawQuery) -> AppResult<Response> {
    let q = crate::logbuf::parse_query(q.as_deref()).map_err(AppError::BadRequest)?;
    let body = crate::logbuf::answer(crate::logbuf::global().as_deref(), &q);
    let mut resp = Json(body).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

// ----- Settings, Video import tools ---------------------------------------------------------------
// The rows ask for a session (with the CSRF token for a POST) and the handlers for an
// administrator, as the rest of the settings API: whatever the level of group admin.

/// The configured yt-dlp (`drafts.video_ytdlp`), None when video links are off.
fn ytdlp_base(s: &AppService) -> Option<std::path::PathBuf> {
    s.cfg.drafts.video_ytdlp.clone().filter(|p| !p.as_os_str().is_empty())
}

/// The answer of `GET /api/settings/yt-dlp`: the manager's state and the scheduled check
/// (`schedule`: the setting, whether this process schedules, when the next check is due).
async fn ytdlp_answer(s: &AppService) -> Value {
    let mut v = s.ytdlp.status(ytdlp_base(s).as_deref()).await;
    let every = s.cfg.drafts.video_ytdlp_check;
    let next = s.ytdlp.next_scheduled(every, s.video_links_program().is_some(), chrono::Utc::now());
    v["schedule"] = json!({
        "every": every.as_str(),
        "scheduler": s.ytdlp.schedule_start().is_some(),
        "next_at": next.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
    });
    v
}

async fn ytdlp_status(State(s): State<AppService>, _admin: crate::setup::settings::Admin) -> Json<Value> {
    Json(ytdlp_answer(&s).await)
}

async fn ytdlp_check(State(s): State<AppService>, crate::setup::settings::Admin(u): crate::setup::settings::Admin) -> AppResult<Json<Value>> {
    tracing::info!(uid = %u.uid, "yt-dlp: check for a new release asked for");
    s.ytdlp.check().await?;
    Ok(Json(ytdlp_answer(&s).await))
}

async fn ytdlp_update(State(s): State<AppService>, crate::setup::settings::Admin(u): crate::setup::settings::Admin) -> AppResult<(StatusCode, Json<Value>)> {
    tracing::info!(uid = %u.uid, "yt-dlp: update asked for");
    s.ytdlp.start_update(ytdlp_base(&s), Some(u.uid.clone()))?;
    Ok((StatusCode::ACCEPTED, Json(ytdlp_answer(&s).await)))
}

async fn ytdlp_restore(State(s): State<AppService>, crate::setup::settings::Admin(u): crate::setup::settings::Admin) -> AppResult<Json<Value>> {
    s.ytdlp.restore(ytdlp_base(&s).as_deref(), Some(u.uid.clone())).await?;
    Ok(Json(ytdlp_answer(&s).await))
}

fn accounts_routes() -> Vec<(Endpoint, MethodRouter<Live>)> {
    // the end of the note of every administration row
    macro_rules! admin_note {
        ($first:literal) => {
            concat!(
                $first,
                "access group admin, and the caller must be an administrator whatever access.admin says; 403 local_accounts_off when auth.local.enabled is false; not exposed over MCP"
            )
        };
    }
    vec![
        (
            ep(Rule::Group(Group::Admin), "List the local accounts", "GET", "/api/accounts", "", admin_note!("answers {\"accounts\": [{name, role, created_at, updated_at}]}, never a password or a hash; ")),
            get(accounts_list),
        ),
        (
            ep(
                Rule::Group(Group::Admin),
                "Add a local account",
                "POST",
                "/api/accounts",
                "",
                admin_note!("body {\"name\", \"password\" (at least 8 characters), \"role\": user or admin}; 201 with the account; 409 when the name is taken (names compare without case); "),
            ),
            post(accounts_create).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        ),
        (
            ep(
                Rule::Group(Group::Admin),
                "Change a local account's role",
                "PUT",
                "/api/accounts/{name}/role",
                "",
                admin_note!("body {\"role\": user or admin}; ends the account's sessions; 409 for the last administrator and for the account named admin; "),
            ),
            put(accounts_set_role).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        ),
        (
            ep(
                Rule::Group(Group::Admin),
                "Set a local account's password",
                "PUT",
                "/api/accounts/{name}/password",
                "",
                admin_note!("body {\"password\"}; ends the account's sessions; "),
            ),
            put(accounts_set_password).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        ),
        (
            ep(
                Rule::Group(Group::Admin),
                "Remove a local account",
                "DELETE",
                "/api/accounts/{name}",
                "",
                admin_note!("ends the account's sessions; 409 for the last administrator and for the account named admin; "),
            ),
            delete(accounts_remove),
        ),
        (
            ep(
                Rule::Account,
                "Change my password (local accounts)",
                "PUT",
                "/api/me/password",
                "",
                "web session + X-CSRF-Token; body {\"old_password\", \"new_password\" (at least 8 characters)}; 403 when the old password is wrong (counted by the login rate limit, 429 busy); 409 for an LDAP user, whose password is kept in the directory; ends the account's other sessions and answers with a new session cookie and {\"ok\", \"csrf\"}; not exposed over MCP",
            ),
            put(me_password).layer(DefaultBodyLimit::max(SMALL_BODY_LIMIT)),
        ),
    ]
}

// The request bodies below hold passwords: they have no `Debug`, so they cannot be logged.

#[derive(serde::Deserialize)]
struct AccountCreate {
    name: String,
    password: String,
    role: String,
}

#[derive(serde::Deserialize)]
struct AccountRole {
    role: String,
}

#[derive(serde::Deserialize)]
struct AccountPassword {
    password: String,
}

#[derive(serde::Deserialize)]
struct OwnPassword {
    old_password: String,
    new_password: String,
}

/// The database of the local accounts, for an administrator. Refuses everyone else, also
/// behind `access.admin = user`, and answers `local_accounts_off` when the accounts are
/// switched off.
fn account_admin(s: &AppService, user: &Option<Extension<CurrentUser>>) -> AppResult<crate::db::Pool> {
    if !user.as_ref().is_some_and(|u| u.admin) {
        return Err(AppError::Forbidden("only an administrator may manage the accounts".into()));
    }
    local_accounts(s)
}

fn local_accounts(s: &AppService) -> AppResult<crate::db::Pool> {
    s.auth.local.clone().ok_or_else(|| AppError::SwitchedOff {
        code: "local_accounts_off",
        message: "local accounts are switched off on this server (auth.local.enabled)".into(),
        feature: None,
    })
}

async fn accounts_list(State(s): State<AppService>, user: Option<Extension<CurrentUser>>) -> AppResult<Json<Value>> {
    let pool = account_admin(&s, &user)?;
    Ok(Json(json!({ "accounts": crate::accounts::list(&pool).await? })))
}

async fn accounts_create(State(s): State<AppService>, user: Option<Extension<CurrentUser>>, Json(b): Json<AccountCreate>) -> AppResult<Response> {
    let pool = account_admin(&s, &user)?;
    let account = crate::accounts::create(&pool, &b.name, &b.password, &b.role).await?;
    Ok((StatusCode::CREATED, Json(account)).into_response())
}

async fn accounts_set_role(
    State(s): State<AppService>,
    user: Option<Extension<CurrentUser>>,
    Path(name): Path<String>,
    Json(b): Json<AccountRole>,
) -> AppResult<Json<crate::accounts::Account>> {
    let pool = account_admin(&s, &user)?;
    crate::accounts::set_role(&pool, &name, &b.role).await.map(Json)
}

async fn accounts_set_password(
    State(s): State<AppService>,
    user: Option<Extension<CurrentUser>>,
    Path(name): Path<String>,
    Json(b): Json<AccountPassword>,
) -> AppResult<Json<Value>> {
    let pool = account_admin(&s, &user)?;
    crate::accounts::set_password(&pool, &name, &b.password).await?;
    Ok(Json(json!({ "ok": true, "sessions_ended": true })))
}

async fn accounts_remove(State(s): State<AppService>, user: Option<Extension<CurrentUser>>, Path(name): Path<String>) -> AppResult<Json<Value>> {
    let pool = account_admin(&s, &user)?;
    crate::accounts::remove(&pool, &name).await?;
    Ok(Json(json!({ "ok": true, "sessions_ended": true })))
}

/// `PUT /api/me/password`: a logged-in local user changes their own password. The old
/// password is checked under the login rate limit. The change ends every session of the
/// account; the answer carries a new session for this browser, so the user stays logged in
/// here and is logged out everywhere else.
async fn me_password(
    State(s): State<AppService>,
    sess: Option<Extension<auth::Session>>,
    user: Option<Extension<CurrentUser>>,
    client: Option<Extension<ClientAddr>>,
    Json(b): Json<OwnPassword>,
) -> AppResult<Response> {
    let (Some(Extension(sess)), Some(Extension(user))) = (sess, user) else {
        return Err(AppError::Unauthorized("log in to change your password".into()));
    };
    if sess.src != auth::SessionSource::Local {
        return Err(AppError::Conflict("this account's password is kept in the LDAP directory and cannot be changed here".into()));
    }
    let pool = local_accounts(&s)?;
    let secret = s.cfg.session_secret.as_deref().ok_or_else(|| AppError::Internal("session signing is not configured".into()))?;
    let ip = client.map(|Extension(c)| c.key()).unwrap_or_else(|| "unknown".into());
    if let Err(refused) = s.check_login_rate(&ip, &user.uid).await {
        return Ok(refused.into_response());
    }
    crate::accounts::change_own_password(&pool, &user.uid, &b.old_password, &b.new_password).await?;
    // every session of the account has just ended, this one too: start a new one here
    let key = user.uid.to_ascii_lowercase();
    let epochs = s.auth.epochs.current(&key).await.map_err(|e| {
        tracing::warn!(error = %e, "session epoch store unavailable after a password change");
        AppError::Unavailable("the password is changed, but a new session could not be started; log in again".into())
    })?;
    let new = auth::new_session_of(&user.uid, epochs, user.admin, auth::SessionSource::Local);
    let mut resp = Json(json!({ "ok": true, "csrf": new.csrf })).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, auth::session_set_cookie(&auth::encode(secret, &new), s.cfg.security.cookie_secure).parse().unwrap());
    Ok(resp)
}

/// `POST /api/webhooks/forgejo`. Without a webhook secret on this server, and without a
/// signature header, the answer is 401 before the body is read; the body is then read with
/// its own cap ([`crate::overload::WEBHOOK_BODY_LIMIT`], 413 over it).
async fn webhook(State(s): State<AppService>, headers: HeaderMap, body: axum::body::Body) -> AppResult<Json<Value>> {
    let secret = s.cfg.webhook_secret.clone().ok_or_else(AppError::unauthorized)?;
    let sig = ["x-forgejo-signature", "x-gitea-signature", "x-hub-signature-256"]
        .iter()
        .find_map(|h| headers.get(*h))
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().trim_start_matches("sha256=").to_string())
        .ok_or_else(AppError::unauthorized)?;
    let sig = hex::decode(sig).map_err(|_| AppError::unauthorized())?;
    let limit = crate::overload::WEBHOOK_BODY_LIMIT;
    let body = read_capped(&headers, body, limit).await.ok_or_else(|| AppError::PayloadTooLarge(format!("request body larger than {limit} bytes (the webhook's limit)")))?;
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).map_err(|_| AppError::unauthorized())?;
    mac.update(&body);
    mac.verify_slice(&sig).map_err(|_| AppError::unauthorized())?;
    let payload: Value = serde_json::from_slice(&body).map_err(|e| AppError::BadRequest(format!("bad payload: {e}")))?;
    let result = s.handle_push_webhook(&payload).await?;
    Ok(Json(json!({ "result": result })))
}

/// `GET /.well-known/oauth-protected-resource[/mcp]`: what an MCP client needs to sign in
/// (RFC 9728), with the scopes of the live `mcp.mode`. Only repeats settings, so it is open to
/// everyone; `no-store` because the scope list follows the mode.
async fn protected_resource_metadata(State(s): State<AppService>) -> Response {
    let mut r = match s.oidc.settings().metadata(s.cfg.mcp.mode) {
        Some(doc) => Json(doc).into_response(),
        None => AppError::NotFound("sign-in for MCP (mcp.oidc) is not switched on on this server".into()).into_response(),
    };
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn cookie_header(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::COOKIE).and_then(|v| v.to_str().ok())
}

fn session_from(headers: &HeaderMap, secret: &str) -> Option<auth::Session> {
    let raw = cookie_header(headers).and_then(|c| auth::cookie_value(c, auth::SESSION_COOKIE))?;
    auth::decode(secret, &raw).ok()
}

/// The settings and the service one request is served with: taken from [`Live`] once, by the
/// gate, and handed to the handler, so that both work with the same settings even when they
/// are changed while the request is on its way.
#[derive(Clone)]
struct Snapshot(AppService);

/// The state of a handler. `State<AppService>` is the snapshot of this request (the gate's,
/// or the current one where no gate ran: tests and the routes of [`api_router`]).
pub struct State<T>(pub T);

impl FromRequestParts<Live> for State<AppService> {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut axum::http::request::Parts, live: &Live) -> Result<Self, Self::Rejection> {
        Ok(State(match parts.extensions.get::<Snapshot>() {
            Some(s) => s.0.clone(),
            None => live.current(),
        }))
    }
}

/// What the gate needs: the live settings (the session key, the access levels and the session
/// checks are read from the snapshot of each request) and the count of changes made without
/// a login.
struct Gate {
    live: Live,
    open_writes: OpenWriteLimiter,
}

/// The gate of one route: the shared state and the route's own rule from the table.
#[derive(Clone)]
struct RouteGate {
    gate: Arc<Gate>,
    rule: Rule,
}

/// The logged-in web user of this request, inserted by the gate after the session's
/// signature, epochs and (cached) authorization have been checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentUser {
    pub uid: String,
    pub admin: bool,
}

/// What this request's visitor is, inserted by the gate for every request it lets through.
/// Handlers use it for a decision the route's rule cannot make by itself (smart scaling asks
/// for the `ai` group only when the request wants the AI).
#[derive(Debug, Clone)]
pub struct Granted {
    pub visitor: Visitor,
    access: AccessConfig,
}

impl Granted {
    /// May this visitor use the group? The refusal is the gate's own answer (401, 403 or
    /// "switched off").
    fn require(&self, g: Group) -> Result<(), Response> {
        Self::answer(Rule::Group(g).decide(&self.access, self.visitor))
    }

    /// Is this visitor an administrator by role? The level of the `admin` group does not
    /// count: with `admin = "user"` every user passes that group, and is still no
    /// administrator.
    fn is_administrator(&self) -> bool {
        self.visitor == Visitor::Admin
    }

    /// [`Rule::Administrator`] for a part of a request the route's rule cannot see: the
    /// administrator role, and none of `groups` switched off. The refusal is the gate's own
    /// answer.
    fn require_administrator(&self, groups: &'static [Group]) -> Result<(), Response> {
        Self::answer(Rule::Administrator(groups).decide(&self.access, self.visitor))
    }

    fn answer(d: Decision) -> Result<(), Response> {
        match d {
            Decision::Allow => Ok(()),
            d => Err(d.refusal(false)),
        }
    }
}

/// Reads that are answered only to the one who started the thing they ask about: a batch of web
/// addresses and a staged upload (`GET /api/backup/import/{id}/...`), a picture job
/// (`GET /api/images/generate/{job}`), a suggestion job (`/api/meal-plan/suggest/{job}`). Their handlers compare the caller with the owner, so the
/// gate must know who is logged in also where the route is open to everyone: taken for a
/// visitor, a logged-in user would be told that their own batch does not exist.
fn answers_its_owner(path: &str) -> bool {
    path.starts_with("/api/backup/import/") || path.starts_with("/api/images/generate/") || path.starts_with("/api/meal-plan/suggest/")
}

/// 401 with `WWW-Authenticate: <challenge>` and the usual `unauthorized` body. The challenge
/// comes from [`crate::oidc::OidcSettings::challenge`]: the bare `Bearer` while sign-in is off
/// or MCP is off, as before sign-in existed.
fn bearer_challenge(challenge: &str) -> Response {
    let mut r = AppError::unauthorized().into_response();
    r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_str(challenge).unwrap_or_else(|_| HeaderValue::from_static("Bearer")));
    r
}

/// A refusal of the gate of `/mcp` in the usual error shape (`{"error": {"code", "message"}}`),
/// for the codes `AppError` has no variant of.
fn mcp_gate_refusal(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({ "error": { "code": code, "message": message } }))).into_response()
}

/// The host a request was sent to: its `Host` header, or the address line of an HTTP/2 request.
fn request_host(req: &Request) -> Option<String> {
    req.headers().get(header::HOST).and_then(|v| v.to_str().ok().map(str::to_string)).or_else(|| req.uri().authority().map(|a| a.to_string()))
}

/// The gate of `/mcp`. A session cookie is not an MCP credential, and the access levels do
/// not apply here. In this order:
///
/// 1. no bearer value: 401 with the challenge;
/// 2. the shared token (configured or generated, src/mcp_token.rs), unless
///    `mcp.oidc.shared_token` turned it off: compared in constant time, never parsed as a JWT;
/// 3. sign-in (OIDC) off: 401 with the bare `Bearer`, as before sign-in existed;
/// 4. `mcp.oidc.require_https` behind a trusted proxy: a request the proxy did not mark HTTPS
///    is refused with 403 before its token is looked at (not 401, which would make a client
///    such as Home Assistant ask for a new sign-in that cannot help);
/// 5. the sign-in token, checked by `svc.oidc` ([`crate::oidc::Validator`]): 401, 403
///    `insufficient_scope` or 503 as its verdict says.
///
/// Wrong tokens are counted per client address (src/mcp_token.rs, [`crate::mcp_token::WrongTokens`]):
/// a bearer value that is neither the shared token nor a valid sign-in token, refused in step 3,
/// 4 or 5 (401 `invalid_token`, or the 403 of step 4), is counted, and past the limit the answer
/// is 429 `too_many_attempts` with `Retry-After` instead. Every check comes before the count, so
/// a right token (shared or signed-in) always gets in, also from an address that is over its
/// limit. Not counted: a request with no bearer value (an assistant's first request before it
/// signs in carries none, and it guesses nothing), a valid sign-in token without a grant, and a
/// sign-in token that could not be checked (503).
///
/// A request let through carries its [`McpIdentity`] (who it comes from and what its token
/// allows), which the MCP handler reads; without one the handler refuses it. The one exception:
/// a valid token without a grant while MCP is off goes on without an identity, so that
/// `http_guard` answers 403 `mcp_off` and not `insufficient_scope`. The error bodies never say
/// which check failed; the validator logs that.
async fn mcp_auth(AxState(gate): AxState<Arc<Gate>>, mut req: Request, next: Next) -> Response {
    use crate::oidc::{McpIdentity, Verdict};
    // one snapshot for the whole decision: its settings and its validator belong together
    // (a settings change gives the next snapshot both), and a request in flight keeps them
    let svc = gate.live.current();
    let mode = svc.cfg.mcp.mode;
    let o = svc.oidc.settings();
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    let client = ClientAddr::derive(peer, req.headers(), &svc.cfg.security.trusted_proxies);
    let https = client.https;
    let client_key = client.key();
    req.extensions_mut().insert(client);
    let Some(presented) = bearer_token(req.headers()) else {
        return bearer_challenge(&o.challenge(mode, None));
    };
    // the live token: one replaced in the dialog stops working with this request
    if o.shared_token_on() && svc.mcp_tokens.matches(&presented) {
        req.extensions_mut().insert(Actor::Api);
        req.extensions_mut().insert(McpIdentity::shared_token());
        return next.run(req).await;
    }
    // the token was compared and is wrong: count it; past the limit the refusal becomes a 429
    let wrong = |refusal: Response| -> Response {
        let tokens = &svc.mcp_tokens.wrong;
        match tokens.hit(tokens.now(), &client_key) {
            Ok(()) => refusal,
            Err(wait) => {
                tracing::warn!(client = %client_key, "wrong tokens on /mcp: over the limit, answered 429");
                crate::mcp_token::too_many_wrong_tokens(wait)
            }
        }
    };
    if !o.enabled {
        return wrong(bearer_challenge("Bearer"));
    }
    // only a trusted proxy can say how the request arrived, so without TRUSTED_PROXIES there
    // is nothing to check per request (the start-up check of `resource` still applies)
    if o.require_https && !svc.cfg.security.trusted_proxies.is_empty() && !https {
        tracing::warn!("sign-in token on /mcp refused: the request did not arrive over HTTPS through a trusted proxy (mcp.oidc.require_https)");
        return wrong(
            AppError::Forbidden(
                "sign-in tokens for /mcp are only accepted over HTTPS, and this request did not arrive over HTTPS through the trusted proxy; the token was not checked. \
                 Use the server's https:// address (an administrator can waive this with the setting mcp.oidc.require_https)"
                    .into(),
            )
            .into_response(),
        );
    }
    match svc.oidc.check(&presented).await {
        Verdict::Accepted(identity) => {
            // a signed-in assistant: no longer counted as a request without a session (src/overload.rs)
            if let Some(slot) = req.extensions().get::<crate::overload::Slot>() {
                slot.leave_anonymous();
            }
            // Actor::Api for anything that reads the actor; who it really is travels in the identity
            req.extensions_mut().insert(Actor::Api);
            req.extensions_mut().insert(identity);
            next.run(req).await
        }
        // with MCP off the answer is `mcp_off` from http_guard, whatever the token allows
        Verdict::NoGrant if mode == crate::features::McpMode::Off => next.run(req).await,
        Verdict::NoGrant => {
            let mut r = mcp_gate_refusal(
                StatusCode::FORBIDDEN,
                "insufficient_scope",
                "this sign-in does not give access to MCP on this server; an administrator decides who may read or write",
            );
            if let Ok(v) = HeaderValue::from_str(&o.challenge(mode, Some("insufficient_scope"))) {
                r.headers_mut().insert(header::WWW_AUTHENTICATE, v);
            }
            r
        }
        Verdict::Invalid => wrong(bearer_challenge(&o.challenge(mode, Some("invalid_token")))),
        // no challenge: the token may be fine, and a new sign-in would not help
        Verdict::Unavailable { retry_after_secs } => {
            let mut r = mcp_gate_refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "oidc_unavailable",
                "the sign-in provider's keys cannot be fetched right now, so the token could not be checked; try again later",
            );
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs));
            r
        }
    }
}

/// The gate of the web API: one copy per route, each with its route's [`Rule`].
///
/// 1. Who is asking: a valid session cookie makes the visitor a user or an administrator
///    (the session's epochs must be current and the user must still pass the allow-list or
///    group check, re-checked every `AUTHZ_RECHECK_SECS`). A state-changing request counts
///    as that user only with the session's `X-CSRF-Token` and, when `PUBLIC_ORIGIN` is set,
///    a matching `Origin`/`Referer`. Everyone else is anonymous. The bearer token is not
///    looked at: it is for `/mcp` only.
/// 2. May they: the route's rule against the `[access]` levels ([`Rule::decide`]). A refusal
///    is 401 when logging in would help, 403 when the visitor is logged in but not allowed,
///    and 403 `switched_off` when the group is off for everyone.
/// 3. Open editing: a state-changing request that is let through without a session, on a
///    group that is open to `anyone`, must pass [`access::open_write_check`] and the limit
///    per client address ([`OpenWriteLimiter`]).
///
/// The gate also derives the client address ([`ClientAddr`], honouring forwarded headers
/// only from `TRUSTED_PROXIES`) and, with `REQUIRE_HTTPS_LOGIN`, refuses `POST /api/login`
/// before its body (the password) is read.
async fn auth(AxState(route): AxState<RouteGate>, mut req: Request, next: Next) -> Response {
    let RouteGate { gate, rule } = route;
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let write = !matches!(method, Method::GET | Method::HEAD);
    // the settings of this request, for the gate and for the handler
    let svc = gate.live.current();
    req.extensions_mut().insert(Snapshot(svc.clone()));
    let cfg = svc.cfg.clone();
    let sec = &cfg.security;
    let levels = &cfg.access;

    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    let client = ClientAddr::derive(peer, req.headers(), &sec.trusted_proxies);
    req.extensions_mut().insert(client.clone());

    if method == Method::POST && path == "/api/login" {
        if sec.require_https_login && !client.https {
            tracing::warn!(peer = ?client.peer, "login refused: not received over HTTPS through a trusted proxy");
            let at = sec.public_origin.as_deref().map(|o| format!(" at {o}")).unwrap_or_default();
            return AppError::Forbidden(format!(
                "login is only accepted over HTTPS{at}; this request did not arrive through the HTTPS proxy, and the password was not checked"
            ))
            .into_response();
        }
        if auth::origin_foreign(req.headers(), sec.public_origin.as_deref()) {
            return AppError::Forbidden("login request from a foreign origin".into()).into_response();
        }
    }

    // someone who is not logged in may use this route
    let open = rule.decide(levels, Visitor::Anonymous).allowed();

    // The session is only looked at where it is used (writes, routes that need a login,
    // /api/me, and the reads that belong to the one who asks), so ordinary page reads on an
    // open server do not cost an epoch lookup.
    let mut visitor = Visitor::Anonymous;
    let wants_session = write || !open || path == "/api/me" || answers_its_owner(&path);
    if wants_session
        && let Some(secret) = cfg.session_secret.as_deref()
        && let Some(sess) = session_from(req.headers(), secret)
    {
        // the CSRF token and the Origin/Referer only matter for a write: a GET or HEAD skips both checks
        let (csrf_ok, origin_ok) = if write {
            let presented = req.headers().get(auth::CSRF_HEADER).and_then(|v| v.to_str().ok()).unwrap_or("");
            (auth::ct_eq(sess.csrf.as_bytes(), presented.as_bytes()), auth::origin_ok(req.headers(), sec.public_origin.as_deref()))
        } else {
            (true, true)
        };
        let passes = !write || (csrf_ok && origin_ok);
        if !passes && !open {
            let msg = if !csrf_ok { "missing or invalid CSRF token" } else { "request Origin/Referer does not match PUBLIC_ORIGIN" };
            return AppError::Forbidden(msg.into()).into_response();
        }
        match svc.auth.validate(&sess).await {
            SessionCheck::Valid { admin } => {
                if passes {
                    visitor = if admin { Visitor::Admin } else { Visitor::User };
                    req.extensions_mut().insert(Actor::User(sess.uid.clone()));
                    req.extensions_mut().insert(CurrentUser { uid: sess.uid.clone(), admin });
                }
                req.extensions_mut().insert(sess);
            }
            SessionCheck::Invalid(why) => {
                tracing::debug!(uid = %sess.uid, why, "session cookie ignored");
            }
            SessionCheck::Unavailable(e) => {
                tracing::warn!(uid = %sess.uid, error = %e, "cannot validate session");
                if !open && passes {
                    return AppError::Unavailable("cannot verify your session right now; try again shortly".into()).into_response();
                }
                if passes && path == "/api/logout" {
                    // logout cannot end the sessions now; the handler says so with a 503
                    req.extensions_mut().insert(SessionUnverified);
                }
            }
        }
    }

    let decision = rule.decide(levels, visitor);
    if !decision.allowed() {
        // the settings are for an administrator: say so, not only "log in"
        if matches!(decision, Decision::Login(_)) && (path == "/api/settings" || path.starts_with("/api/settings/")) {
            return crate::setup::settings::login_needed(bearer_token(req.headers()).is_some()).into_response();
        }
        return decision.refusal(bearer_token(req.headers()).is_some());
    }

    if visitor == Visitor::Anonymous {
        // open editing: this request changes something (or spends the AI model's time), comes
        // without a session, and is let through because a group is open to everyone
        if write && rule.open_to_everyone(levels) {
            if let Err(why) = access::open_write_check(req.headers(), request_host(&req).as_deref(), sec.public_origin.as_deref()) {
                tracing::warn!(peer = ?client.peer, path = %log_path(&path), why, "change without a login refused");
                return access::cross_site(why);
            }
            if let Err(wait) = gate.open_writes.hit(auth::now(), &client.key()) {
                tracing::warn!(client = %client.key(), path = %log_path(&path), "too many changes without a login from this address");
                return access::too_many(wait);
            }
        }
        req.extensions_mut().insert(Actor::Visitor);
    }
    req.extensions_mut().insert(Granted { visitor, access: levels.clone() });
    next.run(req).await
}

/// Linear scaling is part of reading a recipe, and so is weight conversion with the table and
/// the cache. `mode: "ai"` and `lookup: true` also need the `ai` group, which is asked for here
/// because the route's rule cannot see the request body.
async fn scale(
    State(s): State<AppService>,
    Path(id): Path<String>,
    granted: Option<Extension<Granted>>,
    Json(b): Json<ScaleRequest>,
) -> Response {
    let wants_ai = b.mode == ScaleMode::Ai || b.lookup;
    let allow_ai = match (wants_ai, &granted) {
        (true, Some(Extension(g))) => match g.require(Group::Ai) {
            Ok(()) => true,
            Err(refusal) => return refusal,
        },
        // without the gate (tests through `api_router`) nobody is known, so the AI is refused
        _ => false,
    };
    match s.scale_recipe(&id, b, allow_ai).await {
        Ok(r) => Json(r).into_response(),
        Err(e) => e.into_response(),
    }
}

async fn ask(
    State(s): State<AppService>,
    Path(id): Path<String>,
    Json(b): Json<AskRequest>,
) -> AppResult<Json<AskResponse>> {
    s.ask_recipe(&id, b).await.map(Json)
}

async fn login(
    State(s): State<AppService>,
    client: Option<Extension<ClientAddr>>,
    Json(body): Json<LoginRequest>,
) -> AppResult<Response> {
    let ip = client.map(|Extension(c)| c.key()).unwrap_or_else(|| "unknown".into());
    if let Err(refused) = s.check_login_rate(&ip, &body.uid).await {
        return Ok(refused.into_response());
    }
    let secret = s.cfg.session_secret.as_deref().ok_or_else(|| AppError::Internal("session signing is not configured".into()))?;
    let out = s.login(&body.uid, &body.password).await?;
    // the place this name logged in from is spared by the login limit per name from now on
    s.note_login_ok(&ip, &body.uid).await;
    let sess = auth::new_session_from(&out);
    let token = auth::encode(secret, &sess);
    let local = out.source == auth::SessionSource::Local;
    let mut resp = Json(json!({ "uid": out.uid, "csrf": sess.csrf, "admin": out.admin, "local": local })).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, auth::session_set_cookie(&token, s.cfg.security.cookie_secure).parse().unwrap());
    *resp.status_mut() = StatusCode::OK;
    Ok(resp)
}

/// A session cookie with a valid signature and CSRF token whose epochs could not be checked
/// (the session store is unavailable). Inserted by the gate for `POST /api/logout` only.
#[derive(Debug, Clone, Copy)]
struct SessionUnverified;

/// Clears the cookie and, for a valid session, bumps the user's epoch, which ends that
/// user's sessions on every device (the per-user epoch cannot single out one cookie).
/// When the sessions cannot be ended (the session store is down) the answer is 503: the
/// cookie is still cleared in this browser, but other copies of it stay valid, and the
/// client must be told so.
async fn logout(
    State(s): State<AppService>,
    sess: Option<Extension<auth::Session>>,
    actor: Option<Extension<Actor>>,
    unverified: Option<Extension<SessionUnverified>>,
) -> AppResult<Response> {
    let clear = auth::session_clear_cookie(s.cfg.security.cookie_secure);
    let failed = |why: &str| {
        let mut r = AppError::Unavailable(format!(
            "you are logged out in this browser, but your sessions could not be ended ({why}); other devices or copies of the \
             session stay logged in. Log in and out again shortly"
        ))
        .into_response();
        r.headers_mut().insert(header::SET_COOKIE, clear.parse().unwrap());
        r
    };
    if unverified.is_some() {
        return Ok(failed("the session store is unavailable"));
    }
    let mut revoked = false;
    if let Some(Extension(sess)) = sess {
        // a valid session without Actor::User means the CSRF token or Origin was wrong:
        // reject, so a cross-site request cannot log the user out
        if !matches!(actor, Some(Extension(Actor::User(_)))) {
            return Err(AppError::Forbidden("missing or invalid CSRF token".into()));
        }
        match s.auth.revoke_user(&sess.uid).await {
            Ok(_) => revoked = true,
            Err(e) => {
                tracing::warn!(uid = %sess.uid, error = %e, "logout could not bump the session epoch; cookie cleared only");
                return Ok(failed("the session store did not accept the change"));
            }
        }
    }
    let mut resp = Json(json!({ "ok": true, "sessions_revoked": revoked })).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, clear.parse().unwrap());
    Ok(resp)
}

/// `Content-Disposition` for a repository file name: an ASCII
/// `filename` with quotes, backslashes, control and non-ASCII characters replaced, plus an
/// RFC 5987 `filename*` carrying the exact UTF-8 name percent-encoded (control characters
/// removed). Nothing from the name can end the parameter or start a new one.
pub fn content_disposition(kind: &str, name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | ';' | '%') || c == ' ' { c } else { '_' }).collect();
    let mut enc = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{enc}")
}

/// The whole request body, or `None` when it is larger than `limit` bytes: by its declared
/// `Content-Length` (nothing is read then) or while reading.
async fn read_capped(headers: &HeaderMap, body: axum::body::Body, limit: usize) -> Option<axum::body::Bytes> {
    let declared = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|n| n > limit as u64) {
        return None;
    }
    axum::body::to_bytes(body, limit).await.ok()
}

/// Live preview. Bounded before the body is read, so that an anonymous caller cannot make the
/// server buffer or parse a large body: an anonymous caller
/// may send at most `PREVIEW_MAX_BYTES` (Content-Length is checked first, then the body is
/// read with that cap), a logged-in or bearer caller the global body limit; the service then
/// checks the recipe text and runs the parser on the blocking pool.
async fn preview(State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, body: axum::body::Body) -> Response {
    let anonymous = !matches!(actor, Some(Extension(Actor::User(_) | Actor::Api)));
    let limit = if anonymous { s.cfg.security.preview_max_bytes } else { GLOBAL_BODY_LIMIT };
    let too_large = || {
        let msg = if anonymous {
            format!("request body larger than {limit} bytes (PREVIEW_MAX_BYTES); log in to preview larger recipes")
        } else {
            format!("request body larger than {limit} bytes")
        };
        (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({ "error": { "code": "payload_too_large", "message": msg } }))).into_response()
    };
    let Some(bytes) = read_capped(&headers, body, limit).await else { return too_large() };
    let req: PreviewRequest = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(e) => return AppError::BadRequest(format!("invalid JSON body: {e}")).into_response(),
    };
    match s.preview_recipe_for(req, anonymous).await {
        Ok(p) => Json(p).into_response(),
        Err(e) => e.into_response(),
    }
}

/// The current web session, plus the server features the web UI reads at start-up
/// (`drafts`: which draft sources are available and their limits; `shopping`: whether shopping
/// lists are on, and their unit hint; `meal_plan`: whether the meal plan is on, the first
/// day of its week, whether Home shows its Today line and whether its calendar feed is on; present for anonymous callers too), plus what this visitor may do: `can` (one true/false per access group) and
/// `access` (`preset`, `levels`, and `login`: whether anybody can log in at all, which
/// needs the session key and a login method), plus `local` (the logged-in account is a local
/// one, so its password can be changed here) and `login` (`local`, `ldap`: the login methods
/// that work on this server). `Cache-Control: private, no-store`: the answer carries the CSRF
/// token and follows the session.
async fn me(State(s): State<AppService>, sess: Option<Extension<auth::Session>>, user: Option<Extension<CurrentUser>>) -> Response {
    let mut v = match (sess, user) {
        (Some(Extension(s)), Some(Extension(u))) => json!({ "uid": u.uid, "csrf": s.csrf, "admin": u.admin, "local": s.src == auth::SessionSource::Local }),
        _ => json!({ "uid": null, "csrf": null, "admin": false, "local": false }),
    };
    v["drafts"] = s.draft_features();
    v["images"] = s.cfg.images.features();
    v["images"]["generate"] = json!(s.cfg.feature(crate::features::Feature::PictureGen).is_available());
    v["ai"] = s.ai_features();
    // shopping lists: switched on or not, and the unit hint (who may use them is in `can`)
    v["shopping"] = s.shopping_features();
    // the meal plan: switched on or not, and the first day of its week (who may use it is in `can`)
    v["meal_plan"] = s.meal_plan_features();
    // what this visitor may do, by access group; the levels behind it; whether logging in is possible
    let visitor = match v["uid"].is_string() {
        true if v["admin"] == json!(true) => Visitor::Admin,
        true => Visitor::User,
        false => Visitor::Anonymous,
    };
    let levels = &s.cfg.access;
    v["can"] = levels.can(visitor);
    // for the menu's "Connect an AI assistant": the mode, whether a token exists (never the
    // token itself), and whether this visitor is shown the item (MCP is on and they are logged in)
    let mcp_on = s.cfg.mcp.mode != crate::features::McpMode::Off;
    // `token` is false while mcp.oidc.shared_token switches the shared token off; `oidc`: assistants can sign in
    let oidc = &s.cfg.mcp_oidc;
    v["mcp"] = json!({ "mode": s.cfg.mcp.mode.as_str(), "token": s.mcp_tokens.is_set() && oidc.shared_token_on(), "connect": mcp_on && visitor != Visitor::Anonymous, "oidc": oidc.enabled });
    // the login methods come from the running server (`AuthState`), not from the settings
    // text, so a method that was switched off for this process is not offered
    let secret = s.cfg.session_secret.is_some();
    let (local, ldap) = (secret && s.auth.local.is_some(), secret && s.auth.ldap.is_on());
    v["login"] = json!({ "local": local, "ldap": ldap });
    v["access"] = json!({ "preset": levels.preset.name(), "login": local || ldap, "levels": levels.levels() });
    // for the marker on Settings: a newer yt-dlp than the one in use is known from the last
    // check (administrators only; runs nothing, asks nobody)
    if visitor == Visitor::Admin {
        v["ytdlp_update"] = json!(s.ytdlp.known_update(ytdlp_base(&s).as_deref()));
    }
    let mut resp = Json(v).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    resp
}

/// `POST /api/images/generate` (docs/IMAGES.md, "Pictures made by AI"). 503 first when no
/// picture model is configured; the body is read with a cap sized for a draft; parse errors
/// never quote the body. The picture is made by a job of the caller's (202).
async fn generate_image(State(s): State<AppService>, actor: Option<Extension<Actor>>, headers: HeaderMap, body: axum::body::Body) -> Response {
    if let Err(e) = s.require_feature(crate::features::Feature::PictureGen) {
        return e.into_response();
    }
    let limit = s.cfg.security.max_recipe_bytes + 64 * 1024;
    let too_large = || AppError::PayloadTooLarge(format!("request body larger than {limit} bytes (MAX_RECIPE_BYTES plus 64 KiB)")).into_response();
    let Some(bytes) = read_capped(&headers, body, limit).await else { return too_large() };
    let req: crate::imagegen::GenerateRequest = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(e) => {
            return AppError::BadRequest(format!(
                "the request body is not the expected JSON (line {}, column {}); send {{\"recipe\": \"<id, slug or path>\"}} or {{\"draft\": {{\"title\": ..., \"body\": ...}}}}",
                e.line(),
                e.column()
            ))
            .into_response();
        }
    };
    match s.as_caller(caller_of(&actor)).start_picture_job(req).await {
        Ok(r) => (StatusCode::ACCEPTED, Json(r)).into_response(),
        Err(e) => e.into_response(),
    }
}

/// `?wait=` of `GET /api/images/generate/{job}`.
#[derive(Debug, serde::Deserialize)]
struct PictureJobQuery {
    wait: Option<String>,
}

/// `GET /api/images/generate/{job}` (docs/IMAGES.md, "Pictures made by AI").
async fn picture_job(State(s): State<AppService>, actor: Option<Extension<Actor>>, Path(job): Path<String>, Query(q): Query<PictureJobQuery>) -> AppResult<Response> {
    let wait = match q.wait.as_deref().map(str::trim) {
        None | Some("") => 0,
        Some(w) => w.parse::<u64>().map_err(|_| AppError::BadRequest("wait must be a whole number of seconds".into()))?,
    };
    let v = s.as_caller(caller_of(&actor)).picture_job(&job, std::time::Duration::from_secs(wait)).await?;
    let mut resp = Json(v).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(resp)
}

/// `DELETE /api/images/generate/{job}`.
async fn cancel_picture_job(State(s): State<AppService>, actor: Option<Extension<Actor>>, Path(job): Path<String>) -> AppResult<StatusCode> {
    s.as_caller(caller_of(&actor)).cancel_picture_job(&job)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `POST /api/images`. The body limit is this route's own (picture and thumbnail at their
/// largest in base64); parse errors never quote the body.
async fn upload_image(State(s): State<AppService>, headers: HeaderMap, body: axum::body::Body) -> Response {
    let limit = s.cfg.images.upload_body_limit();
    let too_large = || AppError::PayloadTooLarge(format!("request body larger than {limit} bytes (from IMAGE_MAX_BYTES and IMAGE_THUMB_MAX_BYTES)")).into_response();
    let Some(bytes) = read_capped(&headers, body, limit).await else { return too_large() };
    // a body of several MiB: parsed on the blocking pool (the picture lane, like the checks)
    let parsed = crate::blocking::run(&crate::blocking::PICTURE, move || serde_json::from_slice::<crate::service::images::ImageUpload>(&bytes)).await;
    let req: crate::service::images::ImageUpload = match parsed {
        Err(e) => return e.into_response(),
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            return AppError::BadRequest(format!(
                "the request body is not the expected JSON (line {}, column {}); send {{\"media_type\": \"image/jpeg\", \"data\": \"<base64>\", \"thumb\": {{...}}}}",
                e.line(),
                e.column()
            ))
            .into_response();
        }
    };
    match s.upload_image(req).await {
        Ok((created, r)) => (if created { StatusCode::CREATED } else { StatusCode::OK }, Json(r)).into_response(),
        Err(e) => e.into_response(),
    }
}

/// `GET /images/{hh}/{file}` (docs/IMAGES.md section 3).
/// The `v` of the query (a thumbnail's version, [`crate::images::thumb_url`]) is read from the
/// raw query: anything else in it is ignored, and a malformed query is no error.
async fn serve_image(State(s): State<AppService>, Path((hh, file)): Path<(String, String)>, RawQuery(query): RawQuery, headers: HeaderMap) -> Response {
    let nosniff = (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    let csp = (header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'"));
    let not_found = || (StatusCode::NOT_FOUND, [nosniff.clone(), csp.clone()], Json(json!({ "error": { "code": "not_found", "message": "no such picture" } }))).into_response();
    let inm = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok());
    let version = query.as_deref().and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("v=")));
    let img = match s.serve_image(&hh, &file, inm, version).await {
        Ok(Some(i)) => i,
        Ok(None) => return not_found(),
        Err(e) => return e.into_response(),
    };
    let Ok(etag) = HeaderValue::from_str(&img.etag) else { return not_found() };
    let cache = (header::CACHE_CONTROL, HeaderValue::from_static(img.cache_control));
    match img.body {
        crate::service::images::ImageBody::NotModified => (StatusCode::NOT_MODIFIED, [nosniff, csp, cache, (header::ETAG, etag)]).into_response(),
        crate::service::images::ImageBody::Bytes(b) => (StatusCode::OK, [nosniff, csp, cache, (header::ETAG, etag), (header::CONTENT_TYPE, HeaderValue::from_static(img.media_type.mime()))], b).into_response(),
        crate::service::images::ImageBody::Stream(st) => {
            use tokio::io::AsyncReadExt;
            let len = HeaderValue::from(st.size);
            let reader = std::io::Cursor::new(st.head.clone()).chain(st);
            let body = axum::body::Body::from_stream(tokio_util::io::ReaderStream::new(reader));
            (StatusCode::OK, [nosniff, csp, cache, (header::ETAG, etag), (header::CONTENT_TYPE, HeaderValue::from_static(img.media_type.mime())), (header::CONTENT_LENGTH, len)], body).into_response()
        }
    }
}

/// `POST /api/recipes/draft`. The body limit is this route's own
/// ([`crate::config::DraftConfig::body_limit`], sized for the pictures): Content-Length is
/// checked first, then the body is read with that cap. Parse errors never quote the body
/// (it may hold pasted text or picture data).
///
/// The route needs the `add` group. A draft that needs the AI also needs the `ai` group, but
/// only the service finds out whether it does (a page with structured recipe data does not).
/// So for a visitor without the `ai` group the service runs with AI drafts withheld
/// ([`crate::features::AiSwitches::drafts_withheld`]), and its "withheld" answer is replaced by
/// the gate's own refusal for the `ai` group. Drafts that are switched off or not set up answer
/// that instead, as they do to everybody: "log in" is said only where a login would help.
async fn draft(State(s): State<AppService>, granted: Option<Extension<Granted>>, headers: HeaderMap, body: axum::body::Body) -> Response {
    // without the gate (tests through `api_router`) nobody is known and nothing is refused here
    let ai_refusal = granted.and_then(|Extension(g)| g.require(Group::Ai).err());
    let s = match &ai_refusal {
        None => s,
        Some(_) => {
            let mut cfg = (*s.cfg).clone();
            cfg.ai.drafts_withheld = true;
            let mut s = s;
            s.cfg = Arc::new(cfg);
            s
        }
    };
    let limit = s.cfg.drafts.body_limit();
    let too_large = || AppError::PayloadTooLarge(format!("request body larger than {limit} bytes (the draft route's limit, from DRAFT_MAX_IMAGES and DRAFT_MAX_IMAGE_BYTES)")).into_response();
    let Some(bytes) = read_capped(&headers, body, limit).await else { return too_large() };
    // a body of up to tens of MiB (pictures as base64) is parsed on the blocking pool under a
    // picture permit, like `POST /api/images`, not on an async worker
    let parsed = crate::blocking::run(&crate::blocking::PICTURE, move || {
        serde_json::from_slice::<crate::draft::DraftRequest>(&bytes).map_err(|e| {
            let what = match e.classify() {
                serde_json::error::Category::Syntax | serde_json::error::Category::Eof => "is not valid JSON",
                _ => "does not have the expected fields",
            };
            (what, e.line(), e.column())
        })
    })
    .await;
    let req: crate::draft::DraftRequest = match parsed {
        Ok(Ok(r)) => r,
        Ok(Err((what, line, column))) => {
            return AppError::BadRequest(format!(
                "the request body {what} (line {line}, column {column}); send {{\"source\": \"url\", \"url\": ...}}, {{\"source\": \"text\", \"text\": ...}}, {{\"source\": \"image\", \"images\": [{{\"media_type\", \"data\"}}]}} or {{\"source\": \"variation\", \"recipe\": ..., \"instruction\": ...}}"
            ))
            .into_response();
        }
        Err(e) => return e.into_response(),
    };
    match (s.draft_recipe(req).await, ai_refusal) {
        (Ok(d), _) => Json(d).into_response(),
        (Err(AppError::SwitchedOff { code: crate::features::WITHHELD, .. }), Some(refusal)) => refusal,
        (Err(e), _) => e.into_response(),
    }
}

#[derive(Debug, serde::Deserialize)]
struct RevokeRequest {
    uid: String,
}

// The administration routes below carry `Rule::Group(Group::Admin)` in the table: the gate
// lets a request through at the level of the `admin` group (`admin` unless the settings say
// `user`; never `anyone`). The handlers do not check again.

async fn revoke_user(State(s): State<AppService>, Json(b): Json<RevokeRequest>) -> AppResult<Json<Value>> {
    s.revoke_user_sessions(&b.uid).await.map(Json)
}

async fn revoke_all(State(s): State<AppService>) -> AppResult<Json<Value>> {
    s.revoke_all_sessions().await.map(Json)
}

/// What an MCP client needs to reach this server: the `/mcp` address, the mode and the bearer
/// token. The token lets its holder read and change every recipe, so it is given to
/// administrators only: with `access.admin = user` an ordinary user reaches this route and gets
/// the address with `"token": null`. The address is the public origin when one is set (the
/// gate refuses other hosts then); otherwise the address this request came in on.
async fn mcp_connection(
    State(s): State<AppService>,
    user: Option<Extension<CurrentUser>>,
    client: Option<Extension<ClientAddr>>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    let admin = user.as_ref().is_some_and(|u| u.admin);
    mcp_connection_answer(&s, admin, client.as_ref().map(|c| &c.0), &headers).map(Json)
}

/// With OIDC on, the address is the configured `resource`, never one built from `Host`: it
/// must be the address the provider's tokens name. While mcp.oidc.shared_token switches the
/// shared token off, no token is sent and none counts as fixed, whatever is stored.
fn mcp_connection_answer(s: &AppService, admin: bool, client: Option<&ClientAddr>, headers: &HeaderMap) -> AppResult<Value> {
    let oidc = &s.cfg.mcp_oidc;
    let url = match (oidc.enabled, oidc.resource.as_deref(), s.cfg.security.public_origin.as_deref()) {
        // the loader refuses OIDC on without a resource, so the first arm always holds then
        (true, Some(r), _) => r.to_string(),
        (_, _, Some(o)) => format!("{o}/mcp"),
        _ => {
            let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).map(str::trim).filter(|h| !h.is_empty());
            let host = host.ok_or_else(|| AppError::BadRequest("the request carries no Host header".into()))?;
            let https = client.is_some_and(|c| c.https);
            format!("{}://{host}/mcp", if https { "https" } else { "http" })
        }
    };
    let shared = oidc.shared_token_on();
    Ok(json!({
        "url": url,
        "token": s.mcp_tokens.current().filter(|_| admin && shared),
        "mode": s.cfg.mcp.mode.as_str(),
        "token_fixed": shared && s.mcp_tokens.is_fixed(),
        "token_admin": admin,
        "oidc": oidc.connection_json(),
    }))
}

/// `POST /api/mcp/token` and `POST /api/mcp/token/replace`: a new random token, live at once
/// (src/mcp_token.rs). For administrators only, also where `access.admin = user` lets every
/// user reach the route: the token gives full access to the recipes.
async fn mcp_token_new(s: AppService, replace: bool, user: Option<Extension<CurrentUser>>, client: Option<Extension<ClientAddr>>, headers: HeaderMap) -> AppResult<Json<Value>> {
    let Some(Extension(user)) = user.filter(|u| u.admin) else {
        return Err(AppError::Forbidden("only an administrator may create or replace the MCP token".into()));
    };
    // a stored token is kept: setting the switch back to true makes it work again
    if !s.cfg.mcp_oidc.shared_token_on() {
        return Err(AppError::Conflict(
            "the shared MCP token is switched off on this server (mcp.oidc.shared_token = false), so none is created or replaced here; assistants connect by signing in".into(),
        ));
    }
    s.mcp_tokens.generate(replace)?;
    tracing::info!(uid = %user.uid, replace, "MCP token generated from the web UI");
    mcp_connection_answer(&s, true, client.as_ref().map(|c| &c.0), &headers).map(Json)
}

async fn mcp_token_generate(State(s): State<AppService>, user: Option<Extension<CurrentUser>>, client: Option<Extension<ClientAddr>>, headers: HeaderMap) -> AppResult<Json<Value>> {
    mcp_token_new(s, false, user, client, headers).await
}

async fn mcp_token_replace(State(s): State<AppService>, user: Option<Extension<CurrentUser>>, client: Option<Extension<ClientAddr>>, headers: HeaderMap) -> AppResult<Json<Value>> {
    mcp_token_new(s, true, user, client, headers).await
}

async fn assign_ids(
    State(s): State<AppService>,
    actor: Option<Extension<Actor>>,
    headers: HeaderMap,
    body: Option<Json<AssignIdsRequest>>,
) -> AppResult<Json<IdAssignReport>> {
    let opts = write_options(&headers, None)?;
    s.as_caller(caller_of(&actor)).assign_ids(body.map(|b| b.0).unwrap_or_default(), opts.idempotency_key).await.map(Json)
}

/// The router of the table. With a gate, every row's handler is wrapped in the gate with
/// that row's rule, so no request reaches a handler without its rule having been looked up.
fn table_router(live: Live, gate: Option<Arc<Gate>>) -> Router {
    let mut by_path: BTreeMap<&'static str, MethodRouter<Live>> = BTreeMap::new();
    for (ep, mut mr) in table() {
        if let Some(gate) = &gate {
            mr = mr.layer(middleware::from_fn_with_state(RouteGate { gate: gate.clone(), rule: ep.rule }, auth));
            // the request timeout, around the gate and the handler (src/overload.rs)
            if let Some(limit) = crate::overload::request_timeout(ep.method, ep.path) {
                mr = mr.layer(middleware::from_fn_with_state(limit, crate::overload::cut_off));
            }
        }
        let cur = by_path.remove(ep.path).unwrap_or_default();
        by_path.insert(ep.path, cur.merge(mr));
    }
    let mut r = Router::new();
    for (path, mr) in by_path {
        r = r.route(path, mr);
    }
    r.with_state(live)
}

/// REST routes only (no `/mcp`, no gate: every caller is let through). Used by tests.
pub fn api_router(svc: AppService) -> Router {
    table_router(Live::new(svc), None)
}

/// Body limit of every route that does not set its own (authenticated imports need room).
pub const GLOBAL_BODY_LIMIT: usize = 25 * 1024 * 1024;
/// Body limit of the small open routes (login, logout, linear scale).
const SMALL_BODY_LIMIT: usize = 64 * 1024;

/// Refuse requests whose `Host` is not this server's when `PUBLIC_ORIGIN` is set.
///
/// Why: DNS rebinding. A web page on any site can make its own host name resolve to this
/// server's LAN address; the visitor's browser then sends same-origin requests (no CORS
/// involved) to this server, with the attacker's host name in `Host`, and lets the page read
/// the answers. Checking `Host` against the public origin (plus `ALLOWED_HOSTS`) stops
/// that. Requests without a `Host` (HTTP/1.0 tools, in-process tests) come from no browser
/// and pass; `/health` and `/ready` from a loopback peer pass whatever their `Host`, for the
/// proxy's and the release scripts' checks (`http://127.0.0.1:8080/ready`).
async fn host_check(AxState(live): AxState<Live>, req: Request, next: Next) -> Response {
    let cfg = live.cfg();
    let sec = &cfg.security;
    if sec.public_origin.is_some() {
        let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok().map(str::to_string)).or_else(|| req.uri().authority().map(|a| a.to_string()));
        if let Some(host) = host
            && !sec.host_allowed(&host)
        {
            let peer_loopback = req.extensions().get::<ConnectInfo<SocketAddr>>().is_some_and(|c| c.0.ip().to_canonical().is_loopback());
            let probe = matches!(req.uri().path(), "/health" | "/ready");
            if !(peer_loopback && probe) {
                tracing::warn!(host = ?host, path = %log_path(req.uri().path()), "request refused: Host is not PUBLIC_ORIGIN or ALLOWED_HOSTS");
                return AppError::Forbidden("this server does not answer to that host name (PUBLIC_ORIGIN / ALLOWED_HOSTS)".into()).into_response();
            }
        }
    }
    next.run(req).await
}

/// Cross-origin reads: none by default (no CORS headers at all; the
/// web UI is same-origin and API/MCP clients are not browsers). With `CORS_ALLOWED_ORIGINS`
/// those origins may call the API from a browser, without credentials (no cookies), so
/// only what is open to `anyone`; a change sent that way is refused by the open-editing check.
fn cors_layer(sec: &crate::config::SecurityConfig) -> Option<tower_http::cors::CorsLayer> {
    use axum::http::{HeaderName, HeaderValue};
    use tower_http::cors::{AllowOrigin, CorsLayer};
    let origins: Vec<HeaderValue> = sec.cors_allowed_origins.iter().filter(|o| *o != "*").filter_map(|o| HeaderValue::from_str(o).ok()).collect();
    if origins.is_empty() {
        return None;
    }
    Some(
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
            .allow_headers([
                header::CONTENT_TYPE,
                header::AUTHORIZATION,
                header::IF_MATCH,
                HeaderName::from_static("idempotency-key"),
            ])
            .expose_headers([header::RETRY_AFTER, header::CONTENT_DISPOSITION]),
    )
}

/// The complete app: REST + `/mcp` + auth + compression + tracing, with settings that never change (tests,
/// and callers that build the service in code).
pub fn app(svc: AppService) -> Router {
    app_live(Live::new(svc))
}

/// The complete app over live settings ([`crate::service::live`]): every request is served
/// with the settings current when it arrives. Built once at start and not live: the CORS
/// layer and the limit on changes without a login.
pub fn app_live(live: Live) -> Router {
    app_live_with(live, crate::overload::Limits::default())
}

/// [`app_live`] with the given request limits (tests use small ones).
///
/// The layers, from the outside in: trace, the security headers (src/security_headers.rs), host check, CORS, compression, admission (the
/// limits on requests in flight, src/overload.rs), the body limit, the routes; on each route
/// of the table the request timeout, then the gate, then the handler. The time to send a
/// request head and the cap on connections are the accept loop's (src/listen.rs).
pub fn app_live_with(live: Live, limits: crate::overload::Limits) -> Router {
    let cfg = live.cfg();
    let gate = Arc::new(Gate { live: live.clone(), open_writes: OpenWriteLimiter::new(&cfg.access) });
    let admission = crate::overload::Admission { limits: Arc::new(limits), live: live.clone() };
    let mut r = table_router(live.clone(), Some(gate.clone()))
        // route_layer: the gate wraps `/mcp` only, not the fallback, so an unknown path stays a 404.
        // The gate attaches each request's identity (McpIdentity), which the MCP handler needs:
        // the MCP router served without this gate refuses every list and call.
        .merge(crate::mcp::http_router(live.clone()).route_layer(middleware::from_fn_with_state(gate, mcp_auth)))
        .layer(DefaultBodyLimit::max(GLOBAL_BODY_LIMIT))
        // before any handler, the gate included: a request that finds no free slot costs nothing
        .layer(middleware::from_fn_with_state(admission, crate::overload::admit));
    // response compression (src/routes/compression.rs); the marker for the paths it must skip
    // runs inside it. The host check's refusals, outside it, are small.
    r = r.layer(middleware::from_fn(compression::mark_uncompressed)).layer(compression::layer());
    if let Some(cors) = cors_layer(&cfg.security) {
        r = r.layer(cors);
    }
    // the security headers (src/security_headers.rs) outside the host check, so its refusals get them too
    r.layer(middleware::from_fn_with_state(live, host_check)).layer(middleware::from_fn(crate::security_headers::layer)).layer(TraceLayer::new_for_http().make_span_with(request_span))
}

/// The paths of the server's own log lines: the calendar feed's token left out (docs/MEAL_PLAN.md
/// 14.7; the reverse proxy's access log still has it).
use crate::service::meal_plan::feed::log_path;

/// tower-http's request span, as its default one (method, uri, version, at debug), with the
/// calendar feed's token left out of the uri.
fn request_span<B>(req: &axum::http::Request<B>) -> tracing::Span {
    let path = req.uri().path();
    let shown = log_path(path);
    let uri = if matches!(shown, std::borrow::Cow::Borrowed(_)) { req.uri().to_string() } else { shown.into_owned() };
    tracing::debug_span!(target: "tower_http::trace::make_span", "request", method = %req.method(), uri = %uri, version = ?req.version())
}

/// Markdown table for docs/MCP.md, generated from the router table and the MCP tool list.
pub fn parity_markdown() -> String {
    let mut s = String::new();
    s.push_str("| UI action | HTTP endpoint | Access | MCP tool | Notes |\n|---|---|---|---|---|\n");
    for (e, _) in table() {
        let tool = if e.tool.is_empty() { "—".to_string() } else { format!("`{}`", e.tool) };
        s.push_str(&format!("| {} | `{} {}` | {} | {} | {} |\n", e.ui_action, e.method, e.path, e.rule.doc(), tool, e.note));
    }
    s.push_str("| MCP transport (Streamable HTTP) | `POST /mcp` | bearer | all tools | JSON-RPC 2.0 |\n");
    s
}
