//! The settings API of the running server, for a logged-in administrator: the later settings
//! page (docs/SETUP_API.md).
//!
//! * `GET /api/settings`: every group with its values, where each value comes from (default,
//!   file, variable), whether it is fixed (a variable gives it) and whether it can be changed
//!   now. A secret is reported as set or not set, never its value.
//! * `PUT /api/settings`: change the named settings and keep the rest. The change is checked
//!   as a whole with the loader `check-config` uses, written to the config file atomically,
//!   and applied at once ([`crate::service::live`]): the next request sees it.
//! * `POST /api/settings/test/{database,store,ai,ldap}`: the Test calls of [`super::probe`].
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
        "mcp": { "mode": cfg.mcp.mode.as_str(), "token_set": svc.mcp_tokens.is_set(), "token_fixed": svc.mcp_tokens.is_fixed() },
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

/// `PUT /api/settings`: change the named settings (others are kept) and apply them at once.
pub async fn put_settings(State(live): State<Live>, admin: Admin, headers: HeaderMap, Body(body): Body<ChangeBody>) -> Result<Json<Value>, ApiError> {
    let who = admin.0.uid.clone();
    let boot = boot(&live)?;
    if body.is_empty() {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "bad_request", "nothing to change: send \"set\", \"unset\" or \"secrets\""));
    }
    let _one = live.lock_changes().await;
    let change = change::parse(&body, Phase::Running)?;
    let plan = change::plan(&boot.opts, &boot.env, &change)?;
    let running = live.cfg();
    let merged = change::live_merge(&running, &plan.config);
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    if let Some((why, deciding)) = lock_out(&merged, host) {
        // of the settings that decide it, the ones this change names
        let named: Vec<&str> = change.names().into_iter().filter(|n| deciding.contains(n)).collect();
        let e = ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "would_lock_out", format!("this change is refused: {why}"));
        return Err(change::with_settings(e, &change::keys_in_order(&named)));
    }
    plan.commit()?;
    let svc = live.apply(merged);
    // MCP switched on with no token yet: make one, as setup does
    let mut token_generated = false;
    if svc.cfg.mcp.mode != McpMode::Off && !svc.mcp_tokens.is_set() && !svc.mcp_tokens.is_fixed() {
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
    out["warnings"] = json!(plan.warnings);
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
