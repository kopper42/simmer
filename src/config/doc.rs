//! Text generated from the settings table: the settings reference (`docs/SETTINGS.md`), the
//! example config file (`deploy/config.example.toml`) and the output of `simmer check-config`.
//! `tests/settings.rs` fails when a committed file differs from what this module writes;
//! `simmer settings-doc` prints them again.

use std::collections::HashMap;

use super::load::{self, Options};
use super::settings::{CONFIG_VERSION, Kind, Legacy, SETTINGS, Setting, TABLES};

fn default_text(s: &Setting) -> String {
    match s.default {
        "" => "unset".to_string(),
        d if d.starts_with('<') && !d.starts_with(super::settings::DATA_DIR_PLACEHOLDER) => "see the meaning".to_string(),
        d => format!("`{d}`"),
    }
}

/// `docs/SETTINGS.md`.
pub fn settings_markdown() -> String {
    let mut o = String::new();
    o.push_str("# Settings reference\n\n");
    o.push_str("<!-- Generated from src/config/settings.rs by `simmer settings-doc`. Do not edit by hand: tests/settings.rs compares this file with the table. -->\n\n");
    o.push_str(
        "Every setting can be given in the config file or as an environment variable. Nothing has to be set: \
         with no configuration the server keeps a SQLite database and a local recipe repository in its data directory and runs with login, the access token and the AI features off.\n\n\
         ## Where a value comes from\n\n\
         The first of these that is set wins:\n\n\
         1. a command-line flag (`--data-dir` and `--config` only; they go before the command, as in `simmer --data-dir /data serve`);\n\
         2. the environment variable, `SIMMER_` followed by the name in the tables below;\n\
         3. the old variable name without the prefix (`REPO_URL` for `SIMMER_REPO_URL`). Old names are read in this release only, \
         and each one in use is reported in the log at start-up. An old name that is set to something else than its new name stops the start. \
         `DATABASE_URL` is the exception: it stays valid, without a warning;\n\
         4. the config file;\n\
         5. the default.\n\n\
         An empty value counts as unset. `simmer check-config` prints every setting with its value and where it came from, hides secrets, \
         and exits with an error when the settings are not valid. It does not contact the database, the repository, LDAP or the AI endpoint.\n\n\
         ## The config file\n\n\
         TOML, at `<data directory>/config.toml` unless `--config` or `SIMMER_CONFIG` names another file. The file is optional. \
         It must begin with `version = ",
    );
    o.push_str(&format!(
        "{CONFIG_VERSION}`. A key or a table the server does not know is an error that names the key and the file. \
         `deploy/config.example.toml` lists every key.\n\n"
    ));
    o.push_str(
        "## Secrets\n\n\
         A secret is never written into the config file: the file names another file that holds it, with the key ending in `_file` \
         (`token_file = \"/data/secrets/mcp-token\"`). A secret written directly into the config file is refused. \
         As a variable a secret can be given directly (`SIMMER_MCP_TOKEN`) or by file (`SIMMER_MCP_TOKEN_FILE`); the direct value wins. \
         A named file that cannot be read or is empty stops the start. The line end at the end of the file is not part of the secret. \
         The session secret (`auth.session_secret`), the MCP token (`mcp.token`) and the webhook secret (`storage.webhook_secret`) must have \
         at least 32 characters (blanks at either end do not count); a shorter one stops the start, and `simmer check-config` reports it. \
         `openssl rand -hex 32` makes a good one. The session secret and the MCP token the server makes itself when none is set are long enough. \
         The first password of the administrator is the exception: it is given by file only (`SIMMER_ADMIN_PASSWORD_FILE`), \
         and a variable `SIMMER_ADMIN_PASSWORD` stops the start.\n\n\
         ## Kinds of value\n\n\
         | Kind | In the config file | As a variable |\n|---|---|---|\n\
         | text, path | a string in quotes | the text |\n\
         | number | a whole number | the number |\n\
         | true / false | `true` or `false` | `true`, `false`, `yes`, `no`, `on`, `off`, `1`, `0` |\n\
         | list | a list of strings, `[\"a\", \"b\"]` | separated by commas or spaces |\n\
         | list of paths | a list of strings | separated by `:` |\n\n",
    );
    for (table, title) in TABLES {
        let rows: Vec<&Setting> = SETTINGS.iter().filter(|s| s.table() == *table).collect();
        if rows.is_empty() {
            continue;
        }
        if table.is_empty() {
            o.push_str(&format!("## {title}\n\n"));
        } else {
            o.push_str(&format!("## `[{table}]`: {title}\n\n"));
        }
        o.push_str("| File key | Variable | Kind | Default | Secret | Meaning |\n|---|---|---|---|---|---|\n");
        for s in rows {
            let key = match (s.key.is_empty(), s.secret) {
                (true, _) => "(none)".to_string(),
                (false, true) => format!("`{}_file`", s.leaf()),
                (false, false) => format!("`{}`", s.leaf()),
            };
            let mut var = if s.file_only { format!("`{}`", s.env_file()) } else { format!("`{}`", s.env()) };
            if s.secret && !s.file_only {
                var.push_str(&format!(", `{}`", s.env_file()));
            }
            if s.legacy == Legacy::Silent {
                var.push_str(&format!(", `{}`", s.name));
            }
            let secret = if s.secret { "yes" } else { "no" };
            o.push_str(&format!("| {key} | {var} | {} | {} | {secret} | {} |\n", s.kind.doc(), default_text(s), s.help.replace('|', "\\|")));
        }
        o.push('\n');
    }
    o.push_str(
        "## Not settings\n\n\
         `RUST_LOG` sets what is logged (default `info,tower_http=info,sqlx=warn`). `HOME` is where `yt-dlp` keeps its cache. \
         `TEST_DATABASE_URL` is read by the test suite only.\n",
    );
    o
}

