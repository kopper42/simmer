//! Settings. [`settings`] is the one table of them, [`load`] finds each one's value (flags,
//! environment variables, the config file, defaults), and this module parses and validates
//! the values into [`Config`]. Messages name a setting by its variable name without the
//! `SIMMER_` prefix. The reference is `docs/SETTINGS.md`.

use std::path::PathBuf;

pub mod doc;
pub mod load;
pub mod settings;
pub mod write;

/// Address on the server's commits unless `GIT_AUTHOR_EMAIL` is set.
pub const DEFAULT_AUTHOR_EMAIL: &str = "simmer@localhost";
/// `LDAP_USER_FILTER` unless set.
pub const DEFAULT_LDAP_USER_FILTER: &str = "(&(objectClass=posixAccount)(uid=%s))";

/// The fewest characters a session secret, MCP token or webhook secret set by the operator may
/// have. Counted in characters (not bytes) of the value as the server uses it: a secret read from
/// a file has lost its line end already, and blanks at either end are not counted.
pub const MIN_SECRET_CHARS: usize = 32;

/// The secrets [`MIN_SECRET_CHARS`] applies to, by setting name, with what replacing one means.
const LENGTH_CHECKED_SECRETS: [(&str, &str); 3] = [
    ("SESSION_SECRET", "Replacing it signs everyone out once."),
    ("MCP_TOKEN", "Give the new token to every assistant that connects to /mcp."),
    ("WEBHOOK_SECRET", "Set the same value in the git server's webhook."),
];

/// Why a session secret, MCP token or webhook secret of `found` characters is refused: the
/// setting by its config key and its variables, the length found and the minimum, and how to
/// make a good one. Never the secret itself.
pub fn secret_too_short(s: &settings::Setting, found: usize) -> String {
    let after = LENGTH_CHECKED_SECRETS.iter().find(|(n, _)| *n == s.name).map(|(_, a)| format!(" {a}")).unwrap_or_default();
    format!(
        "{key} is too short: it has {found} characters, and it must have at least {MIN_SECRET_CHARS}. It is set as {key}_file in the config file, \
         or as the variable {env} or {env_file}. Make a new one with `openssl rand -hex 32` and put it in place of the old one.{after}",
        key = s.key,
        env = s.env(),
        env_file = s.env_file(),
    )
}

/// Refuse a session secret, MCP token or webhook secret shorter than [`MIN_SECRET_CHARS`]. Only
/// what the operator set is here: the secrets the server makes itself are not settings.
fn check_secret_lengths(r: &load::Resolved) -> anyhow::Result<()> {
    for (name, _) in LENGTH_CHECKED_SECRETS {
        let Some(entry) = r.entry(name) else { continue };
        let Some(value) = entry.value.as_deref() else { continue };
        let found = value.trim().chars().count();
        if found < MIN_SECRET_CHARS {
            let mut from = entry.source.to_string();
            if let Some(p) = &entry.secret_file {
                from.push_str(&format!(", read from {}", p.display()));
            }
            anyhow::bail!("{} (here it comes from {from})", secret_too_short(entry.setting, found));
        }
    }
    Ok(())
}

/// Runtime configuration (see `docs/SETTINGS.md`).
#[derive(Debug, Clone)]
pub struct Config {
    /// The data directory (`DATA_DIR`): the default place of everything the server writes.
    pub data_dir: PathBuf,
    pub database_url: String,
    /// `[database]` settings of a SQLite file ([`SqliteTuning`]); unused with PostgreSQL.
    pub sqlite: SqliteTuning,
    pub bind: String,
    /// Git remote of the canonical recipe repo (SSH deploy key).
    pub repo_url: String,
    pub repo_dir: PathBuf,
    pub repo_branch: String,
    /// `owner/name` as Forgejo reports it in webhook payloads.
    pub repo_full_name: String,
    pub git_ssh_key: Option<PathBuf>,
    pub git_known_hosts: Option<PathBuf>,
    /// `storage.https_token_file` with `storage.https_username`, for the server of `repo_url`.
    /// `None`: no token, or one that cannot be used with this address (a warning says why).
    pub git_https: Option<crate::git::HttpsToken>,
    /// Where new recipes are written inside the repo ("" = repo root).
    pub recipes_subdir: String,
    /// Directories the server-side import is allowed to read.
    pub import_roots: Vec<PathBuf>,
    pub sync_interval_secs: u64,
    pub mcp_token: Option<String>,
    /// `[mcp] mode` and `allowed_origins` (see [`crate::features::McpSettings`]).
    pub mcp: crate::features::McpSettings,
    /// `[mcp.oidc]`: sign-in for `/mcp` with an OIDC provider. Most of it is live, a few
    /// settings are read at start only ([`crate::oidc::OidcSettings::live_merge`]).
    pub mcp_oidc: crate::oidc::OidcSettings,
    pub webhook_secret: Option<String>,
    pub author_name: String,
    pub author_email: String,
    /// HMAC key for signed session cookies. None disables cookie login.
    pub session_secret: Option<String>,
    pub ldap_url: String,
    pub ldap_bind_dn: String,
    pub ldap_bind_password: Option<String>,
    pub ldap_tls_ca: Option<PathBuf>,
    pub ldap_user_base: String,
    pub ldap_user_filter: String,
    /// `LDAP_NAME_PATTERN`: the simple LDAP method binds as this with `{name}` filled in
    /// ("" = unset). Ignored when the service account is configured.
    pub ldap_name_pattern: String,
    /// `AUTH_LOCAL_ENABLED` (default true): local accounts ([`crate::accounts`]).
    pub auth_local_enabled: bool,
    /// `ADMIN_PASSWORD_FILE`: the password a start gives the account `admin` when that
    /// account does not exist yet ([`crate::accounts::create_admin_if_missing`]).
    pub admin_password: Option<String>,
    pub llm_base_url: String,
    pub llm_base_url_fallback: String,
    pub llm_model: String,
    /// Total time budget per LLM call, shared by the primary and fallback endpoints.
    pub llm_timeout_secs: u64,
    /// `LLM_IDLE_COLD_SECS` (default 300): after this many idle seconds the model is assumed
    /// unloaded. Only used for the wait-time estimate ([`crate::ai_timing`]).
    pub llm_idle_cold_secs: u64,
    /// `LLM_DRAFT_REASONING` (default `default`): what the recipe-draft requests ask of the
    /// model's reasoning ([`crate::llm::DraftReasoning`]).
    pub llm_draft_reasoning: crate::llm::DraftReasoning,
    pub llm_api_key: Option<String>,
    /// `[ai] enabled` and `[ai.features]`; ask [`Config::feature`], not these.
    pub ai: crate::features::AiSwitches,
    /// `[shopping]`: whether shopping lists are on, and their unit hint
    /// ([`crate::features::ShoppingSettings`]; ask [`crate::service::AppService::require_shopping`]).
    pub shopping: crate::features::ShoppingSettings,
    /// `[shopping.destination]`: where the lists go besides Simmer
    /// ([`crate::shopping_sync::DestinationSettings`]).
    pub shopping_destination: crate::shopping_sync::DestinationSettings,
    /// `[meal_plan]`: whether the meal plan is on, and the first day of its week
    /// ([`crate::features::MealPlanSettings`]; ask [`crate::service::AppService::require_meal_plan`]).
    pub meal_plan: crate::features::MealPlanSettings,
    /// HTTPS/proxy, authorization and import-limit settings (see [`SecurityConfig`]).
    pub security: SecurityConfig,
    /// Who may do what (`[access]`, see [`crate::access::AccessConfig`]).
    pub access: crate::access::AccessConfig,
    /// Q&A input and LLM response size limits (`LLM_MAX_*`).
    pub llm_limits: crate::llm::LlmLimits,
    /// `REQUIRE_REVISION` (default true): updates and deletes must carry the recipe's
    /// expected revision. When false a missing revision is accepted and logged as a warning
    /// (a time-limited compatibility window for old clients, not a permanent mode).
    pub require_revision: bool,
    /// `LLM_VISION_MODEL`: model for picture drafts (unset: picture drafts answer 503).
    pub llm_vision_model: Option<String>,
    /// Recipe draft limits (`DRAFT_*`, see [`DraftConfig`]).
    pub drafts: DraftConfig,
    /// Recipe picture limits and the pending area (`IMAGE_*`, `IMAGES_*`, see [`ImageConfig`]).
    pub images: ImageConfig,
    /// "Create a picture with AI" (`IMAGE_GEN_*`, see [`ImageGenConfig`]); off unless
    /// `IMAGE_GEN_BASE_URL` is set.
    pub image_gen: ImageGenConfig,
}

/// A setting's value by its name (the variable name without the `SIMMER_` prefix).
type Lookup<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The settings the server runs with, and what to tell the operator about them.
#[derive(Debug)]
pub struct Loaded {
    pub config: Config,
    /// Old variable names in use, unknown `SIMMER_` variables, and settings worth a second look.
    pub warnings: Vec<String>,
    pub resolved: load::Resolved,
}

/// Load the settings of this process: flags, environment, config file, defaults (see [`load`]).
pub fn load(opts: &load::Options) -> anyhow::Result<Loaded> {
    load_from(opts, &load::process_env())
}

/// As [`load`], with the environment given as a map.
pub fn load_from(opts: &load::Options, env: &std::collections::HashMap<String, String>) -> anyhow::Result<Loaded> {
    let resolved = load::resolve(opts, env)?;
    let (config, more) = Config::from_resolved(&resolved)?;
    let mut warnings = resolved.warnings.clone();
    warnings.extend(more);
    Ok(Loaded { config, warnings, resolved })
}

impl Config {
    /// The settings of this process with no command-line flags; warnings go to the log.
    pub fn from_env() -> anyhow::Result<Self> {
        let loaded = load(&load::Options::default())?;
        for w in &loaded.warnings {
            tracing::warn!("{w}");
        }
        Ok(loaded.config)
    }

