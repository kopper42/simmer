//! The settings API of the running server, for a logged-in administrator: the later settings
//! page (docs/SETUP_API.md).
//!
//! * `GET /api/settings`: every group with its values, where each value comes from (default,
//!   file, variable), whether it is fixed (a variable gives it) and whether it can be changed
//!   now. A secret is reported as set or not set, never its value.
//! * `PUT /api/settings`: change the named settings and keep the rest. The change is checked
//!   as a whole with the loader `check-config` uses, written to the config file atomically,
//!   and applied at once ([`crate::service::live`]): the next request sees it.
//! * `POST /api/settings/test/{database,store,ai,ldap}`: the Test calls of [`super::probe`];
//!   `POST /api/settings/test/oidc`: the Test button of `[mcp.oidc]` ([`crate::oidc::Validator::probe`]),
//!   with the settings in use or with the values of the form before they are saved.
//! * `GET /api/mcp/oidc/recent`: the last sign-in tokens `/mcp` checked and what became of
//!   them ([`crate::oidc::Validator::recent`]).
//!
//! The routes need a session ([`crate::access::Rule::Account`], with the CSRF token for a
//! change), and every handler asks for an administrator itself. That holds whatever the
//! access levels say: `access.admin = user` does not let an ordinary user in, and
//! `access.admin = off` does not lock the administrator out of the settings.

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode};
use axum::Json;
use serde_json::{json, Value};

use super::change::{self, ChangeBody, Phase};
use super::{probe, ApiError, Body};
use crate::config::load::Resolved;
use crate::config::Config;
use crate::features::McpMode;
use crate::ldap::LdapMethod;
use crate::routes::CurrentUser;
use crate::service::live::{Boot, Live};
use crate::service::AppService;

/// The administrator asking. An extractor, placed before the body in every handler, so that
/// nobody else gets as far as having their request body read: no session is 401, a session
/// of a user who is not an administrator is 403.
pub struct Admin(pub CurrentUser);

impl<S: Send + Sync> FromRequestParts<S> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        match parts.extensions.get::<CurrentUser>() {
            Some(u) if u.admin => Ok(Admin(u.clone())),
            Some(_) => Err(ApiError::new(StatusCode::FORBIDDEN, "forbidden", "only an administrator may see or change the settings")),
            None => Err(login_needed(false)),
        }
    }
}

/// 401 for the settings API without a session. The gate answers with it too
/// ([`crate::routes`]), so the visitor is told who must log in, not only that someone must.
/// `token_sent`: the request carried a bearer token, which the web API does not accept.
pub fn login_needed(token_sent: bool) -> ApiError {
    let token = if token_sent { " The access token is for /mcp only; the web API needs a login." } else { "" };
    ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized", format!("log in to see or change the settings, as an administrator (missing or invalid credentials).{token}"))
}

/// How this process loads its settings; missing only for a service built in code (tests).
fn boot(live: &Live) -> Result<std::sync::Arc<Boot>, ApiError> {
    live.boot().ok_or_else(|| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "this server was started without a settings source, so its settings cannot be shown or changed here"))
}

/// What the server does with its settings right now, in the words of the screens.
fn state_of(live: &Live) -> Value {
    let svc = live.current();
    let cfg = &svc.cfg;
    let sec = &cfg.security;
    let https = sec.public_origin.as_deref().is_some_and(|o| o.starts_with("https://"));
    let mut features = serde_json::Map::new();
    for f in crate::features::Feature::ALL {
        features.insert(f.key().to_string(), json!(cfg.feature(f).is_available()));
    }
    let secret = cfg.session_secret.is_some();
    json!({
        "reach": { "mode": if https { "https_proxy" } else { "http" }, "public_origin": sec.public_origin },
        "access": { "preset": cfg.access.preset.name(), "levels": cfg.access.levels() },
        "database": { "kind": if crate::db::Backend::of_url(&cfg.database_url) == crate::db::Backend::Sqlite { "sqlite" } else { "postgres" } },
        "store": { "kind": if crate::git::local_remote_path(&cfg.repo_url).is_some() { "local" } else { "git" }, "branch": cfg.repo_branch },
        "ai": { "enabled": cfg.ai.enabled, "configured": cfg.ai_configured(), "features": features },
        // `oidc`: the sign-in settings in use, with `resource` and `audience` as the server works them out
        "mcp": { "mode": cfg.mcp.mode.as_str(), "token_set": svc.mcp_tokens.is_set(), "token_fixed": svc.mcp_tokens.is_fixed(), "oidc": cfg.mcp_oidc.state_json(cfg.mcp.mode) },
        "ldap": { "method": cfg.ldap_method().name() },
        "login": { "local": secret && svc.auth.local.is_some(), "ldap": secret && svc.auth.ldap.is_on() },
    })
}