/// A value to show in the example file for a setting with no default.
fn example_of(s: &Setting) -> &'static str {
    match s.name {
        "PUBLIC_ORIGIN" => "https://recipes.example.org",
        "TRUSTED_PROXIES" => "127.0.0.1, ::1",
        "CORS_ALLOWED_ORIGINS" => "https://other.example.org",
        "ALLOWED_HOSTS" => "recipes.lan",
        "FRAME_ORIGINS" => "https://dashboard.example.org",
        "DATABASE_URL" => "/data/secrets/database-url",
        "REPO_FULL_NAME" => "me/recipes",
        "GIT_SSH_KEY" => "/data/ssh/id_ed25519",
        "GIT_KNOWN_HOSTS" => "/data/ssh/known_hosts",
        "RECIPES_SUBDIR" => "recipes",
        "GIT_HTTPS_TOKEN" => "/data/secrets/git-https-token",
        "WEBHOOK_SECRET" => "/data/secrets/webhook-secret",
        "SESSION_SECRET" => "/data/secrets/session-secret",
        "ADMIN_USERS" => "alice",
        "ADMIN_PASSWORD" => "/data/secrets/admin-password",
        "LDAP_URL" => "ldap://ldap.example.org:389",
        "LDAP_BIND_DN" => "uid=simmer,ou=services,dc=example,dc=org",
        "LDAP_BIND_PASSWORD" => "/data/secrets/ldap-bind-password",
        "LDAP_TLS_CA" => "/data/ldap-ca.crt",
        "LDAP_NAME_PATTERN" => "uid={name},ou=users,dc=example,dc=org",
        "LDAP_USER_BASE" => "ou=users,dc=example,dc=org",
        "LDAP_ALLOWED_GROUP" => "cn=recipes,ou=groups,dc=example,dc=org",
        "LDAP_ALLOWED_USERS" => "alice, bob",
        "LDAP_ADMIN_GROUP" => "cn=recipe-admins,ou=groups,dc=example,dc=org",
        "ACCESS_READ" => "anyone",
        "ACCESS_ADD" | "ACCESS_MODIFY" | "ACCESS_REMOVE" | "ACCESS_NOTE" | "ACCESS_AI" | "ACCESS_SHOPPING_READ" | "ACCESS_SHOPPING_WRITE" | "ACCESS_MEAL_PLAN_READ" | "ACCESS_MEAL_PLAN_WRITE" => "user",
        "MCP_TOKEN" => "/data/secrets/mcp-token",
        "MCP_STDIO_ACTOR" => "stdio:alice",
        "MCP_ALLOWED_ORIGINS" => "http://localhost:6274",
        "MCP_OIDC_PROVIDER" => "authentik",
        "MCP_OIDC_ISSUER" => "https://idp.example.org/application/o/simmer/",
        "MCP_OIDC_DISCOVERY_URL" => "https://idp.example.org/application/o/simmer/.well-known/openid-configuration",
        "MCP_OIDC_JWKS_URL" => "https://idp.example.org/application/o/simmer/jwks/",
        "MCP_OIDC_AUDIENCE" | "MCP_OIDC_RESOURCE" => "https://recipes.example.org/mcp",
        "MCP_OIDC_SCOPE_READ" => "simmer:read",
        "MCP_OIDC_SCOPE_WRITE" => "simmer:write",
        "MCP_OIDC_SCOPES_ADVERTISED" => "simmer:read, simmer:write, offline_access",
        "MCP_OIDC_GROUPS_CLAIM" => "groups",
        "MCP_OIDC_USERNAME_CLAIM" => "preferred_username",
        "MCP_OIDC_ALLOWED_CLIENTS" => "my-assistant",
        "MCP_OIDC_TLS_CA" => "/data/idp-ca.crt",
        "LLM_BASE_URL" => "http://ai.example.org:8080/v1",
        "LLM_BASE_URL_FALLBACK" => "http://ai2.example.org:8080/v1",
        "LLM_MODEL" => "my-text-model",
        "LLM_VISION_MODEL" => "my-vision-model",
        "LLM_API_KEY" => "/data/secrets/ai-api-key",
        "IMAGE_GEN_BASE_URL" => "http://ai.example.org:8080/v1",
        "IMAGE_GEN_MODEL" => "my-picture-model",
        "IMAGE_GEN_API_KEY" => "/data/secrets/picture-api-key",
        "DRAFT_VIDEO_YTDLP" => "/usr/bin/yt-dlp",
        "DRAFT_VIDEO_YTDLP_EXTRA_KEY" => "/data/yt-dlp-extra-key.asc",
        "SHOPPING_DESTINATION_URL" => "https://hooks.example.org/simmer",
        "SHOPPING_DESTINATION_USER" => "simmer",
        "SHOPPING_DESTINATION_SECRET" => "/data/secrets/shopping-destination",
        "SHOPPING_DESTINATION_TLS_CA" => "/data/shopping-ca.crt",
        "DATA_DIR" => "/data",
        _ => "",
    }
}