    /// Parse and validate resolved settings. Returns the configuration and its warnings.
    pub fn from_resolved(r: &load::Resolved) -> anyhow::Result<(Self, Vec<String>)> {
        let get = |name: &str| r.get(name);
        let get: Lookup = &get;
        let text = |name: &str| get(name).map(|v| v.trim().to_string()).unwrap_or_default();
        let path = |name: &str| get(name).map(|v| PathBuf::from(v.trim()));
        check_secret_lengths(r)?;
        let security = SecurityConfig::from_lookup(get)?;
        let drafts = DraftConfig::from_lookup(get)?;
        let access = crate::access::AccessConfig::from_lookup(get)?;
        let mut warnings = security.warnings();
        warnings.extend(access.warnings(security.public_origin.as_deref()));
        if !security.frame_origins.is_empty() && !access.open_editing().is_empty() {
            warnings.push(format!(
                "FRAME_ORIGINS lets {} show this server in a frame while people who are not logged in may change things: \
                 such a page can lay its own content over this one and lead a visitor into changes they did not mean. List only sites you control",
                security.frame_origins.join(", ")
            ));
        }
        let oidc = crate::oidc::OidcSettings::from_lookup(get, security.public_origin.as_deref())?;
        oidc.validate()?;
        warnings.extend(oidc.warnings());
        if let Some(p) = &drafts.video_ytdlp_extra_key
            && let Some(why) = crate::ytdlp::signature::key_file_problem(p)
        {
            warnings.push(format!("DRAFT_VIDEO_YTDLP_EXTRA_KEY: {why}"));
        }
        if drafts.url_allow_private {
            warnings.push("DRAFT_URL_ALLOW_PRIVATE is on: recipe drafts may fetch pages from private, loopback and link-local addresses".to_string());
        }
        let d = crate::llm::LlmLimits::default();
        let llm_limits = crate::llm::LlmLimits {
            max_question_chars: parse_positive("LLM_MAX_QUESTION_CHARS", get("LLM_MAX_QUESTION_CHARS"), d.max_question_chars)?,
            max_history_turns: parse_positive("LLM_MAX_HISTORY_TURNS", get("LLM_MAX_HISTORY_TURNS"), d.max_history_turns)?,
            max_history_chars: parse_positive("LLM_MAX_HISTORY_CHARS", get("LLM_MAX_HISTORY_CHARS"), d.max_history_chars)?,
            max_response_bytes: parse_positive("LLM_MAX_RESPONSE_BYTES", get("LLM_MAX_RESPONSE_BYTES"), d.max_response_bytes)?,
        };
        let cfg = Self {
            data_dir: r.data_dir.clone(),
            // a local SQLite file in the data directory unless a database is named
            database_url: get("DATABASE_URL").unwrap_or_else(|| format!("sqlite:{}", r.data_dir.join("simmer.db").display())),
            sqlite: SqliteTuning::from_lookup(get)?,
            bind: get("BIND").unwrap_or_else(|| "0.0.0.0:8080".into()),
            repo_url: get("REPO_URL").unwrap_or_else(|| format!("file://{}", r.data_dir.join("recipes.git").display())),
            repo_dir: path("REPO_DIR").unwrap_or_else(|| r.data_dir.join("repo")),
            repo_branch: get("REPO_BRANCH").unwrap_or_else(|| "main".into()),
            repo_full_name: text("REPO_FULL_NAME"),
            git_ssh_key: path("GIT_SSH_KEY"),
            git_known_hosts: path("GIT_KNOWN_HOSTS"),
            git_https: None,
            recipes_subdir: get("RECIPES_SUBDIR").unwrap_or_default().trim_matches('/').to_string(),
            import_roots: get("IMPORT_ROOTS").unwrap_or_default().split(':').filter(|s| !s.is_empty()).map(PathBuf::from).collect(),
            sync_interval_secs: parse_num("SYNC_INTERVAL_SECS", get("SYNC_INTERVAL_SECS"), 300)?,
            mcp_token: get("MCP_TOKEN"),
            mcp: crate::features::McpSettings {
                mode: get("MCP_MODE").map(|m| crate::features::McpMode::parse(&m)).transpose().map_err(|e| anyhow::anyhow!(e))?.unwrap_or(crate::features::McpMode::DEFAULT),
                allowed_origins: parse_list(get("MCP_ALLOWED_ORIGINS"))
                    .iter()
                    .map(|o| normalize_origin(o).map_err(|e| anyhow::anyhow!("MCP_ALLOWED_ORIGINS: {}", e.replace("PUBLIC_ORIGIN ", ""))))
                    .collect::<anyhow::Result<Vec<_>>>()?,
            },
            mcp_oidc: oidc,
            webhook_secret: get("WEBHOOK_SECRET"),
            author_name: get("GIT_AUTHOR_NAME").unwrap_or_else(|| crate::git::DEFAULT_AUTHOR_NAME.into()),
            author_email: get("GIT_AUTHOR_EMAIL").unwrap_or_else(|| DEFAULT_AUTHOR_EMAIL.into()),
            session_secret: get("SESSION_SECRET"),
            ldap_url: text("LDAP_URL"),
            ldap_bind_dn: text("LDAP_BIND_DN"),
            ldap_bind_password: get("LDAP_BIND_PASSWORD"),
            ldap_tls_ca: path("LDAP_TLS_CA"),
            ldap_user_base: text("LDAP_USER_BASE"),
            ldap_user_filter: get("LDAP_USER_FILTER").unwrap_or_else(|| DEFAULT_LDAP_USER_FILTER.into()),
            ldap_name_pattern: text("LDAP_NAME_PATTERN"),
            auth_local_enabled: match get("AUTH_LOCAL_ENABLED") {
                None => true,
                v => parse_bool("AUTH_LOCAL_ENABLED", v)?,
            },
            admin_password: get("ADMIN_PASSWORD"),
            llm_base_url: text("LLM_BASE_URL"),
            llm_base_url_fallback: text("LLM_BASE_URL_FALLBACK"),
            llm_model: text("LLM_MODEL"),
            llm_timeout_secs: parse_num("LLM_TIMEOUT_SECS", get("LLM_TIMEOUT_SECS"), 180)?,
            llm_idle_cold_secs: parse_num("LLM_IDLE_COLD_SECS", get("LLM_IDLE_COLD_SECS"), 300)?,
            llm_draft_reasoning: get("LLM_DRAFT_REASONING").map(|v| crate::llm::DraftReasoning::parse(&v)).transpose().map_err(|e| anyhow::anyhow!(e))?.unwrap_or_default(),
            llm_api_key: get("LLM_API_KEY"),
            ai: {
                // a switch that is not set is on
                let on = |name: &str| match get(name) {
                    None => Ok(true),
                    v => parse_bool(name, v),
                };
                crate::features::AiSwitches {
                    enabled: on("AI_ENABLED")?,
                    ask: on("AI_FEATURE_ASK")?,
                    smart_scale: on("AI_FEATURE_SMART_SCALE")?,
                    drafts: on("AI_FEATURE_DRAFTS")?,
                    picture_gen: on("AI_FEATURE_PICTURE_GEN")?,
                    shopping: on("AI_FEATURE_SHOPPING")?,
                    plan_suggest: on("AI_FEATURE_PLAN_SUGGEST")?,
                    drafts_withheld: false,
                }
            },
            // off unless set: an upgrade never turns shopping lists on
            shopping: crate::features::ShoppingSettings {
                enabled: match get("SHOPPING_ENABLED") {
                    None => false,
                    v => parse_bool("SHOPPING_ENABLED", v)?,
                },
                unit_hint: get("SHOPPING_UNIT_HINT").map(|v| crate::features::UnitHint::parse(&v)).transpose().map_err(|e| anyhow::anyhow!(e))?.unwrap_or(crate::features::UnitHint::Off),
                offline: match get("SHOPPING_OFFLINE") {
                    None => false,
                    v => parse_bool("SHOPPING_OFFLINE", v)?,
                },
            },
            shopping_destination: crate::shopping_sync::DestinationSettings::from_lookup(get)?,
            // off unless set: an upgrade never turns the meal plan on
            meal_plan: crate::features::MealPlanSettings {
                enabled: match get("MEAL_PLAN_ENABLED") {
                    None => false,
                    v => parse_bool("MEAL_PLAN_ENABLED", v)?,
                },
                week_start: get("MEAL_PLAN_WEEK_START")
                    .map(|v| crate::features::WeekStart::parse(&v))
                    .transpose()
                    .map_err(|e| anyhow::anyhow!(e))?
                    .unwrap_or(crate::features::WeekStart::Monday),
                home_today: match get("MEAL_PLAN_HOME_TODAY") {
                    None => false,
                    v => parse_bool("MEAL_PLAN_HOME_TODAY", v)?,
                },
                feed_enabled: match get("MEAL_PLAN_FEED_ENABLED") {
                    None => false,
                    v => parse_bool("MEAL_PLAN_FEED_ENABLED", v)?,
                },
                feed_past_days: {
                    let n: u32 = parse_num("MEAL_PLAN_FEED_PAST_DAYS", get("MEAL_PLAN_FEED_PAST_DAYS"), crate::service::meal_plan::feed::DEFAULT_PAST_DAYS)?;
                    let max = crate::service::meal_plan::feed::MAX_PAST_DAYS;
                    if n > max {
                        anyhow::bail!("MEAL_PLAN_FEED_PAST_DAYS={n} is more than {max}");
                    }
                    n
                },
            },
            security,
            access,
            llm_limits,
            require_revision: match get("REQUIRE_REVISION") {
                None => true,
                v => parse_bool("REQUIRE_REVISION", v)?,
            },
            llm_vision_model: get("LLM_VISION_MODEL").map(|s| s.trim().to_string()),
            drafts,
            images: ImageConfig::from_lookup(get)?,
            image_gen: ImageGenConfig::from_lookup(get)?,
        };
        let mut cfg = cfg;
        if let Some(token) = get("GIT_HTTPS_TOKEN") {
            match crate::git::HttpsToken::for_store(&cfg.repo_url, get("GIT_HTTPS_USERNAME").as_deref(), &token) {
                Ok(t) => cfg.git_https = Some(t),
                Err(why) => warnings.push(format!("GIT_HTTPS_TOKEN: {why}")),
            }
        }
        // ssh reads these paths itself (see `git::check_ssh_path`)
        for (name, p) in [("GIT_SSH_KEY", &cfg.git_ssh_key), ("GIT_KNOWN_HOSTS", &cfg.git_known_hosts)] {
            if let Some(p) = p {
                crate::git::check_ssh_path(p).map_err(|why| anyhow::anyhow!("{name}={} cannot be used: {why}", p.display()))?;
            }
        }
        if !cfg.repo_dir.is_absolute() {
            anyhow::bail!("REPO_DIR={} must be an absolute path", cfg.repo_dir.display());
        }
        if !cfg.ldap_name_pattern.is_empty()
            && let Err(why) = crate::ldap::check_name_pattern(&cfg.ldap_name_pattern)
        {
            anyhow::bail!("LDAP_NAME_PATTERN is not usable: {why}");
        }
        if let Some(p) = &cfg.admin_password {
            // the same rules as `simmer set-admin-password`, which reads one line
            if p.contains(['\n', '\r', '\0']) {
                anyhow::bail!("ADMIN_PASSWORD_FILE: the file must hold the password on one line and nothing else");
            }
            crate::accounts::check_password(p).map_err(|e| anyhow::anyhow!("ADMIN_PASSWORD_FILE: {e}"))?;
            if !cfg.auth_local_enabled {
                warnings.push(
                    "ADMIN_PASSWORD_FILE is set but local accounts are off (AUTH_LOCAL_ENABLED is false): the administrator account it makes cannot log in until they are switched on".to_string(),
                );
            }
        }
        warnings.extend(cfg.login_warnings());
        Ok((cfg, warnings))
    }

    /// How directory users log in with these settings (off, simple or advanced).
    pub fn ldap_method(&self) -> crate::ldap::LdapMethod {
        crate::ldap::LdapMethod::from_config(self)
    }

    /// Is at least one login method (local accounts, LDAP) switched on?
    pub fn login_method_enabled(&self) -> bool {
        self.auth_local_enabled || self.ldap_method().is_on()
    }

    /// Can anybody log in: a session secret and at least one login method. (`simmer serve`
    /// makes the secret itself when the settings name none, see
    /// [`crate::auth::ensure_session_secret`].)
    pub fn login_possible(&self) -> bool {
        self.session_secret.is_some() && self.login_method_enabled()
    }

