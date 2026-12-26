//! One change of the settings, from a request to the config file: the part the setup screen
//! and the settings page share (docs/SETUP_API.md).
//!
//! A request names settings by their key in the config file (`access.preset`,
//! `ai.base_url`; the keys of docs/SETTINGS.md). The steps are always the same:
//!
//! 1. [`parse`]: every key must be a setting this caller may change now, every value of the
//!    right kind. A secret travels in its own part of the request.
//! 2. [`plan`]: a setting that an environment variable gives is fixed and refused. The new
//!    config file is rendered and loaded exactly as `simmer check-config` and a start would
//!    load it (same loader, same environment), with nothing written yet.
//! 3. [`Plan::commit`]: the secrets go to `<data directory>/secrets/` (mode 600), then the
//!    config file is written atomically. The [`Undo`] it returns puts everything back.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::ApiError;
use crate::config::load::{self, Candidate, FileValues, Options, Resolved, Source};
use crate::config::settings::{self, Kind, Setting, SETTINGS};
use crate::config::{write, Config};

/// When a change of a setting takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applies {
    /// At once: the next request sees it.
    Live,
    /// After a restart. Such a setting is changed in the config file, by hand.
    Restart,
    /// Chosen at setup; afterwards it is shown and cannot be changed here.
    Locked,
}

impl Applies {
    pub fn name(self) -> &'static str {
        match self {
            Applies::Live => "live",
            Applies::Restart => "restart",
            Applies::Locked => "locked",
        }
    }
}

/// A group of settings, as the screens show them.
#[derive(Debug, Clone, Copy)]
pub struct GroupDef {
    pub name: &'static str,
    pub title: &'static str,
    pub applies: Applies,
    /// Setting names (the variable name without the prefix).
    pub settings: &'static [&'static str],
}

/// The groups of the setup screen and the settings page. A setting that is in none of them
/// is changed in the config file by hand and needs a restart.
pub const GROUPS: &[GroupDef] = &[
    GroupDef {
        name: "reach",
        title: "How this server is reached",
        applies: Applies::Live,
        settings: &["PUBLIC_ORIGIN", "COOKIE_SECURE", "TRUSTED_PROXIES", "REQUIRE_HTTPS_LOGIN", "ALLOWED_HOSTS", "FRAME_ORIGINS"],
    },
    GroupDef {
        name: "access",
        title: "Who may do what",
        applies: Applies::Live,
        settings: &[
            "ACCESS_PRESET",
            "ACCESS_READ",
            "ACCESS_ADD",
            "ACCESS_MODIFY",
            "ACCESS_REMOVE",
            "ACCESS_NOTE",
            "ACCESS_AI",
            "ACCESS_ADMIN",
            "ACCESS_SHOPPING_READ",
            "ACCESS_SHOPPING_WRITE",
            "ACCESS_MEAL_PLAN_READ",
            "ACCESS_MEAL_PLAN_WRITE",
        ],
    },
    GroupDef { name: "database", title: "Database", applies: Applies::Locked, settings: &["DATABASE_URL"] },
    GroupDef {
        name: "store",
        title: "Recipe store",
        applies: Applies::Locked,
        settings: &["REPO_URL", "REPO_BRANCH", "GIT_SSH_KEY", "GIT_KNOWN_HOSTS", "RECIPES_SUBDIR", "GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL"],
    },
    GroupDef {
        name: "ai",
        title: "AI features",
        applies: Applies::Live,
        settings: &[
            "AI_ENABLED",
            "LLM_BASE_URL",
            "LLM_BASE_URL_FALLBACK",
            "LLM_MODEL",
            "LLM_VISION_MODEL",
            "LLM_API_KEY",
            "LLM_DRAFT_REASONING",
            "AI_FEATURE_ASK",
            "AI_FEATURE_SMART_SCALE",
            "AI_FEATURE_DRAFTS",
            "AI_FEATURE_PICTURE_GEN",
            "AI_FEATURE_SHOPPING",
            "AI_FEATURE_PLAN_SUGGEST",
            "IMAGE_GEN_BASE_URL",
            "IMAGE_GEN_MODEL",
            "IMAGE_GEN_API_KEY",
        ],
    },
    GroupDef { name: "mcp", title: "MCP (AI assistants)", applies: Applies::Live, settings: &["MCP_MODE", "MCP_ALLOWED_ORIGINS"] },
    // the rest of [mcp.oidc] is read at start only (`OidcSettings::live_merge`)
    GroupDef {
        name: "mcp_oidc",
        title: "Sign in with an OIDC provider",
        applies: Applies::Live,
        settings: &[
            "MCP_OIDC_ENABLED",
            "MCP_OIDC_PROVIDER",
            "MCP_OIDC_ISSUER",
            "MCP_OIDC_RESOURCE",
            "MCP_OIDC_SCOPE_READ",
            "MCP_OIDC_SCOPE_WRITE",
            "MCP_OIDC_SCOPES_ADVERTISED",
            "MCP_OIDC_GROUPS_CLAIM",
            "MCP_OIDC_GROUP_READ",
            "MCP_OIDC_GROUP_WRITE",
            "MCP_OIDC_USERNAME_CLAIM",
            "MCP_OIDC_SHARED_TOKEN",
            "MCP_OIDC_AUDIENCE",
            "MCP_OIDC_REQUIRE_AT_JWT",
            "MCP_OIDC_TLS_CA",
        ],
    },
    GroupDef {
        name: "ldap",
        title: "LDAP directory",
        applies: Applies::Live,
        settings: &[
            "LDAP_URL",
            "LDAP_NAME_PATTERN",
            "LDAP_BIND_DN",
            "LDAP_BIND_PASSWORD",
            "LDAP_USER_BASE",
            "LDAP_USER_FILTER",
            "LDAP_ALLOWED_GROUP",
            "LDAP_ALLOWED_USERS",
            "LDAP_ADMIN_GROUP",
            "ADMIN_USERS",
            "LDAP_TLS_CA",
            "AUTHZ_RECHECK_SECS",
        ],
    },
    GroupDef { name: "local_accounts", title: "Local accounts", applies: Applies::Live, settings: &["AUTH_LOCAL_ENABLED"] },
    GroupDef { name: "video_tools", title: "Video import tools", applies: Applies::Live, settings: &["DRAFT_VIDEO_YTDLP_CHECK"] },
    GroupDef {
        name: "shopping",
        title: "Shopping lists",
        applies: Applies::Live,
        settings: &[
            "SHOPPING_ENABLED",
            "SHOPPING_UNIT_HINT",
            "SHOPPING_OFFLINE",
            "SHOPPING_DESTINATION_TYPE",
            "SHOPPING_DESTINATION_URL",
            "SHOPPING_DESTINATION_USER",
            "SHOPPING_DESTINATION_SECRET",
            "SHOPPING_DESTINATION_DIRECTION",
            "SHOPPING_DESTINATION_POLL_INTERVAL_SECS",
            "SHOPPING_DESTINATION_AISLE_IN_TITLE",
            "SHOPPING_DESTINATION_RECIPES_IN_DESCRIPTION",
            "SHOPPING_DESTINATION_KEEP_TICKED_FOR_A_DAY",
            "SHOPPING_DESTINATION_NEW_LISTS",
            "SHOPPING_DESTINATION_TLS_CA",
        ],
    },
    GroupDef { name: "meal_plan", title: "Meal plan", applies: Applies::Live, settings: &["MEAL_PLAN_ENABLED", "MEAL_PLAN_WEEK_START", "MEAL_PLAN_HOME_TODAY", "MEAL_PLAN_FEED_ENABLED", "MEAL_PLAN_FEED_PAST_DAYS"] },
];