fn toml_string(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

fn example_value(s: &Setting) -> String {
    let unset = s.default.is_empty() || (s.default.starts_with('<') && !s.default.starts_with(super::settings::DATA_DIR_PLACEHOLDER));
    let text = if unset { example_of(s) } else { s.default };
    // the example file is written for a container, where the data directory is /data
    let text = text.replace(super::settings::DATA_DIR_PLACEHOLDER, "/data");
    match s.kind {
        Kind::Int | Kind::Bool => text,
        Kind::Text | Kind::Path => toml_string(&text),
        Kind::List => format!("[{}]", text.split(',').map(str::trim).filter(|x| !x.is_empty()).map(toml_string).collect::<Vec<_>>().join(", ")),
        Kind::PathList => format!("[{}]", text.split(':').filter(|x| !x.is_empty()).map(toml_string).collect::<Vec<_>>().join(", ")),
    }
}

/// Wrap `text` into comment lines of at most about 96 columns.
fn comment(text: &str) -> String {
    let mut out = String::new();
    let mut line = String::from("#");
    for word in text.split_whitespace() {
        if line.len() + 1 + word.len() > 96 && line.len() > 1 {
            out.push_str(&line);
            out.push('\n');
            line = String::from("#");
        }
        line.push(' ');
        line.push_str(word);
    }
    out.push_str(&line);
    out.push('\n');
    out
}

/// `deploy/config.example.toml`: every key, commented out, with its default or an example.
pub fn example_toml() -> String {
    let mut o = String::new();
    o.push_str("# Simmer config file (example). Generated from src/config/settings.rs by\n# `simmer settings-doc --example`; do not edit by hand.\n#\n");
    o.push_str(&comment(
        "Copy it to <data directory>/config.toml, or name it with --config or SIMMER_CONFIG. The file is optional and so is every \
         line in it: a line that is commented out shows the default, or an example where the default is unset. Paths are written \
         for a container, where the data directory is /data. An environment variable (SIMMER_ and the name in capitals, see \
         docs/SETTINGS.md) wins over this file. Secrets are not written here: a key ending in _file names a file that holds one. \
         Check the result with `simmer check-config`.",
    ));
    o.push_str(&format!("\nversion = {CONFIG_VERSION}\n"));
    for (table, title) in TABLES {
        let rows: Vec<&Setting> = SETTINGS.iter().filter(|s| s.table() == *table && !s.key.is_empty()).collect();
        if rows.is_empty() {
            continue;
        }
        o.push('\n');
        if !table.is_empty() {
            o.push_str(&format!("# ----- {title} -----\n[{table}]\n"));
        }
        for (i, s) in rows.iter().enumerate() {
            if i > 0 {
                o.push('\n');
            }
            o.push_str(&comment(s.help));
            let key = if s.secret { format!("{}_file", s.leaf()) } else { s.leaf().to_string() };
            o.push_str(&format!("#{key} = {}\n", example_value(s)));
        }
    }
    o
}

/// What `simmer check-config` prints, and whether the settings are valid. The settings are
/// loaded exactly as the server loads them; nothing is contacted.
pub fn check(opts: &Options, env: &HashMap<String, String>) -> (String, bool) {
    let resolved = match load::resolve(opts, env) {
        Ok(r) => r,
        Err(e) => return (format!("The settings cannot be read:\n  {e}\n"), false),
    };
    let mut out = resolved.report();
    let built = super::Config::from_resolved(&resolved);
    let mut warnings = resolved.warnings.clone();
    let ok = match &built {
        Ok((cfg, more)) => {
            warnings.extend(more.iter().cloned());
            out.push_str("\nWhat is on:\n");
            for (name, on, why) in cfg.feature_summary() {
                out.push_str(&format!("  {name:<28} {}{}\n", if on { "on" } else { "off" }, if on || why.is_empty() { String::new() } else { format!("  ({why})") }));
            }
            // the picture key is shown as unset above, as it is; say whose key is sent instead
            if cfg.picture_key_shared() {
                out.push_str(&format!(
                    "  {:<28} {}\n",
                    "picture endpoint key", "the key of ai.api_key (ai.picture_gen.api_key is not set, and ai.picture_gen.base_url is the same address as ai.base_url)"
                ));
            }
            out.push_str("\nLogin:\n");
            let data_dir = &resolved.data_dir;
            let secret = match (&cfg.session_secret, crate::auth::read_session_secret(data_dir)) {
                (Some(_), _) => "configured (auth.session_secret)".to_string(),
                (None, Ok(Some(_))) => format!("automatic, kept in {}", crate::auth::session_secret_path(data_dir).display()),
                (None, Ok(None)) => format!("automatic: `simmer serve` makes one on its first start, in {}", crate::auth::session_secret_path(data_dir).display()),
                (None, Err(e)) => format!("automatic, but {} cannot be read: {e}", crate::auth::session_secret_path(data_dir).display()),
            };
            out.push_str(&format!("  {:<28} {secret}\n", "session secret"));
            out.push_str(&format!("  {:<28} {}\n", "local accounts", if cfg.auth_local_enabled { "on (the fallback administrator is the account named admin: `simmer set-admin-password`)" } else { "off" }));
            out.push_str(&format!("  {:<28} {}\n", "LDAP method", cfg.ldap_method_line()));
            out.push_str(&format!("  {:<28} {}\n", "login possible", if cfg.login_method_enabled() { "yes" } else { "no (no login method is on)" }));
            out.push_str(&format!("\nWho may do what (preset {}):\n", cfg.access.preset.name()));
            for (group, level) in cfg.access.summary() {
                out.push_str(&format!("  {group:<28} {level}\n"));
            }
            true
        }
        Err(_) => false,
    };
    if !warnings.is_empty() {
        out.push_str("\nWarnings:\n");
        for w in &warnings {
            out.push_str(&format!("  {w}\n"));
        }
    }
    match built {
        Ok(_) => out.push_str("\nThe settings are valid. Nothing was contacted: the database, the repository, LDAP and the AI endpoint are not checked.\n"),
        Err(e) => out.push_str(&format!("\nThe settings are NOT valid:\n  {e}\n")),
    }
    (out, ok)
}