    /// Login settings worth a second look, for the log and `check-config`.
    pub fn login_warnings(&self) -> Vec<String> {
        use crate::ldap::LdapMethod;
        let mut w = vec![];
        let sec = &self.security;
        let pattern = !self.ldap_name_pattern.is_empty();
        match self.ldap_method() {
            LdapMethod::Search if pattern => w.push(
                "LDAP: both the service account (LDAP_BIND_PASSWORD) and LDAP_NAME_PATTERN are set. The advanced method (search, then bind) is used and the name pattern is ignored"
                    .to_string(),
            ),
            LdapMethod::Direct(_) => {
                let mut ignored = vec![];
                if sec.ldap_allowed_group.is_some() {
                    ignored.push("LDAP_ALLOWED_GROUP");
                }
                if !sec.ldap_allowed_users.is_empty() {
                    ignored.push("LDAP_ALLOWED_USERS");
                }
                if sec.ldap_admin_group.is_some() {
                    ignored.push("LDAP_ADMIN_GROUP");
                }
                if !sec.admin_users.is_empty() {
                    ignored.push("ADMIN_USERS");
                }
                if !ignored.is_empty() {
                    w.push(format!(
                        "LDAP: the simple method (direct bind, LDAP_NAME_PATTERN) is in use, so {} is ignored: everyone the directory accepts is a user and \
                         nobody from the directory is an administrator. These settings need the service account (LDAP_BIND_DN, LDAP_BIND_PASSWORD)",
                        ignored.join(", ")
                    ));
                }
            }
            LdapMethod::Off if !self.ldap_url.is_empty() => w.push(
                "LDAP: LDAP_URL is set but neither LDAP_NAME_PATTERN (simple method) nor the service account's LDAP_BIND_PASSWORD (advanced method) is, so LDAP login is off".to_string(),
            ),
            _ => {}
        }
        if !self.login_method_enabled() {
            w.push("no login method is on (AUTH_LOCAL_ENABLED is false and LDAP is off): nobody can log in, and nothing that needs a login or an administrator can be used".to_string());
        }
        w
    }

    /// One line for `check-config`: which LDAP method is in use, and why.
    pub fn ldap_method_line(&self) -> String {
        use crate::ldap::LdapMethod;
        match self.ldap_method() {
            LdapMethod::Off => "off".to_string(),
            LdapMethod::Direct(_) => "simple (the server binds directly as the user: auth.ldap.name_pattern; everyone the directory accepts is a user)".to_string(),
            LdapMethod::Search if !self.ldap_name_pattern.is_empty() => {
                "advanced (the service account searches, then the server binds as the user); auth.ldap.name_pattern is set too and is ignored".to_string()
            }
            LdapMethod::Search => "advanced (the service account searches, then the server binds as the user)".to_string(),
        }
    }

    /// What is switched on by these settings, for `check-config`: (what, on, why not).
    pub fn feature_summary(&self) -> Vec<(&'static str, bool, &'static str)> {
        let local = crate::git::local_remote_path(&self.repo_url).is_some();
        let ldap = self.ldap_method().is_on();
        use crate::features::{Feature, McpMode};
        let ai = |f: Feature| self.feature(f).is_available();
        let mcp_on = self.mcp.mode != McpMode::Off;
        // configured, or generated from the "Connect an AI assistant" dialog (src/mcp_token.rs)
        let mcp_token = crate::mcp_token::McpTokenStore::open(self).is_set();
        // the shared token counts only while mcp.oidc.shared_token allows it; OIDC is a way in too
        let shared_on = self.mcp_oidc.shared_token_on();
        let token = shared_on && mcp_token;
        let oidc = self.mcp_oidc.enabled;
        vec![
            ("local recipe repository", local, "storage.repo_url names a git server"),
            ("login (local accounts)", self.auth_local_enabled, "auth.local.enabled is false"),
            ("login (LDAP)", ldap, "auth.ldap.url is unset, or neither auth.ldap.name_pattern nor auth.ldap.bind_password_file is set"),
            ("access token (MCP)", token, if shared_on { "mcp.token_file is unset and none was generated in the web UI" } else { "switched off by mcp.oidc.shared_token while OIDC sign-in is on" }),
            ("sign-in with an OIDC provider (MCP)", oidc, "mcp.oidc.enabled is false"),
            (
                "MCP over HTTP (/mcp)",
                mcp_on && (token || oidc),
                if !mcp_on { "mcp.mode is off" } else { "no token and no OIDC sign-in: mcp.token_file is unset, none was generated in the web UI, and mcp.oidc.enabled is false" },
            ),
            ("MCP tools that change recipes", self.mcp.mode == McpMode::ReadWrite, "mcp.mode is not read-write"),
            ("push webhook", self.webhook_secret.is_some() && !self.repo_full_name.is_empty(), "storage.webhook_secret_file or storage.repo_full_name is unset"),
            ("AI text (Ask, scaling, drafts)", self.ai.enabled && self.ai_configured(), if self.ai.enabled { "ai.base_url or ai.model is unset" } else { "ai.enabled is false" }),
            ("Ask", ai(Feature::Ask), "switched off, or AI text is off"),
            ("smart scaling", ai(Feature::SmartScale), "switched off, or AI text is off"),
            ("AI recipe drafts", ai(Feature::Drafts), "switched off, or AI text is off"),
            ("drafts from pictures", self.ai.on(Feature::Drafts) && self.vision_configured(), "ai.base_url or ai.vision_model is unset, or drafts are switched off"),
            ("drafts from video links", self.drafts.video_ytdlp.is_some() && ai(Feature::Drafts), "drafts.video_ytdlp is unset, or AI recipe drafts are off"),
            ("pictures made by AI", ai(Feature::PictureGen), if self.ai.on(Feature::PictureGen) { "ai.picture_gen.base_url is unset" } else { "switched off" }),
            ("shopping lists", self.shopping.enabled, "shopping.enabled is false"),
            (
                "shopping list suggestions (AI)",
                self.shopping.enabled && ai(Feature::Shopping),
                if !self.shopping.enabled { "shopping lists are off" } else { "switched off, or AI text is off" },
            ),
            ("meal plan", self.meal_plan.enabled, "meal_plan.enabled is false"),
            (
                "meal plan suggestions (AI)",
                self.meal_plan.enabled && ai(Feature::PlanSuggest),
                if !self.meal_plan.enabled { "the meal plan is off" } else { "switched off, or AI text is off" },
            ),
        ]
    }

    /// The key of the text endpoint, when the picture endpoint at `picture_base_url` uses it:
    /// no picture key is set (`ai.picture_gen.api_key`, `IMAGE_GEN_API_KEY` and
    /// `IMAGE_GEN_API_KEY_FILE` are all unset) and the picture address is the same address as
    /// `ai.base_url` (compared as provider presets are matched,
    /// [`crate::providers::same_address`]; the fallback address does not count). The text key
    /// is never sent to another address.
    ///
    /// This is the one place of the rule: the picture client ([`Config::picture_gen`]) and the
    /// test of the picture endpoint (`setup::probe::ai_target`) both ask it.
    pub fn text_key_for_pictures(&self, picture_base_url: &str) -> Option<&str> {
        if self.image_gen.api_key.is_some() || !crate::providers::same_address(picture_base_url, &self.llm_base_url) {
            return None;
        }
        self.llm_api_key.as_deref()
    }

    /// Does the picture endpoint use the text endpoint's key ([`Config::text_key_for_pictures`])?
    pub fn picture_key_shared(&self) -> bool {
        self.image_gen.base_url.as_deref().is_some_and(|u| self.text_key_for_pictures(u).is_some())
    }

    /// The picture settings as the picture client uses them: `api_key` is the picture key, or
    /// the text key where [`Config::text_key_for_pictures`] says so. `image_gen` itself keeps
    /// only what is set, so the settings screens and `check-config` say what is saved.
    pub fn picture_gen(&self) -> ImageGenConfig {
        let mut c = self.image_gen.clone();
        if c.api_key.is_none() {
            c.api_key = c.base_url.as_deref().and_then(|u| self.text_key_for_pictures(u)).map(str::to_string);
        }
        c
    }

    /// Is a text model configured (base URL and model name)? Text and page-text drafts,
    /// smart scaling and Q&A need it.
    pub fn ai_configured(&self) -> bool {
        !self.llm_model.trim().is_empty() && !self.llm_base_url.trim().is_empty()
    }

    /// Is a vision model configured? Picture drafts need it (and the text model's endpoints).
    pub fn vision_configured(&self) -> bool {
        !self.llm_base_url.trim().is_empty() && self.llm_vision_model.as_deref().is_some_and(|m| !m.trim().is_empty())
    }

    /// Minimal config for tests that never touch git or the network.
    pub fn for_tests(database_url: &str) -> Self {
        Self {
            data_dir: "/tmp/simmer-test-data".into(),
            database_url: database_url.into(),
            sqlite: SqliteTuning::default(),
            bind: "127.0.0.1:0".into(),
            repo_url: "file:///nonexistent".into(),
            repo_dir: "/tmp/simmer-test-repo".into(),
            repo_branch: "main".into(),
            repo_full_name: "alex/recipes".into(),
            git_ssh_key: None,
            git_known_hosts: None,
            git_https: None,
            recipes_subdir: String::new(),
            import_roots: vec![],
            sync_interval_secs: 300,
            mcp_token: Some("test-token".into()),
            mcp: Default::default(),
            mcp_oidc: Default::default(),
            webhook_secret: Some("test-secret".into()),
            author_name: crate::git::DEFAULT_AUTHOR_NAME.into(),
            author_email: "simmer@example.org".into(),
            session_secret: Some("test-session-secret-do-not-use-in-prod".into()),
            ldap_url: "ldap://127.0.0.1:1".into(),
            ldap_bind_dn: "uid=ldap-bind,ou=services,dc=example,dc=org".into(),
            // a service account, so that the advanced LDAP method is the one in use (nothing
            // listens at the address; tests that log in bring their own directory)
            ldap_bind_password: Some("test-ldap-bind-password".into()),
            ldap_tls_ca: None,
            ldap_user_base: "ou=users,dc=example,dc=org".into(),
            ldap_user_filter: DEFAULT_LDAP_USER_FILTER.into(),
            ldap_name_pattern: String::new(),
            auth_local_enabled: true,
            admin_password: None,
            llm_base_url: "http://127.0.0.1:1/v1".into(),
            llm_base_url_fallback: "http://127.0.0.1:1/v1".into(),
            llm_model: "test-model".into(),
            llm_timeout_secs: 5,
            llm_idle_cold_secs: 300,
            llm_draft_reasoning: Default::default(),
            llm_api_key: None,
            ai: Default::default(),
            shopping: Default::default(),
            shopping_destination: Default::default(),
            meal_plan: Default::default(),
            security: SecurityConfig::default(),
            access: Default::default(),
            llm_limits: Default::default(),
            require_revision: true,
            llm_vision_model: None,
            drafts: DraftConfig::default(),
            images: ImageConfig::default(),
            image_gen: ImageGenConfig::default(),
        }
    }

    /// The pending picture area: `IMAGES_PENDING_DIR` (loaded settings always have it, by
    /// default `<data directory>/pending-images`). A configuration built in code without one
    /// gets `pending-images` next to the repository clone.
    pub fn pending_dir(&self) -> PathBuf {
        self.images.pending_dir.clone().unwrap_or_else(|| self.repo_dir.parent().unwrap_or(&self.data_dir).join("pending-images"))
    }

    /// Where an upload for Import waits between its preview and its apply step
    /// (docs/BACKUP.md): `import-staging` next to the pending picture area.
    pub fn import_staging_dir(&self) -> PathBuf {
        self.pending_dir().parent().unwrap_or(&self.data_dir).join("import-staging")
    }
}

// ----- SQLite connections ---------------------------------------------------------------------

/// Memory settings of the SQLite connections (`[database]`, docs/SETTINGS.md). The defaults
/// fit the smallest supported deployment, a 512 MB container, next to the picture cache and
/// the git processes: measured there with 2,500 recipes, concurrent reads and full reindexes,
/// the anonymous memory peaked at 171 MiB (docs/OPERATIONS.md, "Memory of a SQLite server").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SqliteTuning {
    /// `SQLITE_CACHE_BYTES`: page cache of each connection (`PRAGMA cache_size`; the pool
    /// has up to [`crate::db::SQLITE_MAX_CONNECTIONS`]).
    pub cache_bytes: u64,
    /// `SQLITE_MMAP_BYTES`: how much of the file is read through a memory map (`PRAGMA
    /// mmap_size`; 0 turns it off). Mapped pages are the kernel's file cache, shared by every
    /// connection, and can be dropped under memory pressure.
    pub mmap_bytes: u64,
    /// `SQLITE_TEMP_STORE`: where sorts and temporary tables that outgrow the cache go
    /// (`PRAGMA temp_store`): `memory` (true) or `file`.
    pub temp_store_memory: bool,
}