fn answer(live: &Live, boot: &Boot, resolved: &Resolved) -> Value {
    json!({
        "data_dir": resolved.data_dir.display().to_string(),
        "config_file": resolved.config_path.display().to_string(),
        "config_found": resolved.config_found,
        "groups": change::describe_groups(resolved, Phase::Running, Some(&boot.resolved), None),
        "other": change::describe_other(resolved, Phase::Running, Some(&boot.resolved)),
        // keys whose value on disk the running server does not use yet
        "restart_pending": change::restart_pending(resolved, &boot.resolved),
        "state": state_of(live),
        "generation": live.generation(),
        // presets for hosted AI models, read from the data directory on every request
        "ai_providers": crate::providers::load(&resolved.data_dir).to_json(),
    })
}

/// `GET /api/settings`.
pub async fn get_settings(State(live): State<Live>, _admin: Admin) -> Result<Json<Value>, ApiError> {
    let boot = boot(&live)?;
    let resolved = change::resolve_now(&boot.opts, &boot.env)?;
    Ok(Json(answer(&live, &boot, &resolved)))
}

/// The settings that decide whether anybody can log in, and whether an administrator can.
const LOGIN_SETTINGS: &[&str] = &["AUTH_LOCAL_ENABLED", "LDAP_URL", "LDAP_NAME_PATTERN", "LDAP_BIND_DN", "LDAP_BIND_PASSWORD"];
const ADMIN_SETTINGS: &[&str] = &["AUTH_LOCAL_ENABLED", "LDAP_URL", "LDAP_NAME_PATTERN", "LDAP_BIND_DN", "LDAP_BIND_PASSWORD", "LDAP_ADMIN_GROUP", "ADMIN_USERS"];
/// The settings that decide which addresses the server answers to.
const HOST_SETTINGS: &[&str] = &["PUBLIC_ORIGIN", "ALLOWED_HOSTS"];

/// Would these settings leave nobody able to get back to the settings? Then the change is
/// refused: the only way out would be the config file and a shell. The answer is why, and
/// the settings that decide it (by name); the ones among them that the change names are
/// what causes the lock-out.
fn lock_out(cfg: &Config, host: Option<&str>) -> Option<(String, &'static [&'static str])> {
    if !cfg.login_method_enabled() {
        return Some(("no login method would be left (local accounts off and LDAP off), so nobody could log in".into(), LOGIN_SETTINGS));
    }
    let ldap_admins = cfg.ldap_method() == LdapMethod::Search && (cfg.security.ldap_admin_group.is_some() || !cfg.security.admin_users.is_empty());
    if !cfg.auth_local_enabled && !ldap_admins {
        return Some((
            "no administrator would be left: local accounts would be off, and the LDAP settings name no administrator \
             (the advanced method with auth.ldap.admin_group or auth.admin_users)"
                .into(),
            ADMIN_SETTINGS,
        ));
    }
    if let Some(host) = host
        && cfg.security.public_origin.is_some()
        && !cfg.security.host_allowed(host)
    {
        return Some((
            format!(
                "you are reaching this server as {host}, which it would stop answering to with this public address. \
                 Open the server at the new address first, or add {host} to server.allowed_hosts"
            ),
            HOST_SETTINGS,
        ));
    }
    None
}

/// A change checked exactly as `PUT /api/settings` checks it, with nothing written: the
/// parsed change, the plan (the files it would write) and the settings the server would run
/// with ([`change::live_merge`]). Every refusal of the PUT comes from here.
fn prepare(live: &Live, boot: &Boot, body: &ChangeBody, host: Option<&str>) -> Result<(change::Change, change::Plan, Config), ApiError> {
    let change = change::parse(body, Phase::Running)?;
    let plan = change::plan(&boot.opts, &boot.env, &change)?;
    let running = live.cfg();
    let merged = change::live_merge(&running, &plan.config);
    // The loader refused an incomplete [mcp.oidc] on disk already; the running settings mix the
    // new live values with the restart-only ones the process started with, so check the mix.
    merged.mcp_oidc.validate().map_err(change::invalid)?;
    if let Some((why, deciding)) = lock_out(&merged, host) {
        // of the settings that decide it, the ones this change names
        let named: Vec<&str> = change.names().into_iter().filter(|n| deciding.contains(n)).collect();
        let e = ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "would_lock_out", format!("this change is refused: {why}"));
        return Err(change::with_settings(e, &change::keys_in_order(&named)));
    }
    Ok((change, plan, merged))
}

/// The remark for a change that leaves sign-in on and the shared token off, when the shared
/// token opened `/mcp` before it.
fn shared_token_ends(before: &AppService, after: &Config) -> Option<String> {
    let was = before.cfg.mcp.mode != McpMode::Off && before.cfg.mcp_oidc.shared_token_on() && before.mcp_tokens.is_set();
    (was && !after.mcp_oidc.shared_token_on()).then(|| {
        "The shared access token no longer opens /mcp (mcp.oidc.enabled is on and mcp.oidc.shared_token is off): \
         assistants that connect with it stop working now and must sign in with the OIDC provider"
            .to_string()
    })
}