/// The group a setting is in, if any.
pub fn group_of(name: &str) -> Option<&'static GroupDef> {
    GROUPS.iter().find(|g| g.settings.contains(&name))
}

/// When a change of this setting takes effect.
pub fn applies(name: &str) -> Applies {
    group_of(name).map(|g| g.applies).unwrap_or(Applies::Restart)
}

/// Who is changing the settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The setup screen: every group, the locked ones included.
    Setup,
    /// A logged-in administrator on the running server: the live groups only.
    Running,
}

/// The settings part of a request body.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeBody {
    /// `key -> value`: a string, a number, true/false or a list of strings, by the setting's
    /// kind. `null` is the same as naming the key in `unset`.
    #[serde(default)]
    pub set: Map<String, Value>,
    /// Keys to take out of the config file, so the default applies again.
    #[serde(default)]
    pub unset: Vec<String>,
    /// `key -> secret`. `null` removes the secret.
    #[serde(default)]
    pub secrets: Map<String, Value>,
}

impl ChangeBody {
    pub fn is_empty(&self) -> bool {
        self.set.is_empty() && self.unset.is_empty() && self.secrets.is_empty()
    }
}

/// A parsed change, by setting name.
#[derive(Debug, Clone, Default)]
pub struct Change {
    pub set: BTreeMap<&'static str, String>,
    pub unset: BTreeSet<&'static str>,
    pub secrets: BTreeMap<&'static str, Option<String>>,
}

impl Change {
    /// Every setting the change touches.
    pub fn names(&self) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = self.set.keys().chain(self.unset.iter()).chain(self.secrets.keys()).copied().collect();
        v.sort();
        v.dedup();
        v
    }

    /// Set a value unless the change already says something about the setting.
    pub fn set_default(&mut self, name: &'static str, text: &str) {
        if !self.set.contains_key(name) && !self.unset.contains(name) {
            self.set.insert(name, text.to_string());
        }
    }
}

/// A JSON value as the text form of a setting (what a variable would hold).
pub fn to_text(s: &Setting, v: &Value) -> Result<String, String> {
    let strings = |sep: &str, forbidden: &[char]| -> Result<String, String> {
        let Value::Array(items) = v else { return Err("must be a list of strings".into()) };
        let mut out = vec![];
        for item in items {
            let Some(item) = item.as_str() else { return Err("must be a list of strings".into()) };
            let item = item.trim();
            if item.is_empty() || item.contains(forbidden) {
                return Err(format!("has the entry {item:?}, which is empty or contains a separator character"));
            }
            out.push(item.to_string());
        }
        Ok(out.join(sep))
    };
    match (s.kind, v) {
        (Kind::Text | Kind::Path, Value::String(x)) if x.contains(['\n', '\r', '\0']) => Err("must be one line of text".into()),
        (Kind::Text | Kind::Path, Value::String(x)) => Ok(x.trim().to_string()),
        (Kind::Text | Kind::Path, _) => Err("must be text".into()),
        (Kind::Int, Value::Number(n)) => n.as_u64().map(|n| n.to_string()).ok_or_else(|| "must be a whole number, zero or more".to_string()),
        (Kind::Int, _) => Err("must be a whole number".into()),
        (Kind::Bool, Value::Bool(b)) => Ok(b.to_string()),
        (Kind::Bool, _) => Err("must be true or false".into()),
        (Kind::List, _) => strings(",", &[',', ' ', '\n']),
        (Kind::PathList, _) => strings(":", &[':']),
    }
}