impl Default for SqliteTuning {
    fn default() -> Self {
        Self { cache_bytes: 4 << 20, mmap_bytes: 128 << 20, temp_store_memory: true }
    }
}

impl SqliteTuning {
    pub fn from_lookup(env: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let d = Self::default();
        let temp_store_memory = match env("SQLITE_TEMP_STORE").map(|v| v.trim().to_ascii_lowercase()) {
            None => d.temp_store_memory,
            Some(v) if v == "memory" => true,
            Some(v) if v == "file" => false,
            Some(v) => anyhow::bail!("SQLITE_TEMP_STORE={v:?} must be memory or file"),
        };
        let c = Self {
            cache_bytes: parse_num("SQLITE_CACHE_BYTES", env("SQLITE_CACHE_BYTES"), d.cache_bytes)?,
            mmap_bytes: parse_num("SQLITE_MMAP_BYTES", env("SQLITE_MMAP_BYTES"), d.mmap_bytes)?,
            temp_store_memory,
        };
        if !(1 << 20..=1 << 30).contains(&c.cache_bytes) {
            anyhow::bail!("SQLITE_CACHE_BYTES={} must be between 1048576 (1 MiB) and 1073741824 (1 GiB)", c.cache_bytes);
        }
        if c.mmap_bytes > 1 << 32 {
            anyhow::bail!("SQLITE_MMAP_BYTES={} must be at most 4294967296 (4 GiB; 0 turns the memory map off)", c.mmap_bytes);
        }
        Ok(c)
    }
}

// ----- recipe pictures (docs/IMAGES.md) -------------------------------------------------------

/// Limits of recipe pictures and of the pending area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageConfig {
    /// `IMAGE_MAX_BYTES` (default 3145728): largest picture.
    pub max_bytes: usize,
    /// `IMAGE_THUMB_MAX_BYTES` (default 307200): largest thumbnail.
    pub max_thumb_bytes: usize,
    /// `IMAGE_MAX_PER_RECIPE` (default 24): distinct pictures one recipe may reference.
    pub max_per_recipe: usize,
    /// `IMAGES_PENDING_DIR` (default `<data dir>/pending-images`, see [`Config::pending_dir`]).
    pub pending_dir: Option<PathBuf>,
    /// `IMAGES_PENDING_TTL_SECS` (default 86400): uploads not committed by then are deleted.
    pub pending_ttl_secs: u64,
    /// `IMAGES_PENDING_MAX_BYTES` (default 268435456): total size of the pending area.
    pub pending_max_bytes: u64,
    /// `IMAGE_CACHE_BYTES` (default 16777216, about five pictures of the default
    /// `IMAGE_MAX_BYTES`; 0 turns it off): memory for picture bytes kept between requests.
    /// Only files up to 1 MiB (and a quarter of this) are kept.
    pub cache_bytes: usize,
    /// `IMAGE_READERS` (default 2, 1 to 16): persistent `git cat-file` processes reading
    /// pictures (docs/IMAGES.md "Serving").
    pub readers: usize,
}

impl Default for ImageConfig {
    fn default() -> Self {
        Self {
            max_bytes: 3_145_728,
            max_thumb_bytes: 307_200,
            max_per_recipe: 24,
            pending_dir: None,
            pending_ttl_secs: 86_400,
            pending_max_bytes: 268_435_456,
            cache_bytes: 16_777_216,
            readers: 2,
        }
    }
}

impl ImageConfig {
    pub fn from_lookup(env: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let d = Self::default();
        let c = Self {
            max_bytes: parse_num("IMAGE_MAX_BYTES", env("IMAGE_MAX_BYTES"), d.max_bytes)?,
            max_thumb_bytes: parse_num("IMAGE_THUMB_MAX_BYTES", env("IMAGE_THUMB_MAX_BYTES"), d.max_thumb_bytes)?,
            max_per_recipe: parse_num("IMAGE_MAX_PER_RECIPE", env("IMAGE_MAX_PER_RECIPE"), d.max_per_recipe)?,
            pending_dir: env("IMAGES_PENDING_DIR").map(PathBuf::from),
            pending_ttl_secs: parse_num("IMAGES_PENDING_TTL_SECS", env("IMAGES_PENDING_TTL_SECS"), d.pending_ttl_secs)?,
            pending_max_bytes: parse_num("IMAGES_PENDING_MAX_BYTES", env("IMAGES_PENDING_MAX_BYTES"), d.pending_max_bytes)?,
            cache_bytes: parse_num("IMAGE_CACHE_BYTES", env("IMAGE_CACHE_BYTES"), d.cache_bytes)?,
            readers: parse_num("IMAGE_READERS", env("IMAGE_READERS"), d.readers)?,
        };
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if !(1024..=crate::images::MAX_PICTURE_BLOB_BYTES as usize).contains(&self.max_bytes) {
            anyhow::bail!("IMAGE_MAX_BYTES={} must be between 1024 and 33554432 (32 MiB)", self.max_bytes);
        }
        if !(1024..=self.max_bytes).contains(&self.max_thumb_bytes) {
            anyhow::bail!("IMAGE_THUMB_MAX_BYTES={} must be between 1024 and IMAGE_MAX_BYTES", self.max_thumb_bytes);
        }
        if !(1..=1000).contains(&self.max_per_recipe) {
            anyhow::bail!("IMAGE_MAX_PER_RECIPE={} must be between 1 and 1000", self.max_per_recipe);
        }
        if self.pending_ttl_secs < 60 {
            anyhow::bail!("IMAGES_PENDING_TTL_SECS={} must be at least 60", self.pending_ttl_secs);
        }
        if self.pending_max_bytes < (self.max_bytes + self.max_thumb_bytes) as u64 {
            anyhow::bail!("IMAGES_PENDING_MAX_BYTES={} must hold at least one picture and its thumbnail", self.pending_max_bytes);
        }
        if let Some(d) = &self.pending_dir
            && !d.is_absolute()
        {
            anyhow::bail!("IMAGES_PENDING_DIR={} must be an absolute path", d.display());
        }
        if self.cache_bytes > 1 << 30 {
            anyhow::bail!("IMAGE_CACHE_BYTES={} must be at most 1073741824 (1 GiB; 0 turns the cache off)", self.cache_bytes);
        }
        if !(1..=16).contains(&self.readers) {
            anyhow::bail!("IMAGE_READERS={} must be between 1 and 16", self.readers);
        }
        Ok(())
    }

    /// Body limit of `POST /api/images`: picture and thumbnail in base64 plus 16 KiB.
    pub fn upload_body_limit(&self) -> usize {
        (self.max_bytes + self.max_thumb_bytes).div_ceil(3) * 4 + 16 * 1024
    }

    /// The `images` object of `GET /api/me`.
    pub fn features(&self) -> serde_json::Value {
        serde_json::json!({
            "max_bytes": self.max_bytes,
            "max_thumb_bytes": self.max_thumb_bytes,
            "max_per_recipe": self.max_per_recipe,
            "types": ["image/jpeg", "image/png", "image/webp"],
        })
    }
}

// ----- picture generation (POST /api/images/generate) -----------------------------------------

/// "Create a picture with AI" (docs/IMAGES.md, "Pictures made by AI"). The feature is off
/// unless `IMAGE_GEN_BASE_URL` is set; then `IMAGE_GEN_MODEL` is required.
#[derive(Clone, PartialEq, Eq)]
pub struct ImageGenConfig {
    /// `IMAGE_GEN_BASE_URL`: OpenAI-compatible base URL, usually ending in `/v1` (unset: off).
    pub base_url: Option<String>,
    /// `IMAGE_GEN_MODEL`: model name sent in the request.
    pub model: Option<String>,
    /// `IMAGE_GEN_SIZE` (default 1024x1024): `size` sent in the request.
    pub width: u32,
    pub height: u32,
    /// `IMAGE_GEN_TIMEOUT_SECS` (default 300): one generation request.
    pub timeout_secs: u64,
    /// Bearer token read from `IMAGE_GEN_API_KEY_FILE` (never logged).
    pub api_key: Option<String>,
    /// `IMAGE_GEN_MAX_CONCURRENT` (default 1): generations at once; more answer 429 `busy`.
    pub max_concurrent: usize,
}

impl std::fmt::Debug for ImageGenConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageGenConfig")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("size", &self.size())
            .field("timeout_secs", &self.timeout_secs)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("max_concurrent", &self.max_concurrent)
            .finish()
    }
}

impl Default for ImageGenConfig {
    fn default() -> Self {
        Self { base_url: None, model: None, width: 1024, height: 1024, timeout_secs: 300, api_key: None, max_concurrent: 1 }
    }
}

/// Parse `IMAGE_GEN_SIZE` (`WxH`, each side 256..=2048).
pub fn parse_image_size(s: &str) -> anyhow::Result<(u32, u32)> {
    let bad = || anyhow::anyhow!("IMAGE_GEN_SIZE={s:?} must be WIDTHxHEIGHT, each between 256 and 2048 (for example 1024x1024)");
    let (w, h) = s.trim().split_once(['x', 'X']).ok_or_else(bad)?;
    let w: u32 = w.trim().parse().map_err(|_| bad())?;
    let h: u32 = h.trim().parse().map_err(|_| bad())?;
    if !(256..=2048).contains(&w) || !(256..=2048).contains(&h) {
        return Err(bad());
    }
    Ok((w, h))
}

impl ImageGenConfig {
    /// Read the settings through `get` (the loaded settings in production; a map in tests)
    /// and validate them. The loader hands the key over as `IMAGE_GEN_API_KEY`, already read
    /// from its file; a lookup that names `IMAGE_GEN_API_KEY_FILE` itself has the file read
    /// here. Either way a missing or empty file is a startup error rather than a failure at
    /// the first generation.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let d = Self::default();
        let get = |k: &str| get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let (width, height) = match get("IMAGE_GEN_SIZE") {
            Some(s) => parse_image_size(&s)?,
            None => (d.width, d.height),
        };
        let api_key = match (get("IMAGE_GEN_API_KEY"), get("IMAGE_GEN_API_KEY_FILE")) {
            (Some(key), _) => Some(key),
            (None, None) => None,
            (None, Some(path)) => {
                let s = std::fs::read_to_string(&path).map_err(|e| anyhow::anyhow!("IMAGE_GEN_API_KEY_FILE={path}: cannot read the file ({})", e.kind()))?;
                let s = s.trim().to_string();
                if s.is_empty() {
                    anyhow::bail!("IMAGE_GEN_API_KEY_FILE={path} is empty");
                }
                Some(s)
            }
        };
        let c = Self {
            base_url: get("IMAGE_GEN_BASE_URL").map(|u| u.trim_end_matches('/').to_string()),
            model: get("IMAGE_GEN_MODEL"),
            width,
            height,
            timeout_secs: parse_num("IMAGE_GEN_TIMEOUT_SECS", get("IMAGE_GEN_TIMEOUT_SECS"), d.timeout_secs)?,
            api_key,
            max_concurrent: parse_num("IMAGE_GEN_MAX_CONCURRENT", get("IMAGE_GEN_MAX_CONCURRENT"), d.max_concurrent)?,
        };
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        if !(1..=3600).contains(&self.timeout_secs) {
            anyhow::bail!("IMAGE_GEN_TIMEOUT_SECS={} must be between 1 and 3600", self.timeout_secs);
        }
        if !(1..=16).contains(&self.max_concurrent) {
            anyhow::bail!("IMAGE_GEN_MAX_CONCURRENT={} must be between 1 and 16", self.max_concurrent);
        }
        if !(256..=2048).contains(&self.width) || !(256..=2048).contains(&self.height) {
            anyhow::bail!("IMAGE_GEN_SIZE={} must have each side between 256 and 2048", self.size());
        }
        let Some(base) = &self.base_url else {
            if self.model.is_some() {
                anyhow::bail!("IMAGE_GEN_MODEL is set but IMAGE_GEN_BASE_URL is not; set both to turn on pictures made by AI, or neither");
            }
            return Ok(());
        };
        let u = url::Url::parse(base).map_err(|_| anyhow::anyhow!("IMAGE_GEN_BASE_URL={base:?} is not a URL (expected e.g. http://host:8080/v1)"))?;
        if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
            anyhow::bail!("IMAGE_GEN_BASE_URL={base:?} must be an http:// or https:// URL with a host");
        }
        if !u.username().is_empty() || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
            anyhow::bail!("IMAGE_GEN_BASE_URL must not carry credentials, a query or a fragment (use IMAGE_GEN_API_KEY_FILE for a token)");
        }
        if self.model.as_deref().is_none_or(|m| m.trim().is_empty()) {
            anyhow::bail!("IMAGE_GEN_MODEL is required when IMAGE_GEN_BASE_URL is set");
        }
        Ok(())
    }

    /// Is the feature configured (base URL and model)?
    pub fn enabled(&self) -> bool {
        self.base_url.is_some() && self.model.is_some()
    }

    /// The `size` value sent in the request (`WxH`).
    pub fn size(&self) -> String {
        format!("{}x{}", self.width, self.height)
    }
}