/// `PUT /api/settings`: change the named settings (others are kept) and apply them at once.
pub async fn put_settings(State(live): State<Live>, admin: Admin, headers: HeaderMap, Body(body): Body<ChangeBody>) -> Result<Json<Value>, ApiError> {
    let who = admin.0.uid.clone();
    let boot = boot(&live)?;
    if body.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad_request", "nothing to change: send \"set\", \"unset\" or \"secrets\""));
    }
    let _one = live.lock_changes().await;
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let (change, plan, merged) = prepare(&live, &boot, &body, host)?;
    let before = live.current();
    plan.commit()?;
    let svc = live.apply(merged);
    let mut warnings = plan.warnings.clone();
    warnings.extend(shared_token_ends(&before, &svc.cfg));
    // MCP switched on with no token yet: make one, as setup does. Not while mcp.oidc.shared_token
    // switches the shared token off: assistants sign in then.
    let mut token_generated = false;
    if svc.cfg.mcp.mode != McpMode::Off && svc.cfg.mcp_oidc.shared_token_on() && !svc.mcp_tokens.is_set() && !svc.mcp_tokens.is_fixed() {
        match svc.mcp_tokens.generate(false) {
            Ok(_) => token_generated = true,
            Err(e) => tracing::warn!(error = %e, "MCP was switched on, but a token could not be generated; generate one in \"Connect an AI assistant\""),
        }
    }
    // in the order of the groups of `GET /api/settings`
    let keys = change::keys_in_order(&change.names());
    tracing::info!(target: "simmer::settings", uid = %who, changed = ?keys, generation = live.generation(), "settings changed and applied");
    let mut out = answer(&live, &boot, &plan.resolved);
    out["changed"] = json!(keys);
    out["warnings"] = json!(warnings);
    out["mcp_token_generated"] = json!(token_generated);
    Ok(Json(out))
}

/// `POST /api/settings/test/database`.
pub async fn test_database(State(live): State<Live>, _admin: Admin, Body(req): Body<probe::DatabaseTest>) -> Result<Json<Value>, ApiError> {
    let url = probe::database_url(&req, &live.cfg())?;
    Ok(Json(probe::test_database(&url).await.to_json()))
}

/// `POST /api/settings/test/store`.
pub async fn test_store(State(live): State<Live>, _admin: Admin, Body(req): Body<probe::StoreTest>) -> Result<Json<Value>, ApiError> {
    let store = probe::store_of(&req, &live.cfg())?;
    Ok(Json(probe::test_store(&store).await.to_json()))
}

/// `POST /api/settings/test/ai`.
pub async fn test_ai(State(live): State<Live>, _admin: Admin, Body(req): Body<probe::AiTest>) -> Result<Json<Value>, ApiError> {
    let target = probe::ai_target(&req, &live.cfg())?;
    Ok(Json(probe::test_ai(&target).await.to_json()))
}

/// `POST /api/settings/test/ldap`.
pub async fn test_ldap(State(live): State<Live>, _admin: Admin, Body(req): Body<probe::LdapTest>) -> Result<Json<Value>, ApiError> {
    let cfg = probe::ldap_settings(&req, &live.cfg())?;
    let name = req.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "bad_request", "name is required: the user name to try"))?;
    let dir = live.directory_for(&cfg);
    Ok(Json(probe::test_ldap(&cfg, dir.as_ref(), name, req.password.as_deref()).await.to_json()))
}

/// `POST /api/settings/test/oidc`: the Test button of `[mcp.oidc]`, also while `enabled` is
/// false. The body is a change as `PUT /api/settings` takes it: empty (`{}`), the settings in
/// use are tested; otherwise the settings the change would lead to, worked out exactly as the
/// PUT works them out (and refused as the PUT refuses them), with a validator built for the
/// purpose. Nothing is written and nothing is applied. One fetch every 10 seconds per server,
/// saved values or not ([`crate::oidc::Validator::rebuilt`] shares the wait).
pub async fn test_oidc(State(live): State<Live>, _admin: Admin, headers: HeaderMap, Body(body): Body<ChangeBody>) -> Result<Json<Value>, ApiError> {
    let svc = live.current();
    if body.is_empty() {
        return Ok(Json(svc.oidc.probe(svc.cfg.mcp.mode).await.to_json()));
    }
    let boot = boot(&live)?;
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    let (_, _, merged) = prepare(&live, &boot, &body, host)?;
    let validator = svc.oidc.rebuilt(merged.mcp_oidc.clone());
    Ok(Json(validator.probe(merged.mcp.mode).await.to_json()))
}

/// `GET /api/mcp/oidc/recent`: the last sign-in tokens `/mcp` checked (at most 8, newest
/// first), with the reason of a refusal, and whether sign-in is on. Kept in memory only; a
/// change of `[mcp.oidc]` empties it.
pub async fn oidc_recent(State(live): State<Live>, _admin: Admin) -> Json<Value> {
    let svc = live.current();
    let events: Vec<Value> = svc.oidc.recent().iter().map(|e| e.to_json()).collect();
    Json(json!({ "enabled": svc.cfg.mcp_oidc.enabled, "events": events }))
}