/// The text form of a setting as JSON of its kind.
pub fn to_json(s: &Setting, text: &str) -> Value {
    match s.kind {
        Kind::Text | Kind::Path => json!(text),
        Kind::Int => text.trim().parse::<u64>().map(|n| json!(n)).unwrap_or_else(|_| json!(text)),
        Kind::Bool => match text.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => json!(true),
            "0" | "false" | "no" | "off" => json!(false),
            _ => json!(text),
        },
        Kind::List => json!(text.split([',', ' ', '\n']).map(str::trim).filter(|x| !x.is_empty()).collect::<Vec<_>>()),
        Kind::PathList => json!(text.split(':').filter(|x| !x.is_empty()).collect::<Vec<_>>()),
    }
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Text => "text",
        Kind::Path => "path",
        Kind::Int => "number",
        Kind::Bool => "boolean",
        Kind::List => "list",
        Kind::PathList => "path_list",
    }
}

fn unknown_setting(key: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "unknown_setting", format!("{key:?} is not a setting (the keys are those of the config file, docs/SETTINGS.md)")).with("setting", json!(key))
}

/// May this caller change the setting now?
fn editable(s: &Setting, phase: Phase) -> Result<(), ApiError> {
    let refuse = |code: &'static str, message: String| Err(ApiError::new(StatusCode::CONFLICT, code, message).with("setting", json!(s.key)));
    match (applies(s.name), phase) {
        (Applies::Live, _) | (Applies::Locked, Phase::Setup) => Ok(()),
        (Applies::Locked, Phase::Running) => refuse(
            "setting_locked",
            format!("{} is chosen at setup and cannot be changed here. To change it, edit the config file and restart (docs/SETUP_API.md, \"Changing the database or the recipe store\")", s.key),
        ),
        (Applies::Restart, _) => refuse("setting_not_editable", format!("{} is not changed here: set it in the config file and restart the server", s.key)),
    }
}

/// Check a request and turn it into a [`Change`].
pub fn parse(body: &ChangeBody, phase: Phase) -> Result<Change, ApiError> {
    let mut c = Change::default();
    let find = |key: &str| settings::by_key(key).ok_or_else(|| unknown_setting(key));
    let bad = |s: &Setting, why: String| ApiError::new(StatusCode::BAD_REQUEST, "invalid_value", format!("{} {why}", s.key)).with("setting", json!(s.key));
    for (key, v) in &body.set {
        let s = find(key)?;
        if s.secret {
            return Err(bad(s, "is a secret: send it in \"secrets\", not in \"set\"".into()));
        }
        editable(s, phase)?;
        if v.is_null() {
            c.unset.insert(s.name);
            continue;
        }
        let text = to_text(s, v).map_err(|why| bad(s, why))?;
        if text.is_empty() {
            c.unset.insert(s.name);
        } else {
            c.set.insert(s.name, text);
        }
    }
    for key in &body.unset {
        let s = find(key)?;
        editable(s, phase)?;
        if c.set.contains_key(s.name) {
            return Err(bad(s, "is in both \"set\" and \"unset\"".into()));
        }
        if s.secret {
            c.secrets.insert(s.name, None);
        } else {
            c.unset.insert(s.name);
        }
    }
    for (key, v) in &body.secrets {
        let s = find(key)?;
        if !s.secret {
            return Err(bad(s, "is not a secret: send it in \"set\"".into()));
        }
        editable(s, phase)?;
        match v {
            Value::Null => {
                c.secrets.insert(s.name, None);
            }
            Value::String(x) if x.trim().is_empty() => {
                c.secrets.insert(s.name, None);
            }
            Value::String(x) if x.contains(['\n', '\r', '\0']) => return Err(bad(s, "must be one line of text".into())),
            Value::String(x) => {
                c.secrets.insert(s.name, Some(x.trim().to_string()));
            }
            _ => return Err(bad(s, "must be text, or null to remove it".into())),
        }
    }
    Ok(c)
}

/// Is the setting given by a flag or a variable, and so not changeable from a screen?
pub fn fixed_by(source: &Source) -> Option<String> {
    match source {
        Source::Env(v) | Source::OldEnv(v) => Some(v.clone()),
        Source::Flag(f) => Some(f.to_string()),
        Source::Default | Source::File(_) => None,
    }
}

/// `default`, `file` or `variable` (a command-line flag counts as a variable: it is fixed
/// from outside in the same way).
pub fn source_name(source: &Source) -> &'static str {
    match source {
        Source::Default => "default",
        Source::File(_) => "file",
        Source::Env(_) | Source::OldEnv(_) | Source::Flag(_) => "variable",
    }
}