// ----- recipe drafts (POST /api/recipes/draft) ----------------------------------------------

/// Limits of `POST /api/recipes/draft` (docs/DRAFTS.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftConfig {
    /// `DRAFT_MAX_IMAGES` (default 4): pictures per picture draft.
    pub max_images: usize,
    /// `DRAFT_MAX_IMAGE_BYTES` (default 6 MiB): largest picture, decoded.
    pub max_image_bytes: usize,
    /// `DRAFT_MAX_TEXT_CHARS` (default 60000): longest pasted text; also the cap of the
    /// readable text taken from a page without structured recipe data.
    pub max_text_chars: usize,
    /// `DRAFT_FETCH_MAX_BYTES` (default 2 MiB): largest page body read.
    pub fetch_max_bytes: usize,
    /// `DRAFT_FETCH_TIMEOUT_SECS` (default 15): time limit of one page fetch, redirects included.
    pub fetch_timeout_secs: u64,
    /// `DRAFT_URL_ALLOW_PRIVATE` (default false): allow fetching from private, loopback and
    /// link-local addresses.
    pub url_allow_private: bool,
    /// `DRAFT_VIDEO_YTDLP` (default unset): absolute path of the `yt-dlp` program. Unset or
    /// empty: video links are off. Not run at start-up; only checked to be absolute.
    pub video_ytdlp: Option<std::path::PathBuf>,
    /// `DRAFT_VIDEO_TIMEOUT_SECS` (default 90): time limit of one yt-dlp run.
    pub video_timeout_secs: u64,
    /// `DRAFT_VIDEO_MAX_COMMENTS` (default 20): top-level comments asked for (0 = no comments,
    /// so no pinned comment either).
    pub video_max_comments: usize,
    /// `DRAFT_VIDEO_SUB_LANGS` (default `en.*,en,-live_chat`): yt-dlp `--sub-langs` value.
    pub video_sub_langs: String,
    /// `DRAFT_VIDEO_MAX_CONCURRENT` (default 2, 1 to 16): yt-dlp runs at the same time; one
    /// more video request (not answered from the cache) gets 429 `busy` with `Retry-After`.
    pub video_max_concurrent: usize,
    /// `DRAFT_VIDEO_YTDLP_UPDATES` (default `managed`): `managed` lets administrators install
    /// newer yt-dlp releases from Settings into `<data directory>/tools/yt-dlp`; `external`
    /// always runs `video_ytdlp` and only shows its version (src/ytdlp.rs).
    pub video_ytdlp_updates: crate::ytdlp::UpdateMode,
    /// `DRAFT_VIDEO_YTDLP_CHECK` (default `off`): how often the server asks GitHub for the
    /// latest yt-dlp release by itself (`off`, `daily`, `weekly`). A live setting.
    pub video_ytdlp_check: crate::ytdlp::CheckEvery,
    /// `DRAFT_VIDEO_YTDLP_EXTRA_KEY` (default unset): absolute path of a file with one more
    /// OpenPGP public key a yt-dlp release's checksum file may be signed with, besides yt-dlp's
    /// release key built into Simmer (src/ytdlp/signature.rs). Read at every update; a file that
    /// cannot be used is a warning at start and refuses every update.
    pub video_ytdlp_extra_key: Option<std::path::PathBuf>,
}

impl Default for DraftConfig {
    fn default() -> Self {
        Self {
            max_images: 4,
            max_image_bytes: 6 * 1024 * 1024,
            max_text_chars: 60_000,
            fetch_max_bytes: 2 * 1024 * 1024,
            fetch_timeout_secs: 15,
            url_allow_private: false,
            video_ytdlp: None,
            video_timeout_secs: 90,
            video_max_comments: 20,
            video_sub_langs: "en.*,en,-live_chat".to_string(),
            video_max_concurrent: 2,
            video_ytdlp_updates: crate::ytdlp::UpdateMode::Managed,
            video_ytdlp_check: crate::ytdlp::CheckEvery::Off,
            video_ytdlp_extra_key: None,
        }
    }
}

impl DraftConfig {
    pub fn from_lookup(env: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let d = Self::default();
        let c = Self {
            max_images: parse_num("DRAFT_MAX_IMAGES", env("DRAFT_MAX_IMAGES"), d.max_images)?,
            max_image_bytes: parse_num("DRAFT_MAX_IMAGE_BYTES", env("DRAFT_MAX_IMAGE_BYTES"), d.max_image_bytes)?,
            max_text_chars: parse_num("DRAFT_MAX_TEXT_CHARS", env("DRAFT_MAX_TEXT_CHARS"), d.max_text_chars)?,
            fetch_max_bytes: parse_num("DRAFT_FETCH_MAX_BYTES", env("DRAFT_FETCH_MAX_BYTES"), d.fetch_max_bytes)?,
            fetch_timeout_secs: parse_num("DRAFT_FETCH_TIMEOUT_SECS", env("DRAFT_FETCH_TIMEOUT_SECS"), d.fetch_timeout_secs)?,
            url_allow_private: parse_bool("DRAFT_URL_ALLOW_PRIVATE", env("DRAFT_URL_ALLOW_PRIVATE"))?,
            video_ytdlp: env("DRAFT_VIDEO_YTDLP").map(|v| std::path::PathBuf::from(v.trim())),
            video_timeout_secs: parse_num("DRAFT_VIDEO_TIMEOUT_SECS", env("DRAFT_VIDEO_TIMEOUT_SECS"), d.video_timeout_secs)?,
            video_max_comments: parse_num("DRAFT_VIDEO_MAX_COMMENTS", env("DRAFT_VIDEO_MAX_COMMENTS"), d.video_max_comments)?,
            video_sub_langs: env("DRAFT_VIDEO_SUB_LANGS").map(|v| v.trim().to_string()).unwrap_or(d.video_sub_langs),
            video_max_concurrent: parse_num("DRAFT_VIDEO_MAX_CONCURRENT", env("DRAFT_VIDEO_MAX_CONCURRENT"), d.video_max_concurrent)?,
            video_ytdlp_updates: match env("DRAFT_VIDEO_YTDLP_UPDATES") {
                None => d.video_ytdlp_updates,
                Some(v) => crate::ytdlp::UpdateMode::parse(&v).ok_or_else(|| anyhow::anyhow!("DRAFT_VIDEO_YTDLP_UPDATES={:?} must be managed or external", v.trim()))?,
            },
            video_ytdlp_check: match env("DRAFT_VIDEO_YTDLP_CHECK") {
                None => d.video_ytdlp_check,
                Some(v) => crate::ytdlp::CheckEvery::parse(&v).ok_or_else(|| anyhow::anyhow!("DRAFT_VIDEO_YTDLP_CHECK={:?} must be off, daily or weekly", v.trim()))?,
            },
            video_ytdlp_extra_key: env("DRAFT_VIDEO_YTDLP_EXTRA_KEY").map(|v| std::path::PathBuf::from(v.trim())).filter(|p| !p.as_os_str().is_empty()),
        };
        c.validate()?;
        Ok(c)
    }

    /// Reject values that would make the route unusable or its body limit absurd.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !(1..=16).contains(&self.max_images) {
            anyhow::bail!("DRAFT_MAX_IMAGES={} must be between 1 and 16", self.max_images);
        }
        if !(1024..=32 * 1024 * 1024).contains(&self.max_image_bytes) {
            anyhow::bail!("DRAFT_MAX_IMAGE_BYTES={} must be between 1024 and 33554432 (32 MiB)", self.max_image_bytes);
        }
        if !(100..=1_000_000).contains(&self.max_text_chars) {
            anyhow::bail!("DRAFT_MAX_TEXT_CHARS={} must be between 100 and 1000000", self.max_text_chars);
        }
        if !(1024..=64 * 1024 * 1024).contains(&self.fetch_max_bytes) {
            anyhow::bail!("DRAFT_FETCH_MAX_BYTES={} must be between 1024 and 67108864 (64 MiB)", self.fetch_max_bytes);
        }
        if !(1..=300).contains(&self.fetch_timeout_secs) {
            anyhow::bail!("DRAFT_FETCH_TIMEOUT_SECS={} must be between 1 and 300", self.fetch_timeout_secs);
        }
        if let Some(p) = &self.video_ytdlp {
            if !p.is_absolute() {
                anyhow::bail!("DRAFT_VIDEO_YTDLP={:?} must be an absolute path", p.display().to_string());
            }
        }
        if let Some(p) = &self.video_ytdlp_extra_key
            && !p.is_absolute()
        {
            anyhow::bail!("DRAFT_VIDEO_YTDLP_EXTRA_KEY={:?} must be an absolute path", p.display().to_string());
        }
        if !(5..=600).contains(&self.video_timeout_secs) {
            anyhow::bail!("DRAFT_VIDEO_TIMEOUT_SECS={} must be between 5 and 600", self.video_timeout_secs);
        }
        if self.video_max_comments > 200 {
            anyhow::bail!("DRAFT_VIDEO_MAX_COMMENTS={} must be between 0 and 200", self.video_max_comments);
        }
        if !(1..=16).contains(&self.video_max_concurrent) {
            anyhow::bail!("DRAFT_VIDEO_MAX_CONCURRENT={} must be between 1 and 16", self.video_max_concurrent);
        }
        let langs = &self.video_sub_langs;
        if langs.is_empty() || langs.len() > 100 || !langs.bytes().all(|b| b.is_ascii_alphanumeric() || b".*,_-".contains(&b)) {
            anyhow::bail!("DRAFT_VIDEO_SUB_LANGS={langs:?} must be 1 to 100 characters of A-Z a-z 0-9 . * , _ -");
        }
        Ok(())
    }

    /// Body limit of `POST /api/recipes/draft`: every picture at its largest in base64
    /// (4 bytes per 3), or the longest text with every character JSON-escaped, plus 64 KiB
    /// for the JSON around it. Other routes keep their own limits.
    pub fn body_limit(&self) -> usize {
        let images = self.max_images * self.max_image_bytes.div_ceil(3) * 4;
        let text = self.max_text_chars * 12;
        images.max(text) + 64 * 1024
    }
}