/// A change that is checked and ready to be written.
pub struct Plan {
    /// The new config file.
    pub text: String,
    pub config_path: PathBuf,
    /// Secrets to write: (setting key, file, value).
    secrets: Vec<(&'static str, PathBuf, String)>,
    /// Secret files of the server's own that are no longer named.
    remove: Vec<PathBuf>,
    /// The settings as they will load.
    pub resolved: Resolved,
    pub config: Config,
    /// Remarks for the screen ([`notes`]).
    pub warnings: Vec<String>,
}

/// What [`Plan::commit`] changed on disk, to put it back.
pub struct Undo {
    config_path: PathBuf,
    config_before: Option<Vec<u8>>,
    secrets_before: Vec<(PathBuf, Option<Vec<u8>>)>,
    secrets_dir: PathBuf,
    secrets_dir_existed: bool,
}

impl Undo {
    /// Put the config file and the secret files back as they were before the commit.
    pub fn undo(self) {
        match &self.config_before {
            Some(bytes) => {
                if let Err(e) = write::write_config(&self.config_path, &String::from_utf8_lossy(bytes)) {
                    tracing::error!(file = %self.config_path.display(), error = %e, "cannot put the config file back");
                }
            }
            None => {
                let _ = std::fs::remove_file(&self.config_path);
            }
        }
        for (path, before) in &self.secrets_before {
            match before {
                Some(bytes) => {
                    let text = String::from_utf8_lossy(bytes);
                    if let Err(e) = write::write_secret(path, text.trim_end_matches(['\n', '\r'])) {
                        tracing::error!(file = %path.display(), error = %e, "cannot put a secret file back");
                    }
                }
                None => {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        if !self.secrets_dir_existed {
            // only when nothing else was put into it meanwhile
            let _ = std::fs::remove_dir(&self.secrets_dir);
        }
    }
}

/// The keys of these setting names, in the order the screens show them (the groups of
/// [`GROUPS`], then the settings that are in no group in the order of docs/SETTINGS.md).
pub fn keys_in_order(names: &[&str]) -> Vec<&'static str> {
    let grouped = GROUPS.iter().flat_map(|g| g.settings.iter().copied());
    let rest = SETTINGS.iter().map(|s| s.name).filter(|n| group_of(n).is_none());
    grouped.chain(rest).filter(|n| names.contains(n)).filter_map(|n| settings::by_name(n)).map(|s| s.key).filter(|k| !k.is_empty()).collect()
}

/// Say which settings an error is about: `setting` when it is one, `settings` (a list) when
/// there are several, nothing when none is known.
pub fn with_settings(e: ApiError, keys: &[&str]) -> ApiError {
    match keys {
        [] => e,
        [one] => e.with("setting", json!(one)),
        many => e.with("settings", json!(many)),
    }
}

/// A sentence of the loader with every setting named by its key, as the API names settings,
/// and the keys it names in the order they appear. The loader speaks to whoever starts the
/// server and names a setting as a variable does (`PUBLIC_ORIGIN`, `ACCESS_ADD="x"`); a
/// screen knows the same setting as `server.public_origin`. A name that is no setting is
/// left as it is.
pub fn by_key(message: &str) -> (String, Vec<&'static str>) {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
    let mut out = String::with_capacity(message.len() + 16);
    let mut keys: Vec<&'static str> = vec![];
    let mut rest = message;
    while !rest.is_empty() {
        let Some(start) = rest.find(word) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c| !word(c)).unwrap_or(rest.len());
        let (run, after) = rest.split_at(end);
        // a full stop at the end of a sentence is not part of a name
        let token = run.trim_end_matches('.');
        let tail = &run[token.len()..];
        let variable = token.len() > 2 && token.starts_with(|c: char| c.is_ascii_uppercase()) && token.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        let found = if variable {
            let name = token.strip_prefix(settings::ENV_PREFIX).unwrap_or(token);
            let exact = settings::by_name(name).map(|s| (s, ""));
            exact.or_else(|| name.strip_suffix("_FILE").and_then(settings::by_name).filter(|s| s.secret).map(|s| (s, "_file")))
        } else {
            settings::by_key(token).map(|s| (s, ""))
        };
        match found.filter(|(s, _)| !s.key.is_empty()) {
            Some((s, suffix)) => {
                out.push_str(s.key);
                out.push_str(suffix);
                out.push_str(tail);
                if !keys.contains(&s.key) {
                    keys.push(s.key);
                }
                // NAME=value reads as `key = value`
                if variable && tail.is_empty() && after.starts_with('=') && !after.starts_with("==") {
                    out.push_str(" = ");
                    rest = &after[1..];
                    continue;
                }
            }
            None => out.push_str(run),
        }
        rest = after;
    }
    (out, keys)
}

/// 422 `invalid_settings` from the loader's refusal, with the settings named by key.
pub fn invalid(e: impl std::fmt::Display) -> ApiError {
    let (why, keys) = by_key(&e.to_string());
    with_settings(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "invalid_settings", format!("these settings are not valid: {why}")), &keys)
}

/// The remarks about a set of settings for the setup screen and the settings page: things
/// that are allowed and worth a second look, in plain words, each naming its settings by
/// key. They are about the same things as the warnings `simmer check-config` prints, which
/// are worded for whoever starts the server and name the variables. `named` are the settings
/// of the request that led to these settings (by name).
pub fn notes(cfg: &Config, resolved: &Resolved, named: &[&str]) -> Vec<String> {
    use crate::access::{Group, Level};
    use crate::ldap::LdapMethod;
    // an old variable name in use, or a variable that is no setting: these are about variables
    let mut w = resolved.warnings.clone();
    let sec = &cfg.security;
    let https = sec.public_origin.as_deref().is_some_and(|o| o.starts_with("https://"));

    // how the server is reached
    if !sec.require_https_login {
        w.push(
            "Passwords are accepted over plain HTTP (server.require_https_login is off): on a network you do not trust, others could read them. \
             When the server is behind an HTTPS proxy, switch server.require_https_login on"
                .to_string(),
        );
    }
    if https && !sec.cookie_secure {
        w.push("server.public_origin is an https:// address, but server.cookie_secure is off: the browser may send the login cookie over plain HTTP too. Switch server.cookie_secure on".to_string());
    }
    if sec.public_origin.is_none() {
        w.push(
            "The server does not know its own address (server.public_origin is not set), so it cannot check that a change comes from its own pages \
             and not from a page of another web site. People who are logged in are still protected by the token of their login"
                .to_string(),
        );
    }

    // who may do what
    let access = &cfg.access;
    let key_of = |g: &Group| format!("access.{}", g.name());
    let keys_of = |v: &[Group]| v.iter().map(key_of).collect::<Vec<_>>().join(", ");
    let open = access.open_editing();
    if !open.is_empty() {
        w.push(format!(
            "People who are not logged in may change {} ({} = anyone). The server refuses such changes when they come from another web site, \
             and takes at most {} of them per {} seconds from one address",
            crate::access::what_changes(&open),
            keys_of(&open),
            access.open_write_limit,
            access.open_write_window_secs
        ));
        if sec.public_origin.is_none() {
            w.push(
                "Changes without a login are open while server.public_origin is not set: a page of another web site that points a host name of its own \
                 at this server could then make changes. Set server.public_origin to the address people use"
                    .to_string(),
            );
        }
    }
    if access.level(Group::Ai) == Level::Anyone {
        w.push("People who are not logged in may use the AI model (access.ai = anyone)".to_string());
    }
    if access.level(Group::ShoppingRead) == Level::Anyone {
        w.push("People who are not logged in may see the shopping lists (access.shopping_read = anyone)".to_string());
    }
    if access.level(Group::MealPlanRead) == Level::Anyone {
        w.push("People who are not logged in may see the meal plan (access.meal_plan_read = anyone)".to_string());
    }
    let rank = |l: Level| match l {
        Level::Off => 0,
        Level::Admin => 1,
        Level::User => 2,
        Level::Anyone => 3,
    };
    let read = access.level(Group::Read);
    // the shopping lists and the meal plan are not recipes: being open to more people than
    // reading is no contradiction
    let wider: Vec<Group> = Group::ALL.into_iter().filter(|g| *g != Group::Read && !g.shopping() && rank(access.level(*g)) > rank(read)).collect();
    if !wider.is_empty() {
        w.push(format!("{} is open to more people than reading (access.read = {}): they can change what they cannot see", keys_of(&wider), read.name()));
    }

    // AI: switched on and not able to work. Said when the settings name AI (on is the
    // default, so a server that never had AI set up is not told about it at every save):
    // the request at hand names an AI setting, or one is in the file or given by a variable.
    let ai = group_of("AI_ENABLED").map(|g| g.settings).unwrap_or_default();
    let ai_named = ai.iter().any(|n| named.contains(n) || resolved.entry(n).is_some_and(|e| e.source != Source::Default));
    let (endpoint, model) = (!cfg.llm_base_url.trim().is_empty(), !cfg.llm_model.trim().is_empty());
    if cfg.ai.enabled && !cfg.ai_configured() && ai_named {
        let missing = match (endpoint, model) {
            (false, false) => "ai.base_url and ai.model are not set",
            (false, true) => "ai.base_url is not set",
            _ => "ai.model is not set",
        };
        w.push(format!("AI is switched on (ai.enabled), but {missing}: the AI features stay off until the endpoint and the model are filled in"));
    }
    if cfg.drafts.url_allow_private {
        w.push("drafts.url_allow_private is on: a recipe draft made from a web address may fetch pages from this server's own network".to_string());
    }

    // login
    let pattern = !cfg.ldap_name_pattern.is_empty();
    match cfg.ldap_method() {
        LdapMethod::Search if pattern => {
            w.push("Both the service account (auth.ldap.bind_password) and auth.ldap.name_pattern are set: the advanced method is used and the name pattern is ignored".to_string())
        }
        LdapMethod::Direct(_) => {
            let mut ignored = vec![];
            if sec.ldap_allowed_group.is_some() {
                ignored.push("auth.ldap.allowed_group");
            }
            if !sec.ldap_allowed_users.is_empty() {
                ignored.push("auth.ldap.allowed_users");
            }
            if sec.ldap_admin_group.is_some() {
                ignored.push("auth.ldap.admin_group");
            }
            if !sec.admin_users.is_empty() {
                ignored.push("auth.admin_users");
            }
            if !ignored.is_empty() {
                w.push(format!(
                    "LDAP uses the simple method (auth.ldap.name_pattern), so {} {} ignored: everyone the directory accepts is a user, and nobody from the directory \
                     is an administrator. These settings need the service account (auth.ldap.bind_dn, auth.ldap.bind_password)",
                    ignored.join(", "),
                    if ignored.len() == 1 { "is" } else { "are" }
                ));
            }
        }
        LdapMethod::Off if !cfg.ldap_url.is_empty() => w.push(
            "LDAP login is off: auth.ldap.url is set, but neither auth.ldap.name_pattern (the simple method) nor the service account's auth.ldap.bind_password \
             (the advanced method) is. Fill in one of the two, or remove auth.ldap.url"
                .to_string(),
        ),
        _ => {}
    }
    if !cfg.login_method_enabled() {
        w.push("Nobody can log in: local accounts are off (auth.local.enabled) and LDAP is off".to_string());
    }
    w
}

/// The settings as they load now, for a caller that only reads them.
pub fn resolve_now(opts: &Options, env: &HashMap<String, String>) -> Result<Resolved, ApiError> {
    load::resolve(opts, env).map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "config_unreadable",
            format!("the settings on disk cannot be read, so nothing was changed. Fix the config file by hand (`simmer check-config` shows the problem): {e}"),
        )
    })
}

/// Check `change` against the settings on disk and the environment, and prepare the files.
/// Nothing is written.
pub fn plan(opts: &Options, env: &HashMap<String, String>, change: &Change) -> Result<Plan, ApiError> {
    let now = resolve_now(opts, env)?;
    for name in change.names() {
        let entry = now.entry(name).expect("every setting has an entry");
        if let Some(by) = fixed_by(&entry.source) {
            let key = entry.setting.key;
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "setting_fixed",
                format!("{key} is set by {} and cannot be changed here; change it where the server is started, or remove it there to manage it here", entry.source),
            )
            .with("setting", json!(key))
            .with("variable", json!(by)));
        }
    }
    let mut values: FileValues = load::read_file(&now.config_path).map_err(invalid)?.unwrap_or_default();
    let data_dir = now.data_dir.clone();
    let own_secrets = write::secrets_dir(&data_dir);
    for (name, text) in &change.set {
        values.values.insert(name, text.clone());
    }
    for name in &change.unset {
        values.values.remove(name);
    }
    let mut overrides: HashMap<&'static str, String> = HashMap::new();
    let mut secrets = vec![];
    let mut remove = vec![];
    for (name, value) in &change.secrets {
        let s = settings::by_name(name).expect("a setting");
        let own = write::secret_path(&data_dir, s);
        match value {
            Some(v) => {
                values.secret_files.insert(name, own.clone());
                overrides.insert(name, v.clone());
                secrets.push((s.key, own, v.clone()));
            }
            None => {
                // a file elsewhere is the operator's; only the server's own is removed
                if let Some(old) = values.secret_files.remove(name)
                    && old.starts_with(&own_secrets)
                {
                    remove.push(old);
                }
            }
        }
    }
    let text = write::render(&values, &data_dir);
    let candidate = Candidate { text: &text, secrets: &overrides };
    let resolved = load::resolve_candidate(opts, env, &candidate).map_err(invalid)?;
    let (config, _) = Config::from_resolved(&resolved).map_err(invalid)?;
    let warnings = notes(&config, &resolved, &change.names());
    Ok(Plan { text, config_path: now.config_path, secrets, remove, resolved, config, warnings })
}