// ----- HTTPS / proxy / authorization / import limits ---------------------------------------
//
// Everything here defaults to the behaviour of the plain-HTTP deployment: no canonical
// origin, no Secure cookie, no trusted proxy, login allowed over HTTP, any posixAccount
// under the users base may log in. See deploy/simmer.env.example and
// docs/HTTPS_ROLLOUT.md.

/// An IP address or CIDR block, e.g. `127.0.0.1`, `10.0.0.0/8`, `::1`, `fd7a:115c:a1e0::/48`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpNet {
    addr: std::net::IpAddr,
    prefix: u8,
}

impl IpNet {
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        let (a, p) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let addr: std::net::IpAddr = a.parse().map_err(|_| format!("{s:?} is not an IP address or CIDR"))?;
        let addr = addr.to_canonical();
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let prefix = match p {
            Some(p) => p.parse::<u8>().ok().filter(|p| *p <= max).ok_or_else(|| format!("{s:?} has an invalid prefix length"))?,
            None => max,
        };
        Ok(Self { addr, prefix })
    }

    pub fn contains(&self, ip: &std::net::IpAddr) -> bool {
        use std::net::IpAddr;
        match (self.addr, ip.to_canonical()) {
            (IpAddr::V4(n), IpAddr::V4(a)) => {
                let mask = if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix as u32) };
                (u32::from(n) & mask) == (u32::from(a) & mask)
            }
            (IpAddr::V6(n), IpAddr::V6(a)) => {
                let mask = if self.prefix == 0 { 0 } else { u128::MAX << (128 - self.prefix as u32) };
                (u128::from(n) & mask) == (u128::from(a) & mask)
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SecurityConfig {
    /// Canonical external origin, e.g. `https://recipes.example` (scheme://host[:port], no path).
    /// When set, cookie-authenticated writes must carry a matching `Origin` (or `Referer`).
    pub public_origin: Option<String>,
    /// Add `Secure` to the session cookie.
    pub cookie_secure: bool,
    /// Direct peers whose `X-Forwarded-For` / `X-Forwarded-Proto` are believed.
    pub trusted_proxies: Vec<IpNet>,
    /// Refuse `POST /api/login` unless it came through a trusted proxy with `X-Forwarded-Proto: https`.
    pub require_https_login: bool,
    /// DN of a group whose members may log in (posixGroup `memberUid`, or `member`/`uniqueMember` DNs).
    pub ldap_allowed_group: Option<String>,
    /// Explicit uid allow-list (lowercase).
    pub ldap_allowed_users: Vec<String>,
    /// DN of a group whose members get the `admin` flag.
    pub ldap_admin_group: Option<String>,
    /// uids that get the `admin` flag (lowercase).
    pub admin_users: Vec<String>,
    /// How often an existing session's allow-list/group membership is re-checked.
    pub authz_recheck_secs: u64,
    /// Import limits (JSON, multipart, server directory).
    pub import_max_files: usize,
    pub import_max_file_bytes: usize,
    pub import_max_total_bytes: usize,
    /// Import of an archive or of loose files (docs/BACKUP.md): the largest upload as it is
    /// sent, the most bytes read out of its archives, the most entries in one archive, and
    /// how long an upload waits for its apply step.
    pub import_upload_max_bytes: u64,
    pub import_unpacked_max_bytes: u64,
    pub import_archive_max_entries: usize,
    pub import_staging_ttl_secs: u64,
    /// Import from a git repository: the time limit of the clone (`IMPORT_GIT_TIMEOUT_SECS`)
    /// and whether private addresses may be reached (`IMPORT_GIT_ALLOW_PRIVATE`).
    pub import_git_timeout_secs: u64,
    pub import_git_allow_private: bool,
    /// Import from web addresses: most addresses in one batch (`IMPORT_URLS_MAX`).
    pub import_urls_max: usize,
    /// Largest `.cook` blob the indexer reads (`INDEX_MAX_FILE_BYTES`); checked from the blob
    /// size before reading, larger files get an index diagnostic instead of a row.
    pub index_max_file_bytes: u64,
    /// Largest recipe text the API accepts for preview (authenticated), create, update and
    /// import (`MAX_RECIPE_BYTES`, default 1 MiB). Checked before the text is parsed. Must
    /// leave room under `INDEX_MAX_FILE_BYTES` (the API never accepts what the indexer
    /// would refuse; a create adds an `id` line).
    pub max_recipe_bytes: usize,
    /// Body and text limit of an anonymous `POST /api/recipes/preview` (`PREVIEW_MAX_BYTES`,
    /// default 256 KiB). Logged-in and bearer callers get `MAX_RECIPE_BYTES`.
    pub preview_max_bytes: usize,
    /// Anonymous previews parsed at the same time (`PREVIEW_MAX_CONCURRENT`, default 2);
    /// more get 429 with `Retry-After` instead of queueing.
    pub preview_max_concurrent: usize,
    /// Origins allowed to read the API cross-origin (`CORS_ALLOWED_ORIGINS`, comma separated
    /// `scheme://host[:port]`). Empty (the default): no cross-origin access at all.
    /// Credentials are never allowed cross-origin.
    pub cors_allowed_origins: Vec<String>,
    /// Extra `Host` header values accepted when `PUBLIC_ORIGIN` is set (`ALLOWED_HOSTS`,
    /// comma separated `host` or `host:port`; a bare host matches any port).
    pub allowed_hosts: Vec<String>,
    /// Origins whose pages may show the web UI in a frame (`FRAME_ORIGINS`, `scheme://host[:port]`,
    /// normalised by [`normalize_frame_origin`], at most [`MAX_FRAME_ORIGINS`]). Empty (the
    /// default): no framing. Only the page's `frame-ancestors` follows it
    /// ([`crate::security_headers::page_csp`]).
    pub frame_origins: Vec<String>,
    /// Caller identity of the `mcp-stdio` process (`MCP_STDIO_ACTOR`, default
    /// `stdio:<unix user>`), for commit attribution. Read it with
    /// [`crate::service::AppService::stdio_actor`].
    pub stdio_actor: String,
}

/// `stdio:<name of the effective unix user>` (falls back to `stdio:uid<N>` or `stdio:unknown`).
pub fn default_stdio_actor() -> String {
    format!("stdio:{}", unix_user_name().unwrap_or_else(|| "unknown".into()))
}

/// Name of the effective user, from /etc/passwd by the uid of this process (not from `$USER`,
/// which `runuser -m` keeps from the caller).
pub fn unix_user_name() -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let uid = std::fs::metadata("/proc/self").ok()?.uid();
    let passwd = std::fs::read_to_string("/etc/passwd").unwrap_or_default();
    passwd
        .lines()
        .find_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.len() > 2 && f[2] == uid.to_string()).then(|| f[0].to_string())
        })
        .or_else(|| Some(format!("uid{uid}")))
}

/// One line, no control characters, at most 200 bytes.
fn clean_actor(s: &str) -> String {
    let one: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut one = one.split_whitespace().collect::<Vec<_>>().join(" ");
    while one.len() > 200 {
        one.pop();
    }
    one
}

/// Default of `MAX_RECIPE_BYTES` and `IMPORT_MAX_FILE_BYTES`: 1 MiB.
pub const DEFAULT_MAX_RECIPE_BYTES: usize = 1024 * 1024;
/// Room a create needs under `INDEX_MAX_FILE_BYTES` beyond `MAX_RECIPE_BYTES` (the `id`
/// line and front matter fences it may add).
pub const RECIPE_SIZE_HEADROOM: usize = 4096;

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            public_origin: None,
            cookie_secure: false,
            trusted_proxies: vec![],
            require_https_login: false,
            ldap_allowed_group: None,
            ldap_allowed_users: vec![],
            ldap_admin_group: None,
            admin_users: vec![],
            authz_recheck_secs: 15 * 60,
            import_max_files: 2000,
            import_max_file_bytes: DEFAULT_MAX_RECIPE_BYTES,
            import_max_total_bytes: 20_000_000,
            import_upload_max_bytes: 536_870_912,
            import_unpacked_max_bytes: 1_073_741_824,
            import_archive_max_entries: 20_000,
            import_staging_ttl_secs: 3600,
            import_git_timeout_secs: 120,
            import_git_allow_private: false,
            import_urls_max: 50,
            index_max_file_bytes: 4_000_000,
            max_recipe_bytes: DEFAULT_MAX_RECIPE_BYTES,
            preview_max_bytes: 256 * 1024,
            preview_max_concurrent: 2,
            cors_allowed_origins: vec![],
            allowed_hosts: vec![],
            frame_origins: vec![],
            stdio_actor: default_stdio_actor(),
        }
    }
}

pub(crate) fn parse_bool(name: &str, v: Option<String>) -> anyhow::Result<bool> {
    match v.map(|v| v.trim().to_ascii_lowercase()) {
        None => Ok(false),
        Some(v) if matches!(v.as_str(), "1" | "true" | "yes" | "on") => Ok(true),
        Some(v) if matches!(v.as_str(), "0" | "false" | "no" | "off") => Ok(false),
        Some(v) => anyhow::bail!("{name}={v:?} is not a boolean (use true or false)"),
    }
}

pub(crate) fn parse_list(v: Option<String>) -> Vec<String> {
    v.unwrap_or_default().split([',', ' ', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

pub(crate) fn parse_num<T: std::str::FromStr>(name: &str, v: Option<String>, default: T) -> anyhow::Result<T> {
    match v {
        None => Ok(default),
        Some(v) => v.trim().parse().map_err(|_| anyhow::anyhow!("{name}={v:?} is not a number")),
    }
}

/// As [`parse_num`], and zero is refused.
fn parse_positive(name: &str, v: Option<String>, default: usize) -> anyhow::Result<usize> {
    match parse_num(name, v, default)? {
        0 => anyhow::bail!("{name} must be at least 1"),
        n => Ok(n),
    }
}

/// `host[:port]` or `[v6][:port]` -> (host, port).
fn split_host_port(s: &str) -> (&str, Option<&str>) {
    if let Some(rest) = s.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((h, tail)) => (h, tail.strip_prefix(':').filter(|p| !p.is_empty())),
            None => (s, None),
        };
    }
    match s.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, Some(p)),
        _ => (s, None),
    }
}

/// Normalise `scheme://host[:port]` (lowercase, no trailing slash); reject paths, queries, userinfo.
pub fn normalize_origin(s: &str) -> Result<String, String> {
    let s = s.trim().trim_end_matches('/');
    let lower = s.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .ok_or_else(|| format!("PUBLIC_ORIGIN {s:?} must start with https:// or http://"))?;
    if rest.is_empty() || rest.contains(['/', '?', '#', '@', ' ']) {
        return Err(format!("PUBLIC_ORIGIN {s:?} must be scheme://host[:port] with no path, query or user info"));
    }
    Ok(lower)
}

/// Most entries of `FRAME_ORIGINS`.
pub const MAX_FRAME_ORIGINS: usize = 20;