impl Plan {
    /// Write the secrets, then the config file. On a failure everything written so far is
    /// put back and the error says which file could not be written.
    pub fn commit(&self) -> Result<Undo, ApiError> {
        let failed = |what: &str, path: &Path, e: std::io::Error| {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "write_failed", format!("cannot write {what} {}: {e}. Nothing was changed", path.display()))
        };
        let secrets_dir = write::secrets_dir(&self.resolved.data_dir);
        let mut undo = Undo {
            config_path: self.config_path.clone(),
            config_before: std::fs::read(&self.config_path).ok(),
            secrets_before: vec![],
            secrets_dir_existed: secrets_dir.exists(),
            secrets_dir,
        };
        for (_, path, value) in &self.secrets {
            undo.secrets_before.push((path.clone(), std::fs::read(path).ok()));
            if let Err(e) = write::write_secret(path, value) {
                let err = failed("the secret file", path, e);
                undo.undo();
                return Err(err);
            }
        }
        if let Err(e) = write::write_config(&self.config_path, &self.text) {
            let err = failed("the config file", &self.config_path, e);
            undo.undo();
            return Err(err);
        }
        for path in &self.remove {
            undo.secrets_before.push((path.clone(), std::fs::read(path).ok()));
            let _ = std::fs::remove_file(path);
        }
        Ok(undo)
    }
}

// ----- describing the settings to a screen ------------------------------------------------------

/// One setting for a screen. A secret never carries its value, only whether it is set.
pub fn describe_field(resolved: &Resolved, s: &'static Setting, phase: Phase, boot: Option<&Resolved>) -> Value {
    let entry = resolved.entry(s.name).expect("every setting has an entry");
    let fixed = fixed_by(&entry.source);
    let how = applies(s.name);
    let editable = fixed.is_none() && (how == Applies::Live || (how == Applies::Locked && phase == Phase::Setup));
    let value = match (&entry.value, s.secret) {
        (Some(v), false) => to_json(s, v),
        _ => Value::Null,
    };
    let mut f = json!({
        "key": s.key,
        "kind": kind_name(s.kind),
        "secret": s.secret,
        "set": entry.value.as_deref().is_some_and(|v| !v.trim().is_empty()),
        "value": value,
        "source": source_name(&entry.source),
        "fixed": fixed.is_some(),
        "variable": fixed,
        "editable": editable,
        "applies": how.name(),
        "help": s.help,
    });
    // a value in the file that the running server does not use yet
    if let Some(boot) = boot
        && how != Applies::Live
    {
        f["restart_pending"] = json!(boot.get(s.name) != resolved.get(s.name));
    }
    f
}