/// One entry of `FRAME_ORIGINS`: `http://` or `https://`, a host name, an IPv4 address or a
/// bracketed IPv6 address, and an optional port; lower-cased, a trailing `/` dropped. Nothing
/// else: no path, query, fragment or user info, no `*`, no CSP keyword, and no character that
/// could end the entry inside the `Content-Security-Policy` header (space, `;`, `,`, quotes),
/// since the entry is written into that header as it is.
pub fn normalize_frame_origin(entry: &str) -> Result<String, String> {
    let bad = |why: &str| Err(format!("FRAME_ORIGINS entry {entry:?} {why}"));
    let lower = entry.to_ascii_lowercase();
    let Some((scheme, rest)) = lower.strip_prefix("https://").map(|r| ("https://", r)).or_else(|| lower.strip_prefix("http://").map(|r| ("http://", r))) else {
        return bad("must start with https:// or http:// (scheme://host[:port], for example https://dashboard.example.org)");
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains('*') {
        return bad("may not hold `*`: name each site");
    }
    if rest.contains(['/', '?', '#', '@']) {
        return bad("must be scheme://host[:port] with no path, query or user info");
    }
    let (host, port) = match rest.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((h, tail)) if !h.is_empty() && h.bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.') => match tail {
                "" => (rest, None),
                t => match t.strip_prefix(':') {
                    Some(p) => (&rest[..h.len() + 2], Some(p)),
                    None => return bad("must be scheme://host[:port]"),
                },
            },
            _ => return bad("has an IPv6 address that is not written as [address]"),
        },
        None => match rest.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (rest, None),
        },
    };
    let label_ok = |l: &str| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if !host.starts_with('[') && (host.is_empty() || host.len() > 253 || !host.split('.').all(label_ok)) {
        return bad("has no valid host name (letters, digits, dots and hyphens only; no spaces, quotes, commas or semicolons)");
    }
    if let Some(p) = port
        && (p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) || p.parse::<u32>().map_or(true, |n| n == 0 || n > 65535))
    {
        return bad("has a port that is not a number from 1 to 65535");
    }
    Ok(format!("{scheme}{rest}"))
}

/// `FRAME_ORIGINS`: each entry by [`normalize_frame_origin`], repeats dropped, at most [`MAX_FRAME_ORIGINS`].
fn parse_frame_origins(v: Option<String>) -> anyhow::Result<Vec<String>> {
    let mut out: Vec<String> = vec![];
    for e in parse_list(v) {
        let o = normalize_frame_origin(&e).map_err(|m| anyhow::anyhow!(m))?;
        if !out.contains(&o) {
            out.push(o);
        }
    }
    if out.len() > MAX_FRAME_ORIGINS {
        anyhow::bail!("FRAME_ORIGINS lists {} sites; at most {MAX_FRAME_ORIGINS} are allowed", out.len());
    }
    Ok(out)
}

impl SecurityConfig {
    /// Read and validate the settings; the caller reports [`Self::warnings`].
    pub fn from_lookup(env: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let d = Self::default();
        let trusted_proxies = parse_list(env("TRUSTED_PROXIES"))
            .iter()
            .map(|s| IpNet::parse(s).map_err(|e| anyhow::anyhow!("TRUSTED_PROXIES: {e}")))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let lower = |v: Vec<String>| v.into_iter().map(|u| u.to_ascii_lowercase()).collect::<Vec<_>>();
        let c = Self {
            public_origin: env("PUBLIC_ORIGIN").map(|o| normalize_origin(&o)).transpose().map_err(|e| anyhow::anyhow!(e))?,
            cookie_secure: parse_bool("COOKIE_SECURE", env("COOKIE_SECURE"))?,
            trusted_proxies,
            require_https_login: parse_bool("REQUIRE_HTTPS_LOGIN", env("REQUIRE_HTTPS_LOGIN"))?,
            ldap_allowed_group: env("LDAP_ALLOWED_GROUP").map(|s| s.trim().to_string()),
            ldap_allowed_users: lower(parse_list(env("LDAP_ALLOWED_USERS"))),
            ldap_admin_group: env("LDAP_ADMIN_GROUP").map(|s| s.trim().to_string()),
            admin_users: lower(parse_list(env("ADMIN_USERS"))),
            authz_recheck_secs: parse_num("AUTHZ_RECHECK_SECS", env("AUTHZ_RECHECK_SECS"), d.authz_recheck_secs)?,
            import_max_files: parse_num("IMPORT_MAX_FILES", env("IMPORT_MAX_FILES"), d.import_max_files)?,
            import_max_file_bytes: parse_num("IMPORT_MAX_FILE_BYTES", env("IMPORT_MAX_FILE_BYTES"), d.import_max_file_bytes)?,
            import_max_total_bytes: parse_num("IMPORT_MAX_TOTAL_BYTES", env("IMPORT_MAX_TOTAL_BYTES"), d.import_max_total_bytes)?,
            import_upload_max_bytes: parse_num("IMPORT_UPLOAD_MAX_BYTES", env("IMPORT_UPLOAD_MAX_BYTES"), d.import_upload_max_bytes)?,
            import_unpacked_max_bytes: parse_num("IMPORT_UNPACKED_MAX_BYTES", env("IMPORT_UNPACKED_MAX_BYTES"), d.import_unpacked_max_bytes)?,
            import_archive_max_entries: parse_num("IMPORT_ARCHIVE_MAX_ENTRIES", env("IMPORT_ARCHIVE_MAX_ENTRIES"), d.import_archive_max_entries)?,
            import_staging_ttl_secs: parse_num("IMPORT_STAGING_TTL_SECS", env("IMPORT_STAGING_TTL_SECS"), d.import_staging_ttl_secs)?,
            import_git_timeout_secs: parse_num("IMPORT_GIT_TIMEOUT_SECS", env("IMPORT_GIT_TIMEOUT_SECS"), d.import_git_timeout_secs)?,
            import_git_allow_private: parse_bool("IMPORT_GIT_ALLOW_PRIVATE", env("IMPORT_GIT_ALLOW_PRIVATE"))?,
            import_urls_max: parse_num("IMPORT_URLS_MAX", env("IMPORT_URLS_MAX"), d.import_urls_max)?,
            index_max_file_bytes: parse_num("INDEX_MAX_FILE_BYTES", env("INDEX_MAX_FILE_BYTES"), d.index_max_file_bytes)?,
            max_recipe_bytes: parse_num("MAX_RECIPE_BYTES", env("MAX_RECIPE_BYTES"), d.max_recipe_bytes)?,
            preview_max_bytes: parse_num("PREVIEW_MAX_BYTES", env("PREVIEW_MAX_BYTES"), d.preview_max_bytes)?,
            preview_max_concurrent: parse_num("PREVIEW_MAX_CONCURRENT", env("PREVIEW_MAX_CONCURRENT"), d.preview_max_concurrent)?,
            cors_allowed_origins: parse_list(env("CORS_ALLOWED_ORIGINS"))
                .iter()
                .map(|o| {
                    if o == "*" {
                        return Err(anyhow::anyhow!("CORS_ALLOWED_ORIGINS may not be `*`; list the origins that may read the API"));
                    }
                    normalize_origin(o).map_err(|e| anyhow::anyhow!("CORS_ALLOWED_ORIGINS: {e}"))
                })
                .collect::<anyhow::Result<Vec<_>>>()?,
            allowed_hosts: parse_list(env("ALLOWED_HOSTS")).into_iter().map(|h| h.to_ascii_lowercase()).collect(),
            frame_origins: parse_frame_origins(env("FRAME_ORIGINS"))?,
            stdio_actor: env("MCP_STDIO_ACTOR").map(|a| clean_actor(&a)).filter(|a| !a.is_empty()).unwrap_or(d.stdio_actor),
        };
        c.validate()?;
        Ok(c)
    }

    /// Reject inconsistent combinations at startup.
    pub fn validate(&self) -> anyhow::Result<()> {
        let https_origin = self.public_origin.as_deref().is_some_and(|o| o.starts_with("https://"));
        if self.cookie_secure && !https_origin {
            anyhow::bail!(
                "COOKIE_SECURE=true needs PUBLIC_ORIGIN set to an https:// origin (a Secure cookie on a plain-HTTP origin makes login silently fail)"
            );
        }
        if self.require_https_login && self.trusted_proxies.is_empty() {
            anyhow::bail!("REQUIRE_HTTPS_LOGIN=true needs TRUSTED_PROXIES (only a trusted proxy can vouch for X-Forwarded-Proto: https); otherwise every login is refused");
        }
        if self.require_https_login && self.public_origin.is_some() && !https_origin {
            anyhow::bail!("REQUIRE_HTTPS_LOGIN=true conflicts with an http:// PUBLIC_ORIGIN");
        }
        for (name, dn) in [("LDAP_ALLOWED_GROUP", &self.ldap_allowed_group), ("LDAP_ADMIN_GROUP", &self.ldap_admin_group)] {
            if let Some(dn) = dn
                && !dn.contains('=')
            {
                anyhow::bail!("{name}={dn:?} does not look like a DN (expected e.g. cn=recipes,ou=groups,dc=example,dc=org)");
            }
        }
        for u in self.ldap_allowed_users.iter().chain(self.admin_users.iter()) {
            if !crate::auth::valid_uid(u) {
                anyhow::bail!("{u:?} in LDAP_ALLOWED_USERS/ADMIN_USERS is not a valid uid");
            }
        }
        if self.authz_recheck_secs == 0 {
            anyhow::bail!("AUTHZ_RECHECK_SECS must be at least 1");
        }
        if self.import_max_files == 0 || self.import_max_file_bytes == 0 || self.import_max_total_bytes < self.import_max_file_bytes {
            anyhow::bail!("IMPORT_MAX_FILES and IMPORT_MAX_FILE_BYTES must be > 0 and IMPORT_MAX_TOTAL_BYTES >= IMPORT_MAX_FILE_BYTES");
        }
        if self.import_upload_max_bytes == 0 || self.import_unpacked_max_bytes == 0 || self.import_archive_max_entries == 0 {
            anyhow::bail!("IMPORT_UPLOAD_MAX_BYTES, IMPORT_UNPACKED_MAX_BYTES and IMPORT_ARCHIVE_MAX_ENTRIES must be > 0");
        }
        if self.import_git_timeout_secs == 0 {
            anyhow::bail!("IMPORT_GIT_TIMEOUT_SECS must be at least 1");
        }
        if self.import_urls_max == 0 || self.import_urls_max > 1000 {
            anyhow::bail!("IMPORT_URLS_MAX={} must be between 1 and 1000", self.import_urls_max);
        }
        if self.import_staging_ttl_secs < 60 {
            anyhow::bail!("IMPORT_STAGING_TTL_SECS={} must be at least 60", self.import_staging_ttl_secs);
        }
        if self.index_max_file_bytes == 0 {
            anyhow::bail!("INDEX_MAX_FILE_BYTES must be > 0");
        }
        if self.max_recipe_bytes == 0 || (self.max_recipe_bytes + RECIPE_SIZE_HEADROOM) as u64 > self.index_max_file_bytes {
            anyhow::bail!(
                "MAX_RECIPE_BYTES={} must be > 0 and at least {RECIPE_SIZE_HEADROOM} bytes below INDEX_MAX_FILE_BYTES={} (the API must not accept recipes the indexer refuses)",
                self.max_recipe_bytes,
                self.index_max_file_bytes
            );
        }
        if self.preview_max_bytes == 0 || self.preview_max_bytes > self.max_recipe_bytes {
            anyhow::bail!("PREVIEW_MAX_BYTES must be > 0 and at most MAX_RECIPE_BYTES");
        }
        if self.preview_max_concurrent == 0 {
            anyhow::bail!("PREVIEW_MAX_CONCURRENT must be at least 1");
        }
        if self.cors_allowed_origins.iter().any(|o| o == "*") {
            anyhow::bail!("CORS_ALLOWED_ORIGINS may not be `*`");
        }
        for h in &self.allowed_hosts {
            if h.is_empty() || h.contains(['/', '@', ' ', '*']) {
                anyhow::bail!("ALLOWED_HOSTS entry {h:?} must be a host name or host:port");
            }
        }
        if self.frame_origins.len() > MAX_FRAME_ORIGINS {
            anyhow::bail!("FRAME_ORIGINS lists {} sites; at most {MAX_FRAME_ORIGINS} are allowed", self.frame_origins.len());
        }
        for o in &self.frame_origins {
            if normalize_frame_origin(o).as_deref() != Ok(o.as_str()) {
                anyhow::bail!("FRAME_ORIGINS entry {o:?} must be scheme://host[:port], lower case, with no path");
            }
        }
        Ok(())
    }