/// Every group with its settings, for `GET /api/setup/state` and `GET /api/settings`.
/// `defaults` (setup only) are the settings finishing writes when the request does not name
/// them: such a setting is shown with that value, so the state says what a finish with
/// nothing chosen leads to.
pub fn describe_groups(resolved: &Resolved, phase: Phase, boot: Option<&Resolved>, defaults: Option<&Change>) -> Value {
    let mut groups = Map::new();
    for g in GROUPS {
        let mut fields = Map::new();
        for name in g.settings {
            let s = settings::by_name(name).expect("a group names settings");
            let mut f = describe_field(resolved, s, phase, boot);
            if let Some(text) = defaults.and_then(|d| d.set.get(s.name)) {
                f["value"] = to_json(s, text);
                f["set"] = json!(!text.trim().is_empty());
            }
            fields.insert(s.key.to_string(), f);
        }
        let applies = if g.applies == Applies::Locked && phase == Phase::Setup { "setup" } else { g.applies.name() };
        groups.insert(g.name.to_string(), json!({ "title": g.title, "applies": applies, "fields": fields }));
    }
    Value::Object(groups)
}

/// The settings that are in no group: shown, changed in the config file by hand. A secret
/// that is given by file only (the administrator's first password) is not among them: it is
/// of use to a start alone, and no screen has anything to say about it.
pub fn describe_other(resolved: &Resolved, phase: Phase, boot: Option<&Resolved>) -> Value {
    let mut fields = Map::new();
    for s in SETTINGS.iter().filter(|s| !s.key.is_empty() && !s.file_only && group_of(s.name).is_none()) {
        fields.insert(s.key.to_string(), describe_field(resolved, s, phase, boot));
    }
    Value::Object(fields)
}

/// The keys whose value in the settings on disk differs from what the process started with
/// and that need a restart to apply.
pub fn restart_pending(resolved: &Resolved, boot: &Resolved) -> Vec<&'static str> {
    SETTINGS.iter().filter(|s| !s.key.is_empty() && applies(s.name) != Applies::Live && boot.get(s.name) != resolved.get(s.name)).map(|s| s.key).collect()
}

/// The running settings with the live part of `new` in them. Everything that needs a
/// restart keeps the value the process started with, so the settings a request sees always
/// describe what the process really does.
pub fn live_merge(running: &Config, new: &Config) -> Config {
    let mut c = running.clone();
    // access (the open-editing limit is not a live setting)
    c.access = new.access.clone();
    c.access.open_write_limit = running.access.open_write_limit;
    c.access.open_write_window_secs = running.access.open_write_window_secs;
    // AI
    c.ai = new.ai.clone();
    c.llm_base_url = new.llm_base_url.clone();
    c.llm_base_url_fallback = new.llm_base_url_fallback.clone();
    c.llm_model = new.llm_model.clone();
    c.llm_vision_model = new.llm_vision_model.clone();
    c.llm_api_key = new.llm_api_key.clone();
    c.llm_draft_reasoning = new.llm_draft_reasoning;
    c.image_gen.base_url = new.image_gen.base_url.clone();
    c.image_gen.model = new.image_gen.model.clone();
    c.image_gen.api_key = new.image_gen.api_key.clone();
    // MCP, and the live part of sign-in with an OIDC provider (the service builds a new validator)
    c.mcp = new.mcp.clone();
    c.mcp_oidc = running.mcp_oidc.live_merge(&new.mcp_oidc);
    // login
    c.ldap_url = new.ldap_url.clone();
    c.ldap_name_pattern = new.ldap_name_pattern.clone();
    c.ldap_bind_dn = new.ldap_bind_dn.clone();
    c.ldap_bind_password = new.ldap_bind_password.clone();
    c.ldap_user_base = new.ldap_user_base.clone();
    c.ldap_user_filter = new.ldap_user_filter.clone();
    c.ldap_tls_ca = new.ldap_tls_ca.clone();
    c.auth_local_enabled = new.auth_local_enabled;
    c.security.ldap_allowed_group = new.security.ldap_allowed_group.clone();
    c.security.ldap_allowed_users = new.security.ldap_allowed_users.clone();
    c.security.ldap_admin_group = new.security.ldap_admin_group.clone();
    c.security.admin_users = new.security.admin_users.clone();
    c.security.authz_recheck_secs = new.security.authz_recheck_secs;
    // how the server is reached
    c.security.public_origin = new.security.public_origin.clone();
    c.security.cookie_secure = new.security.cookie_secure;
    c.security.trusted_proxies = new.security.trusted_proxies.clone();
    c.security.require_https_login = new.security.require_https_login;
    c.security.allowed_hosts = new.security.allowed_hosts.clone();
    // the page's frame-ancestors (src/security_headers.rs), read for every answer of `/`
    c.security.frame_origins = new.security.frame_origins.clone();
    // the scheduled yt-dlp check (src/ytdlp.rs); the scheduler reads it at every tick
    c.drafts.video_ytdlp_check = new.drafts.video_ytdlp_check;
    // shopping lists: the switch and the unit hint (src/features.rs)
    c.shopping = new.shopping.clone();
    // where the lists go (src/shopping_sync/); the dispatcher reads it at every step
    c.shopping_destination = new.shopping_destination.clone();
    // the meal plan: the switch and the first day of the week (src/features.rs)
    c.meal_plan = new.meal_plan.clone();
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sentence_of_the_loader_names_its_settings_by_key() {
        let said = |m: &str| by_key(m);
        assert_eq!(said("ACCESS_ADD=\"everyone\" is not an access level"), ("access.add = \"everyone\" is not an access level".to_string(), vec!["access.add"]));
        assert_eq!(said("PUBLIC_ORIGIN \"x\" must start with https:// or http://").1, ["server.public_origin"]);
        let (text, keys) = said("COOKIE_SECURE=true needs PUBLIC_ORIGIN set to an https:// origin");
        assert_eq!((text.as_str(), keys), ("server.cookie_secure = true needs server.public_origin set to an https:// origin", vec!["server.cookie_secure", "server.public_origin"]));
        // each setting once, a variable with the prefix, a secret named by its file
        assert_eq!(said("\"a b\" in LDAP_ALLOWED_USERS/ADMIN_USERS is not a valid uid; LDAP_ALLOWED_USERS").1, ["auth.ldap.allowed_users", "auth.admin_users"]);
        assert_eq!(said("SIMMER_MCP_MODE and IMAGE_GEN_API_KEY_FILE=/x is empty").0, "mcp.mode and ai.picture_gen.api_key_file = /x is empty");
        // a key the loader already names (the config file's own messages), also at the end of a sentence
        assert_eq!(said("/data/config.toml: access.preset must be a string in quotes. See mcp.mode."), ("/data/config.toml: access.preset must be a string in quotes. See mcp.mode.".to_string(), vec!["access.preset", "mcp.mode"]));
        // words that are no setting stay as they are
        assert_eq!(said("the DN of HTTPS and X_FORWARDED is 3 == 3"), ("the DN of HTTPS and X_FORWARDED is 3 == 3".to_string(), vec![]));
    }

    #[test]
    fn a_live_change_takes_the_live_oidc_settings_and_keeps_the_rest() {
        use crate::oidc::OidcSettings;
        let mut running = Config::for_tests("sqlite::memory:");
        running.mcp_oidc = OidcSettings { allowed_algs: vec!["ES256".into()], clock_skew_secs: 5, require_https: false, ..Default::default() };
        let mut new = running.clone();
        new.mcp.mode = crate::features::McpMode::ReadOnly;
        new.mcp_oidc = OidcSettings {
            enabled: true,
            provider: Some(crate::oidc::providers::Provider::Keycloak),
            issuer: "https://idp.example.org/".into(),
            resource: Some("https://simmer.example.org/mcp".into()),
            audience: vec!["https://simmer.example.org/mcp".into()],
            scope_read: Some("simmer:read".into()),
            shared_token: false,
            // restart-only: the file says otherwise, the process keeps what it started with
            allowed_algs: vec!["RS256".into()],
            clock_skew_secs: 60,
            require_https: true,
            ..Default::default()
        };
        let merged = live_merge(&running, &new);
        assert_eq!(merged.mcp.mode, crate::features::McpMode::ReadOnly, "mcp.mode stays live");
        let o = &merged.mcp_oidc;
        assert_eq!((o.enabled, o.issuer.as_str(), o.resource.as_deref(), o.shared_token), (true, "https://idp.example.org/", Some("https://simmer.example.org/mcp"), false));
        assert_eq!(o.provider, Some(crate::oidc::providers::Provider::Keycloak));
        assert_eq!((o.audience.clone(), o.scope_read.as_deref()), (vec!["https://simmer.example.org/mcp".to_string()], Some("simmer:read")));
        assert_eq!((o.allowed_algs.clone(), o.clock_skew_secs, o.require_https), (vec!["ES256".to_string()], 5, false));
    }

    #[test]
    fn the_oidc_group_holds_the_live_oidc_settings_only() {
        let live = ["enabled", "provider", "issuer", "resource", "scope_read", "scope_write", "scopes_advertised", "groups_claim", "group_read", "group_write", "username_claim", "shared_token", "audience", "require_at_jwt", "tls_ca"];
        let g = GROUPS.iter().find(|g| g.name == "mcp_oidc").unwrap();
        assert_eq!(g.applies, Applies::Live);
        let keys: Vec<&str> = g.settings.iter().map(|n| settings::by_name(n).unwrap().key).collect();
        assert_eq!(keys, live.iter().map(|k| format!("mcp.oidc.{k}")).collect::<Vec<_>>());
        for s in SETTINGS.iter().filter(|s| s.key.starts_with("mcp.oidc.")) {
            let is_live = live.contains(&&s.key["mcp.oidc.".len()..]);
            assert_eq!(applies(s.name) == Applies::Live, is_live, "{}", s.key);
            assert!(!s.secret, "{}", s.key);
        }
    }

    #[test]
    fn keys_are_listed_in_the_order_of_the_groups() {
        assert_eq!(keys_in_order(&["MCP_MODE", "ACCESS_ADD", "LLM_MODEL", "ACCESS_PRESET", "PUBLIC_ORIGIN", "AUTH_LOCAL_ENABLED", "BIND"]), ["server.public_origin", "access.preset", "access.add", "ai.model", "mcp.mode", "auth.local.enabled", "server.bind"]);
    }
}