    /// Non-fatal but noteworthy settings, logged at startup.
    pub fn warnings(&self) -> Vec<String> {
        let mut w = vec![];
        if !self.require_https_login {
            w.push("REQUIRE_HTTPS_LOGIN is off: the login form accepts passwords over plain HTTP (see docs/HTTPS_ROLLOUT.md)".to_string());
        }
        if self.public_origin.as_deref().is_some_and(|o| o.starts_with("https://")) && !self.cookie_secure {
            w.push("PUBLIC_ORIGIN is https:// but COOKIE_SECURE is off".to_string());
        }
        if self.public_origin.is_none() {
            w.push("PUBLIC_ORIGIN is not set: cookie-authenticated writes are protected by the CSRF token and SameSite only (no Origin check)".to_string());
        }
        w
    }

    /// Per-file limit of an import: the smaller of `IMPORT_MAX_FILE_BYTES` and `MAX_RECIPE_BYTES`.
    pub fn import_file_limit(&self) -> usize {
        self.import_max_file_bytes.min(self.max_recipe_bytes)
    }

    /// Is `host` (a `Host` header value) one this server answers to? Always true while
    /// `PUBLIC_ORIGIN` is unset. Otherwise the origin's host (with its port, or the scheme's
    /// default port, or no port) or an `ALLOWED_HOSTS` entry (a bare host there matches any
    /// port). Compared case-insensitively, a trailing dot ignored.
    pub fn host_allowed(&self, host: &str) -> bool {
        let Some(origin) = self.public_origin.as_deref() else { return true };
        let h = host.trim().to_ascii_lowercase();
        let (hname, hport) = split_host_port(&h);
        let hname = hname.trim_end_matches('.');
        let (scheme, authority) = origin.split_once("://").unwrap_or(("http", origin));
        let (oname, oport) = split_host_port(authority);
        let default_port = if scheme == "https" { "443" } else { "80" };
        let oport = oport.unwrap_or(default_port);
        if hname == oname.trim_end_matches('.') && hport.is_none_or(|p| p == oport) {
            return true;
        }
        self.allowed_hosts.iter().any(|a| {
            let (aname, aport) = split_host_port(a);
            aname.trim_end_matches('.') == hname && aport.is_none_or(|ap| hport == Some(ap))
        })
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn sqlite_tuning_defaults_and_limits() {
        let none = |_: &str| None;
        assert_eq!(SqliteTuning::from_lookup(none).unwrap(), SqliteTuning { cache_bytes: 4 << 20, mmap_bytes: 128 << 20, temp_store_memory: true });
        let set = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        let t = SqliteTuning::from_lookup(set(&[("SQLITE_CACHE_BYTES", "2097152"), ("SQLITE_MMAP_BYTES", "0"), ("SQLITE_TEMP_STORE", " FILE ")])).unwrap();
        assert_eq!(t, SqliteTuning { cache_bytes: 2 << 20, mmap_bytes: 0, temp_store_memory: false });
        assert!(SqliteTuning::from_lookup(set(&[("SQLITE_CACHE_BYTES", "1000")])).is_err(), "below 1 MiB");
        assert!(SqliteTuning::from_lookup(set(&[("SQLITE_CACHE_BYTES", "2147483648")])).is_err(), "above 1 GiB");
        assert!(SqliteTuning::from_lookup(set(&[("SQLITE_MMAP_BYTES", "8589934592")])).is_err(), "above 4 GiB");
        assert!(SqliteTuning::from_lookup(set(&[("SQLITE_TEMP_STORE", "disk")])).is_err());
        assert!(SqliteTuning::from_lookup(set(&[("SQLITE_MMAP_BYTES", "lots")])).is_err());
    }

    #[test]
    fn draft_defaults_and_limits() {
        let d = DraftConfig::default();
        d.validate().unwrap();
        assert_eq!((d.max_images, d.max_image_bytes, d.max_text_chars, d.fetch_max_bytes, d.fetch_timeout_secs), (4, 6_291_456, 60_000, 2_097_152, 15));
        assert!(!d.url_allow_private);
        // four 6 MiB pictures in base64 fit, with room for the JSON around them
        assert!(d.body_limit() >= 4 * 8_388_608 && d.body_limit() < 4 * 8_388_608 + 128 * 1024, "{}", d.body_limit());
        assert!(DraftConfig { max_images: 0, ..d.clone() }.validate().is_err());
        assert!(DraftConfig { fetch_timeout_secs: 0, ..d.clone() }.validate().is_err());
        assert!(DraftConfig { max_image_bytes: 10, ..d.clone() }.validate().is_err());
        // video settings
        assert_eq!((d.video_ytdlp.clone(), d.video_timeout_secs, d.video_max_comments, d.video_sub_langs.as_str()), (None, 90, 20, "en.*,en,-live_chat"));
        DraftConfig { video_ytdlp: Some("/usr/bin/yt-dlp".into()), video_max_comments: 0, ..d.clone() }.validate().unwrap();
        assert!(DraftConfig { video_ytdlp: Some("yt-dlp".into()), ..d.clone() }.validate().is_err(), "relative path");
        assert!(DraftConfig { video_ytdlp: Some("bin/yt-dlp".into()), ..d.clone() }.validate().is_err(), "relative path");
        assert!(DraftConfig { video_timeout_secs: 4, ..d.clone() }.validate().is_err());
        assert!(DraftConfig { video_timeout_secs: 601, ..d.clone() }.validate().is_err());
        DraftConfig { video_timeout_secs: 600, ..d.clone() }.validate().unwrap();
        assert!(DraftConfig { video_max_comments: 201, ..d.clone() }.validate().is_err());
        DraftConfig { video_max_comments: 200, ..d.clone() }.validate().unwrap();
        DraftConfig { video_sub_langs: "de,en.*,-live_chat".into(), ..d.clone() }.validate().unwrap();
        assert_eq!(d.video_max_concurrent, 2);
        assert!(DraftConfig { video_max_concurrent: 0, ..d.clone() }.validate().is_err());
        assert!(DraftConfig { video_max_concurrent: 17, ..d.clone() }.validate().is_err());
        DraftConfig { video_max_concurrent: 16, ..d.clone() }.validate().unwrap();
        DraftConfig { video_max_concurrent: 1, ..d.clone() }.validate().unwrap();
        for bad in ["", "en;rm", "en es", "en\"", &"e".repeat(101)] {
            assert!(DraftConfig { video_sub_langs: bad.to_string(), ..d.clone() }.validate().is_err(), "{bad:?}");
        }
        let c = Config::for_tests("postgres://x");
        assert!(c.ai_configured() && !c.vision_configured());
    }

    #[test]
    fn ipnet_parse_and_contains() {
        let n = IpNet::parse("10.0.0.0/8").unwrap();
        assert!(n.contains(&"10.1.2.3".parse().unwrap()));
        assert!(!n.contains(&"11.0.0.1".parse().unwrap()));
        assert!(n.contains(&"::ffff:10.9.9.9".parse().unwrap()), "v4-mapped v6 peer matches v4 block");
        let one = IpNet::parse("127.0.0.1").unwrap();
        assert!(one.contains(&"127.0.0.1".parse().unwrap()));
        assert!(!one.contains(&"127.0.0.2".parse().unwrap()));
        let v6 = IpNet::parse("fd7a:115c:a1e0::/48").unwrap();
        assert!(v6.contains(&"fd7a:115c:a1e0::1".parse().unwrap()));
        assert!(!v6.contains(&"10.0.0.1".parse().unwrap()));
        assert!(IpNet::parse("0.0.0.0/0").unwrap().contains(&"8.8.8.8".parse().unwrap()));
        assert!(IpNet::parse("10.0.0.0/33").is_err());
        assert!(IpNet::parse("proxy.local").is_err());
    }

    #[test]
    fn origin_normalisation() {
        assert_eq!(normalize_origin("HTTPS://Recipes.Example/").unwrap(), "https://recipes.example");
        assert_eq!(normalize_origin("http://127.0.0.1:8080").unwrap(), "http://127.0.0.1:8080");
        assert!(normalize_origin("recipes.example").is_err());
        assert!(normalize_origin("https://recipes.example/app").is_err());
        assert!(normalize_origin("https://user@recipes.example").is_err());
    }

    #[test]
    fn host_check_and_size_limits() {
        let d = SecurityConfig::default();
        assert!(d.host_allowed("anything.example"), "no PUBLIC_ORIGIN: no Host check");
        let c = SecurityConfig { public_origin: Some("https://recipes.example".into()), allowed_hosts: vec!["recipes".into(), "10.0.0.5:8080".into()], ..d.clone() };
        for ok in ["recipes.example", "RECIPES.example", "recipes.example:443", "recipes.example.", "recipes", "recipes:8443", "10.0.0.5:8080"] {
            assert!(c.host_allowed(ok), "{ok}");
        }
        for bad in ["evil.example", "recipes.example:8080", "recipes.example.evil.example", "10.0.0.5", "10.0.0.5:80", "[::1]:8080", ""] {
            assert!(!c.host_allowed(bad), "{bad}");
        }
        let c = SecurityConfig { public_origin: Some("http://[fd00::1]:8080".into()), ..d.clone() };
        assert!(c.host_allowed("[fd00::1]:8080") && !c.host_allowed("[fd00::1]:80"));
        // sizes
        assert_eq!(d.import_file_limit(), DEFAULT_MAX_RECIPE_BYTES);
        let c = SecurityConfig { max_recipe_bytes: 4_000_000, ..d.clone() };
        assert!(c.validate().is_err(), "the API may not accept what the indexer refuses");
        let c = SecurityConfig { preview_max_bytes: d.max_recipe_bytes + 1, ..d.clone() };
        assert!(c.validate().is_err());
        let c = SecurityConfig { cors_allowed_origins: vec!["*".into()], ..d.clone() };
        assert!(c.validate().is_err());
    }

    #[test]
    fn inconsistent_combinations_fail() {
        let base = SecurityConfig::default();
        let c = SecurityConfig { cookie_secure: true, ..base.clone() };
        assert!(c.validate().is_err(), "Secure cookie without an origin");
        let c = SecurityConfig { cookie_secure: true, public_origin: Some("http://recipes.example".into()), ..base.clone() };
        assert!(c.validate().is_err(), "Secure cookie with an http origin");
        let c = SecurityConfig { cookie_secure: true, public_origin: Some("https://recipes.example".into()), ..base.clone() };
        c.validate().unwrap();
        let c = SecurityConfig { require_https_login: true, ..base.clone() };
        assert!(c.validate().is_err(), "HTTPS login without a trusted proxy");
        let proxies = vec![IpNet::parse("127.0.0.1").unwrap()];
        let c = SecurityConfig { require_https_login: true, trusted_proxies: proxies.clone(), public_origin: Some("http://x.example".into()), ..base.clone() };
        assert!(c.validate().is_err(), "HTTPS login with an http origin");
        let c = SecurityConfig { require_https_login: true, trusted_proxies: proxies, ..base.clone() };
        c.validate().unwrap();
        let c = SecurityConfig { ldap_allowed_group: Some("recipes".into()), ..base.clone() };
        assert!(c.validate().is_err(), "group must be a DN");
        let c = SecurityConfig { ldap_allowed_users: vec!["bad)(uid=*".into()], ..base.clone() };
        assert!(c.validate().is_err());
        assert!(parse_bool("X", Some("maybe".into())).is_err());
        assert!(parse_bool("X", Some("TRUE".into())).unwrap());
        assert!(!parse_bool("X", None).unwrap());
    }
}
