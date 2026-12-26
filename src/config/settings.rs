//! The one table of settings. The loader ([`super::load`]), `simmer check-config`, the settings
//! reference (`docs/SETTINGS.md`) and the example file (`deploy/config.example.toml`) are all
//! driven by it, so a setting that is not listed here does not exist.

/// How a value is written. In the config file each kind has one TOML type; as an environment
/// variable every kind is text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// TOML string.
    Text,
    /// TOML string holding a path.
    Path,
    /// TOML integer, zero or more.
    Int,
    /// TOML boolean. As a variable: true/false, yes/no, on/off, 1/0.
    Bool,
    /// TOML array of strings. As a variable: separated by commas or spaces.
    List,
    /// TOML array of paths. As a variable: separated by `:`.
    PathList,
}

impl Kind {
    pub fn doc(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Path => "path",
            Kind::Int => "number",
            Kind::Bool => "true / false",
            Kind::List => "list",
            Kind::PathList => "list of paths",
        }
    }
}

/// Whether the variable name from before the `SIMMER_` prefix is still read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Legacy {
    /// The setting is new; there is no old name.
    None,
    /// The old name is read when the prefixed one is unset, with a warning at start-up.
    Warn,
    /// The old name is read without a warning (`DATABASE_URL`: the release scripts and the
    /// development tooling use it).
    Silent,
}

/// One setting.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    /// Key in the config file: `table.key`, or a top-level key. Empty: not settable in the
    /// file (only the path of the file itself).
    pub key: &'static str,
    /// Name without the prefix: the variable is `SIMMER_<name>`, the old variable `<name>`.
    /// Error messages name a setting by this.
    pub name: &'static str,
    pub kind: Kind,
    /// A secret is never printed, may not be written into the config file, and has a
    /// `<key>_file` / `SIMMER_<name>_FILE` form that names a file holding it.
    pub secret: bool,
    /// A secret that is read from a file only: it has the `<key>_file` /
    /// `SIMMER_<name>_FILE` form and no variable that holds the value itself.
    pub file_only: bool,
    pub legacy: Legacy,
    /// The default as text. Empty: unset. `<data directory>` stands for the data directory.
    /// A default in other angle brackets is worked out at run time and described in `help`.
    pub default: &'static str,
    pub help: &'static str,
}

/// Prefix of every setting's environment variable.
pub const ENV_PREFIX: &str = "SIMMER_";
/// Placeholder in [`Setting::default`].
pub const DATA_DIR_PLACEHOLDER: &str = "<data directory>";
/// The config file version this build reads and writes.
pub const CONFIG_VERSION: i64 = 1;

impl Setting {
    pub fn env(&self) -> String {
        format!("{ENV_PREFIX}{}", self.name)
    }

    pub fn env_file(&self) -> String {
        format!("{ENV_PREFIX}{}_FILE", self.name)
    }

    /// The table of the config file this setting is in ("" for a top-level key).
    pub fn table(&self) -> &'static str {
        self.key.rsplit_once('.').map(|(t, _)| t).unwrap_or("")
    }

    /// The key inside its table.
    pub fn leaf(&self) -> &'static str {
        self.key.rsplit_once('.').map(|(_, k)| k).unwrap_or(self.key)
    }
}

const fn s(key: &'static str, name: &'static str, kind: Kind, default: &'static str, help: &'static str) -> Setting {
    Setting { key, name, kind, secret: false, file_only: false, legacy: Legacy::Warn, default, help }
}

const fn secret(key: &'static str, name: &'static str, help: &'static str) -> Setting {
    Setting { key, name, kind: Kind::Text, secret: true, file_only: false, legacy: Legacy::Warn, default: "", help }
}

const fn new(mut x: Setting) -> Setting {
    x.legacy = Legacy::None;
    x
}

const fn file_only(mut x: Setting) -> Setting {
    x.file_only = true;
    x
}

const fn silent(mut x: Setting) -> Setting {
    x.legacy = Legacy::Silent;
    x
}

use Kind::{Bool, Int, List, Path, PathList, Text};

/// Short description of each table of the config file, in the order they are documented.
/// A table that is not listed here is an error in the file.
pub const TABLES: &[(&str, &str)] = &[
    ("", "Top level"),
    ("server", "Listening address, HTTPS proxy, cross-origin access"),
    ("database", "Database"),
    ("storage", "Recipe repository (git) and the local clone"),
    ("auth", "Login sessions and who is an administrator"),
    ("auth.ldap", "LDAP directory"),
    ("auth.local", "Local accounts"),
    ("access", "Who may do what"),
    ("mcp", "MCP (AI assistants)"),
    ("mcp.oidc", "Sign-in to /mcp with an OIDC provider"),
    ("ai", "AI text model: Ask, smart scaling, recipe drafts"),
    ("ai.features", "AI features, one switch each"),
    ("ai.picture_gen", "Pictures made by AI"),
    ("drafts", "Recipe drafts: pasted text, pictures, web pages, video links"),
    ("images", "Recipe pictures"),
    ("import", "File import"),
    ("recipes", "Recipe size limits and the write contract"),
    ("shopping", "Shopping lists"),
    ("shopping.destination", "Where shopping lists go: another list app"),
    ("meal_plan", "Meal plan"),
];

/// Every setting, in the order of [`TABLES`].
pub const SETTINGS: &[Setting] = &[
    // ----- top level ---------------------------------------------------------------------------
    new(s(
        "data_dir",
        "DATA_DIR",
        Path,
        "<$XDG_DATA_HOME/simmer, else $HOME/.local/share/simmer>",
        "The data directory (also the flag --data-dir). Everything the server writes is inside it unless another setting names a place: \
         the config file, the local recipe repository, the clone and its lock file, the import directory and the pending pictures. \
         Default: $XDG_DATA_HOME/simmer, else $HOME/.local/share/simmer, else simmer-data in the working directory. \
         It must be on a local disk, not a network share.",
    )),
    new(s(
        "",
        "CONFIG",
        Path,
        "<data directory>/config.toml",
        "Path of the config file (also the flag --config). The file is optional at its default place; a file named with this setting must exist.",
    )),
    // ----- [server] ----------------------------------------------------------------------------
    s("server.bind", "BIND", Text, "0.0.0.0:8080", "Address and port the HTTP server listens on. Behind an HTTPS proxy on the same host: 127.0.0.1:8080."),
    s(
        "server.public_origin",
        "PUBLIC_ORIGIN",
        Text,
        "",
        "The address people type to reach this server, for example https://recipes.example.org (scheme://host[:port], no path). With it set, the server answers only to this address \
         (and to server.allowed_hosts) and refuses changes that come from pages of other web sites. Unset: the server answers to any address, and a change by a logged-in \
         person is protected by the token of their login alone.",
    ),
    s("server.cookie_secure", "COOKIE_SECURE", Bool, "false", "Tell the browser to send the login cookie over HTTPS only. Needs server.public_origin to be an https:// address."),
    s(
        "server.trusted_proxies",
        "TRUSTED_PROXIES",
        List,
        "",
        "IP addresses or networks (CIDR) of the proxies in front of this server. Only from them does the server believe what a request says about the visitor's address \
         and about HTTPS (the X-Forwarded-For and X-Forwarded-Proto headers).",
    ),
    s(
        "server.require_https_login",
        "REQUIRE_HTTPS_LOGIN",
        Bool,
        "false",
        "Accept a login only when it came over HTTPS, as a trusted proxy reports it, so that no password is taken over plain HTTP. Needs server.trusted_proxies.",
    ),
    s(
        "server.cors_allowed_origins",
        "CORS_ALLOWED_ORIGINS",
        List,
        "",
        "Origins (scheme://host[:port]) that may read the API from a browser on another site. Empty: none. `*` is refused.",
    ),
    s(
        "server.allowed_hosts",
        "ALLOWED_HOSTS",
        List,
        "",
        "More host names the server answers to when server.public_origin is set, besides that address (a host name alone matches any port, host:port only that port).",
    ),
    new(s(
        "server.frame_origins",
        "FRAME_ORIGINS",
        List,
        "",
        "Sites that may show Simmer inside a frame of their own pages, for example a dashboard: each one as scheme://host[:port], such as \
         https://dashboard.example.org (no path, no `*`; at most 20). Empty: no site may, and browsers show Simmer only on its own. A listed site can put \
         its own content over or around Simmer's page and so lead people into clicks they did not mean: list only sites you control, and be careful on a \
         server where people who are not logged in may change things. A login carries into the frame only when both pages are on the same site (browsers keep \
         the login cookie away from frames of other sites); otherwise the frame shows what a visitor without a login may see. Changed in Settings without a restart.",
    )),
    // ----- [database] --------------------------------------------------------------------------
    silent(secret(
        "database.url",
        "DATABASE_URL",
        "The database. Unset: a SQLite file, simmer.db, in the data directory. A SQLite file elsewhere: sqlite:/path/to/simmer.db \
         (on a local disk). A PostgreSQL server: postgres://user:password@host/database. Without sslmode in the address \
         (that is, sslmode=prefer) the connection is encrypted only if the server offers TLS, so nothing guarantees it; for a \
         server on another computer add ?sslmode=require (always encrypted, the server's certificate not checked) or \
         ?sslmode=verify-full (encrypted, and the certificate and host name checked; needs sslrootcert=/path/to/ca.crt or an \
         authority the system trusts). It can hold a password, so it is a secret; the old variable name DATABASE_URL stays valid without a warning.",
    )),
    s(
        "database.sqlite_cache_bytes",
        "SQLITE_CACHE_BYTES",
        Int,
        "4194304",
        "SQLite only: page cache of each database connection (up to 8 are open), 1 MiB to 1 GiB.",
    ),
    s(
        "database.sqlite_mmap_bytes",
        "SQLITE_MMAP_BYTES",
        Int,
        "134217728",
        "SQLite only: how much of the database file is read through a memory map (the system's file cache, shared by all connections). 0 turns it off; at most 4 GiB.",
    ),
    s(
        "database.sqlite_temp_store",
        "SQLITE_TEMP_STORE",
        Text,
        "memory",
        "SQLite only: where large sorts and temporary tables go, memory or file.",
    ),
    // ----- [storage] ---------------------------------------------------------------------------
    s(
        "storage.repo_url",
        "REPO_URL",
        Text,
        "file://<data directory>/recipes.git",
        "Git address of the recipes repository. file://<path>: a local bare repository, created on the first start. ssh://...: a git server, with storage.ssh_key and storage.known_hosts. https://...: a git server, with storage.https_token_file when it asks for a password.",
    ),
    s("storage.repo_dir", "REPO_DIR", Path, "<data directory>/repo", "The server's working clone. Its lock file (<name>.lock) is created beside it."),
    s("storage.repo_branch", "REPO_BRANCH", Text, "main", "Branch the recipes are on."),
    s(
        "storage.repo_full_name",
        "REPO_FULL_NAME",
        Text,
        "",
        "owner/name of the repository as the git server reports it in push webhooks. Unset: every webhook is ignored (the server still polls).",
    ),
    s("storage.ssh_key", "GIT_SSH_KEY", Path, "", "Private SSH key for the git server. A plain path: no white space, %, ${, quotes or backslashes, and not starting with ~ or -. Unset: ssh's own default keys. No ssh configuration file (~/.ssh/config, /etc/ssh/ssh_config) is read."),
    s("storage.known_hosts", "GIT_KNOWN_HOSTS", Path, "", "known_hosts file with the git server's host key. A plain path, as for storage.ssh_key. Unset: ssh's own default file. Host keys are always checked."),
    new(secret(
        "storage.https_token",
        "GIT_HTTPS_TOKEN",
        "Password or access token for a recipes repository reached over https://. It is given only to the server named in storage.repo_url, and never over http:// to another machine. Git configuration files of the service account (~/.gitconfig) are not read, so a credential helper set there is not used. Unset: no credentials are sent.",
    )),
    new(s(
        "storage.https_username",
        "GIT_HTTPS_USERNAME",
        Text,
        "git",
        "User name that goes with storage.https_token_file. Most git servers accept any name with an access token; some want the account's name. Unset: the user name in storage.repo_url, else git.",
    )),
    s("storage.recipes_subdir", "RECIPES_SUBDIR", Text, "", "Directory inside the repository where new recipes are written. Unset: the repository root."),
    s("storage.sync_interval_secs", "SYNC_INTERVAL_SECS", Int, "300", "How often the server fetches the repository, in seconds (at least 10 is used)."),
    s("storage.author_name", "GIT_AUTHOR_NAME", Text, "Simmer", "Name on the server's commits."),
    s(
        "storage.author_email",
        "GIT_AUTHOR_EMAIL",
        Text,
        "simmer@localhost",
        "Address on the server's commits. Only commits by this name and address are trusted as records of the server's own operations, so keep it the same for the life of a repository.",
    ),
    secret("storage.webhook_secret", "WEBHOOK_SECRET", "Shared secret that signs push webhooks from the git server. Unset: webhooks are refused."),
    s(
        "storage.index_max_file_bytes",
        "INDEX_MAX_FILE_BYTES",
        Int,
        "4000000",
        "Largest .cook file the indexer reads. Must be at least 4096 above recipes.max_bytes.",
    ),
    // ----- [auth] ------------------------------------------------------------------------------
    secret(
        "auth.session_secret",
        "SESSION_SECRET",
        "Key that signs session cookies. Unset: the server makes one on its first start and keeps it in <data directory>/secrets/session-secret.",
    ),
    s("auth.admin_users", "ADMIN_USERS", List, "", "LDAP user names that are administrators (advanced LDAP method only; a local account has its own role)."),
    s("auth.recheck_secs", "AUTHZ_RECHECK_SECS", Int, "900", "How often an open session's permission to log in is checked again, in seconds."),
    // ----- [auth.ldap] -------------------------------------------------------------------------
    s("auth.ldap.url", "LDAP_URL", Text, "", "Address of the LDAP server, for example ldap://ldap.example.org:389 (StartTLS is always used). Unset: LDAP login is off."),
    s("auth.ldap.bind_dn", "LDAP_BIND_DN", Text, "", "Advanced method: DN of the service account the server searches with."),
    secret(
        "auth.ldap.bind_password",
        "LDAP_BIND_PASSWORD",
        "Advanced method: password of the service account. Set: the server searches for the user, then binds as the user (the other auth.ldap settings apply). Unset: the simple method, if auth.ldap.name_pattern is set.",
    ),
    s("auth.ldap.tls_ca", "LDAP_TLS_CA", Path, "", "CA certificate (PEM) that signed the LDAP server's certificate. Unset: the system's trusted certificates."),
    s("auth.ldap.user_base", "LDAP_USER_BASE", Text, "", "DN below which users are searched."),
    s("auth.ldap.user_filter", "LDAP_USER_FILTER", Text, "(&(objectClass=posixAccount)(uid=%s))", "Search filter for a user; %s is the name typed at login."),
    s("auth.ldap.allowed_group", "LDAP_ALLOWED_GROUP", Text, "", "DN of a group whose members may log in. With neither this nor auth.ldap.allowed_users, everyone the search finds may."),
    s("auth.ldap.allowed_users", "LDAP_ALLOWED_USERS", List, "", "User names that may log in."),
    s("auth.ldap.admin_group", "LDAP_ADMIN_GROUP", Text, "", "DN of a group whose members are administrators."),
    // ----- accounts and login: the simple LDAP method, [auth.local] -----------------
    new(s(
        "auth.ldap.name_pattern",
        "LDAP_NAME_PATTERN",
        Text,
        "",
        "Simple method: what the server binds as, with {name} for the name typed at login, for example uid={name},ou=users,dc=example,dc=org \
         or {name}@example.org. With auth.ldap.url and this, and no service account, the server binds directly as the user: everyone the directory accepts \
         is a user, nobody from the directory is an administrator, and open sessions are not checked again. \
         When the service account (auth.ldap.bind_password) is set too, the advanced method is used and this is ignored.",
    )),
    new(s(
        "auth.local.enabled",
        "AUTH_LOCAL_ENABLED",
        Bool,
        "true",
        "Local accounts: names and passwords kept by this server (the password as an Argon2id hash). The account named admin is the fallback \
         administrator; `simmer set-admin-password` creates it or resets its password. A name with a local account never logs in through LDAP. docs/LOGIN.md.",
    )),
    new(file_only(secret(
        "auth.local.admin_password",
        "ADMIN_PASSWORD",
        "A file that holds the first password of the administrator account (admin), for an installation nobody sits in front of. \
         When the server starts and there is no account named admin, it creates the account with this password (at least 8 characters, one line). \
         When the account exists the file is not used: it never changes a password, so the password can be changed in the web UI afterwards. \
         By file only: there is no variable that holds the password itself. The file is read at every start, so keep it readable or take the setting out again.",
    ))),
    // ----- [access] ----------------------------------------------------------------------------
    new(s(
        "access.preset",
        "ACCESS_PRESET",
        Text,
        "shared",
        "Starting point for the levels below: kiosk (reading is open, nobody needs to log in, changes are off unless a key below opens them), \
         shared (reading is open, changes and the AI features need a logged-in user) or private (everything needs a login). \
         A key below overrides the preset for its group. docs/ACCESS.md.",
    )),
    new(s(
        "access.read",
        "ACCESS_READ",
        Text,
        "<from the preset>",
        "Who may read recipes, pictures, tags, the search and the export: anyone, user (logged in), admin or off. Default: from the preset (kiosk and shared: anyone; private: user).",
    )),
    new(s(
        "access.add",
        "ACCESS_ADD",
        Text,
        "<from the preset>",
        "Who may create recipes; file import follows it. anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user).",
    )),
    new(s(
        "access.modify",
        "ACCESS_MODIFY",
        Text,
        "<from the preset>",
        "Who may change recipes; tags, categories, pictures and the bulk edits follow it. anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user).",
    )),
    new(s(
        "access.remove",
        "ACCESS_REMOVE",
        Text,
        "<from the preset>",
        "Who may delete recipes. anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user).",
    )),
    new(s(
        "access.note",
        "ACCESS_NOTE",
        Text,
        "<from the preset>",
        "Who may add a note to a recipe. anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user).",
    )),
    new(s(
        "access.ai",
        "ACCESS_AI",
        Text,
        "<from the preset>",
        "Who may use the AI features (Ask, smart scaling, drafts, pictures made by AI) where they are set up. anyone, user, admin or off. Default: user in every preset.",
    )),
    new(s(
        "access.admin",
        "ACCESS_ADMIN",
        Text,
        "admin",
        "Who may use the administration features (ending sessions, the MCP connection details, repository maintenance). admin, user or off; anyone is refused.",
    )),
    new(s(
        "access.shopping_read",
        "ACCESS_SHOPPING_READ",
        Text,
        "<from the preset>",
        "Who may see the shopping lists, the staples and the aisles, when shopping lists are on (shopping.enabled). anyone, user, admin or off. \
         Default: from the preset (kiosk: off; shared and private: user). No preset makes it anyone, also where reading recipes is open.",
    )),
    new(s(
        "access.shopping_write",
        "ACCESS_SHOPPING_WRITE",
        Text,
        "<from the preset>",
        "Who may change the shopping lists: their lines, ticks, the recipes on them, the staples and the aisles. anyone, user, admin or off. \
         Default: from the preset (kiosk: off; shared and private: user). anyone gets the same checks as other changes without a login.",
    )),
    new(s(
        "access.meal_plan_read",
        "ACCESS_MEAL_PLAN_READ",
        Text,
        "<from the preset>",
        "Who may see the meal plan, when it is on (meal_plan.enabled). anyone, user, admin or off. \
         Default: from the preset (kiosk: off; shared and private: user). No preset makes it anyone, also where reading recipes is open.",
    )),
    new(s(
        "access.meal_plan_write",
        "ACCESS_MEAL_PLAN_WRITE",
        Text,
        "<from the preset>",
        "Who may change the meal plan: add, change, move and remove its entries. anyone, user, admin or off. \
         Default: from the preset (kiosk: off; shared and private: user). anyone gets the same checks as other changes without a login.",
    )),
    new(s(
        "access.open_write_limit",
        "ACCESS_OPEN_WRITE_LIMIT",
        Int,
        "60",
        "Open editing (a group above set to anyone): the most changes one client address may make without a login in one window.",
    )),
    new(s(
        "access.open_write_window_secs",
        "ACCESS_OPEN_WRITE_WINDOW_SECS",
        Int,
        "60",
        "Length of that window in seconds (1 to 86400).",
    )),
    // ----- [mcp] -------------------------------------------------------------------------------
    secret("mcp.token", "MCP_TOKEN", "Bearer token for /mcp. It does not work on the web API. When it is set here it is fixed. Unset: an administrator generates and replaces the token in the web UI (\"Connect an AI assistant\"); it is kept in <data directory>/secrets/mcp-token."),
    s(
        "mcp.stdio_actor",
        "MCP_STDIO_ACTOR",
        Text,
        "<stdio:unix user>",
        "Name recorded for changes made through `simmer mcp-stdio`. Default: stdio:<name of the unix user running it>.",
    ),
    // ----- feature switches: [mcp] mode, [ai] enabled, [ai.features] (src/features.rs) -----------
    new(s(
        "mcp.mode",
        "MCP_MODE",
        Text,
        "read-write",
        "What AI assistants may do over MCP: off, read-only or read-write. It applies to /mcp and to `simmer mcp-stdio` alike. \
         off: /mcp answers that MCP is switched off and `simmer mcp-stdio` does not start. read-only: only the tools that change nothing are offered. \
         /mcp needs the token in every mode.",
    )),
    new(s(
        "mcp.allowed_origins",
        "MCP_ALLOWED_ORIGINS",
        List,
        "",
        "Origins (scheme://host[:port]) of web pages that may call /mcp from a browser, besides this server's own address. \
         A request to /mcp that carries any other Origin is refused; MCP clients that are not browsers send none and are not affected.",
    )),
    // ----- [mcp.oidc] (src/oidc/settings.rs); none is a secret. The live ones are the group
    // `mcp_oidc` of src/setup/change.rs, the rest is read at start only ----------------------
    new(s(
        "mcp.oidc.enabled",
        "MCP_OIDC_ENABLED",
        Bool,
        "false",
        "Accept access tokens from an OIDC provider at /mcp, besides the shared token. Off: nothing about /mcp changes. \
         Changed in Settings, Sign in with an OIDC provider, without a restart, as are the other settings shown there; \
         the ones that say so are read at start only.",
    )),
    new(s(
        "mcp.oidc.provider",
        "MCP_OIDC_PROVIDER",
        Text,
        "",
        "The provider in use, when it is one Simmer was tried with: authelia, authentik, keycloak or pocket-id. Empty: another provider. \
         It sets the default of mcp.oidc.scopes_advertised, the notes of the Test button and the examples on the settings page; \
         it does not change how a token is checked.",
    )),
    new(s(
        "mcp.oidc.issuer",
        "MCP_OIDC_ISSUER",
        Text,
        "",
        "Issuer address of the provider. Required when mcp.oidc.enabled is true. \
         It must equal the iss of the tokens and the issuer of the discovery document exactly, a trailing slash included.",
    )),
    new(s(
        "mcp.oidc.discovery_url",
        "MCP_OIDC_DISCOVERY_URL",
        Text,
        "",
        "Address of the provider's discovery document. Unset: the issuer with /.well-known/openid-configuration. \
         Set it when the document is elsewhere, or when the server reaches the provider by another address. Read at start only; a change needs a restart.",
    )),
    new(s(
        "mcp.oidc.jwks_url",
        "MCP_OIDC_JWKS_URL",
        Text,
        "",
        "Address of the provider's signing keys. Unset: the jwks_uri of the discovery document. \
         Set it when the server reaches the provider by another address than the one the document names; the discovery document is then not needed. Read at start only; a change needs a restart.",
    )),
    new(s(
        "mcp.oidc.audience",
        "MCP_OIDC_AUDIENCE",
        List,
        "",
        "Audiences a token may carry (its aud). Default: the address of /mcp (mcp.oidc.resource) alone. \
         Set it where the provider cannot put that address into aud, for example to the client ID.",
    )),
    new(s(
        "mcp.oidc.resource",
        "MCP_OIDC_RESOURCE",
        Text,
        "<PUBLIC_ORIGIN/mcp>",
        "The address of /mcp as clients use it. It is told to clients in the metadata document. Default: server.public_origin with /mcp. \
         One of the two must be set to switch OIDC on.",
    )),
    new(s(
        "mcp.oidc.allowed_algs",
        "MCP_OIDC_ALLOWED_ALGS",
        List,
        "RS256, ES256, EdDSA",
        "Signature algorithms a token may use. Allowed: RS256, RS384, RS512, PS256, PS384, PS512, ES256, ES384 and EdDSA. \
         none and the HS algorithms are refused. Read at start only; a change needs a restart.",
    )),
    new(s(
        "mcp.oidc.require_at_jwt",
        "MCP_OIDC_REQUIRE_AT_JWT",
        Bool,
        "false",
        "true: a token's typ must be at+jwt or application/at+jwt. Switch it on for providers that follow RFC 9068.",
    )),
    new(s(
        "mcp.oidc.jwks_cache_ttl_secs",
        "MCP_OIDC_JWKS_CACHE_TTL_SECS",
        Int,
        "3600",
        "Seconds the provider's keys are used without a successful refresh. After that they are dropped. At least 1. Read at start only; a change needs a restart.",
    )),
    new(s(
        "mcp.oidc.jwks_min_refresh_secs",
        "MCP_OIDC_JWKS_MIN_REFRESH_SECS",
        Int,
        "60",
        "Fewest seconds between two fetches of the keys, on an unknown key ID or when no keys are held. At least 1. Read at start only; a change needs a restart.",
    )),
    new(s(
        "mcp.oidc.clock_skew_secs",
        "MCP_OIDC_CLOCK_SKEW_SECS",
        Int,
        "60",
        "Seconds of clock difference allowed when the times in a token (exp, nbf, iat) are checked. At most 600. Read at start only; a change needs a restart.",
    )),
    new(s(
        "mcp.oidc.scope_read",
        "MCP_OIDC_SCOPE_READ",
        Text,
        "",
        "A token with this scope may read. No default. A scope name or mcp.oidc.groups_claim must be set to switch OIDC on.",
    )),
    new(s(
        "mcp.oidc.scope_write",
        "MCP_OIDC_SCOPE_WRITE",
        Text,
        "",
        "A token with this scope may read and change, as far as mcp.mode allows. No default.",
    )),
    new(s(
        "mcp.oidc.scopes_advertised",
        "MCP_OIDC_SCOPES_ADVERTISED",
        List,
        "<read scope, and write scope>",
        "Scopes clients are told to request. Default: mcp.oidc.scope_read, and mcp.oidc.scope_write while mcp.mode is read-write, \
         followed by the scopes the provider of mcp.oidc.provider needs. Add offline_access, openid, profile or a groups scope when another provider needs them.",
    )),
    new(s(
        "mcp.oidc.groups_claim",
        "MCP_OIDC_GROUPS_CLAIM",
        Text,
        "",
        "Name of the token claim that lists the user's groups, for example groups. Setting it switches the group mapping on; \
         unset, groups in a token are ignored. Only a flat claim name works.",
    )),
    new(s(
        "mcp.oidc.group_read",
        "MCP_OIDC_GROUP_READ",
        Text,
        "simmer-reader",
        "Members of this group may read. One group name, compared exactly, case included. It counts only when mcp.oidc.groups_claim is set.",
    )),
    new(s(
        "mcp.oidc.group_write",
        "MCP_OIDC_GROUP_WRITE",
        Text,
        "simmer-writer",
        "Members of this group may read and change, as far as mcp.mode allows. One group name, compared exactly. It counts only when mcp.oidc.groups_claim is set.",
    )),
    new(s(
        "mcp.oidc.username_claim",
        "MCP_OIDC_USERNAME_CLAIM",
        Text,
        "",
        "Claim whose value names the user in the history. Unset: oidc:<sub>. Choose a claim users cannot change at the provider.",
    )),
    new(s(
        "mcp.oidc.allowed_clients",
        "MCP_OIDC_ALLOWED_CLIENTS",
        List,
        "",
        "Client IDs whose tokens are accepted, compared with azp, or client_id when azp is missing. Unset: any client. Read at start only; a change needs a restart.",
    )),
    new(s(
        "mcp.oidc.tls_ca",
        "MCP_OIDC_TLS_CA",
        Path,
        "",
        "CA certificate (PEM) that signed the provider's certificate, for fetching the discovery document and the keys. Unset: the system's trusted certificates.",
    )),
    new(s(
        "mcp.oidc.require_https",
        "MCP_OIDC_REQUIRE_HTTPS",
        Bool,
        "true",
        "true: mcp.oidc.resource must be an https:// address, and behind a trusted proxy a sign-in token on a plain-HTTP request is refused. \
         false waives both, for an install on a private network without HTTPS; tokens then travel unencrypted. Read at start only; a change needs a restart.",
    )),
    new(s(
        "mcp.oidc.allow_insecure_provider",
        "MCP_OIDC_ALLOW_INSECURE_PROVIDER",
        Bool,
        "false",
        "true: the issuer, discovery and key addresses may be plain http://. Without it only localhost may be. \
         Keys fetched without TLS can be swapped by anyone on the network path. Read at start only; a change needs a restart.",
    )),
    new(s(
        "mcp.oidc.shared_token",
        "MCP_OIDC_SHARED_TOKEN",
        Bool,
        "true",
        "true: the shared token (mcp.token) still works beside OIDC. false: while OIDC is on, the shared token is not accepted and not generated.",
    )),
    new(s(
        "ai.enabled",
        "AI_ENABLED",
        Bool,
        "true",
        "Master switch of every AI feature. false: nothing is ever sent to an AI endpoint, whatever the ai.features switches say. \
         true alone turns nothing on: a feature also needs its endpoint and model (ai.base_url, ai.model).",
    )),
    new(s("ai.features.ask", "AI_FEATURE_ASK", Bool, "true", "Ask: questions about a recipe, and on the home screen questions about cooking or about using Simmer.")),
    new(s("ai.features.smart_scale", "AI_FEATURE_SMART_SCALE", Bool, "true", "Smart (AI) scaling. Linear scaling needs no AI and is always there.")),
    new(s(
        "ai.features.drafts",
        "AI_FEATURE_DRAFTS",
        Bool,
        "true",
        "Recipe drafts made by the model: from pasted text, pictures, video links, and web pages without recipe data. \
         A web page that carries structured recipe data is drafted without AI and is always there.",
    )),
    new(s("ai.features.picture_gen", "AI_FEATURE_PICTURE_GEN", Bool, "true", "Pictures made by AI. Uploading pictures needs no AI and is always there.")),
    new(s(
        "ai.features.shopping",
        "AI_FEATURE_SHOPPING",
        Bool,
        "true",
        "Shopping list suggestions: the aisle of a new food, and a result for amounts that cannot simply be added. \
         Without it a list still works, with rules alone. Needs shopping lists on (shopping.enabled).",
    )),
    new(s(
        "ai.features.plan_suggest",
        "AI_FEATURE_PLAN_SUGGEST",
        Bool,
        "true",
        "Meal plan suggestions: an AI model picks meals from your recipes for the free days of the plan. \
         Nothing is planned until a person keeps a suggestion. Needs the meal plan on (meal_plan.enabled).",
    )),
    // ----- [ai] --------------------------------------------------------------------------------
    s("ai.base_url", "LLM_BASE_URL", Text, "", "OpenAI-compatible endpoint, usually ending in /v1. Unset: the AI features are off."),
    s("ai.base_url_fallback", "LLM_BASE_URL_FALLBACK", Text, "", "Second endpoint tried when the first cannot be reached."),
    s("ai.model", "LLM_MODEL", Text, "", "Model name for text. Unset: the AI features are off."),
    s("ai.vision_model", "LLM_VISION_MODEL", Text, "", "Model name for drafts from pictures, on the same endpoint. Unset: drafts from pictures are off."),
    s("ai.timeout_secs", "LLM_TIMEOUT_SECS", Int, "180", "Time allowed for one request, both endpoints together, in seconds."),
    s(
        "ai.idle_cold_secs",
        "LLM_IDLE_COLD_SECS",
        Int,
        "300",
        "After this many idle seconds the model is assumed unloaded, so the next call is expected to be slow. Only used for the wait-time estimate.",
    ),
    new(s(
        "ai.draft_reasoning",
        "LLM_DRAFT_REASONING",
        Text,
        "default",
        "How much the model may reason before it answers, for recipe drafts only (from text, pictures, video links and web pages, \
         variations of a recipe and the new dishes of a meal plan suggestion); \
         Ask, scaling, shopping and meal plan suggestions and the Test buttons are not changed. default: nothing is added to the request. \
         off: the request carries \"chat_template_kwargs\": {\"enable_thinking\": false}. low: the request carries \"reasoning_effort\": \"low\". \
         off and low trade some care in the answer for speed: a model that reasons at length can take a minute or more even for a short caption. \
         They are understood by llama.cpp's llama-server and some other OpenAI-compatible servers, and ignored or refused by others. \
         An endpoint that refuses them (answers 400 or 422) is asked again without them, and without response_format if it refuses that too; \
         this is done for each request and noted in the log. Changed in Settings without a restart.",
    )),
    secret("ai.api_key", "LLM_API_KEY", "API key for the endpoint, if it needs one."),
    s("ai.max_question_chars", "LLM_MAX_QUESTION_CHARS", Int, "2000", "Longest question accepted by Ask."),
    s("ai.max_history_turns", "LLM_MAX_HISTORY_TURNS", Int, "8", "Most earlier turns sent with a question."),
    s("ai.max_history_chars", "LLM_MAX_HISTORY_CHARS", Int, "16000", "Most characters over all earlier turns."),
    s("ai.max_response_bytes", "LLM_MAX_RESPONSE_BYTES", Int, "262144", "Largest answer accepted from the model."),
    // ----- [ai.picture_gen] --------------------------------------------------------------------
    s(
        "ai.picture_gen.base_url",
        "IMAGE_GEN_BASE_URL",
        Text,
        "",
        "OpenAI-compatible endpoint that offers /images/generations, usually ending in /v1. Unset: pictures made by AI are off.",
    ),
    s("ai.picture_gen.model", "IMAGE_GEN_MODEL", Text, "", "Model name. Required when ai.picture_gen.base_url is set."),
    s("ai.picture_gen.size", "IMAGE_GEN_SIZE", Text, "1024x1024", "Size asked for, WIDTHxHEIGHT, each side 256 to 2048."),
    s("ai.picture_gen.timeout_secs", "IMAGE_GEN_TIMEOUT_SECS", Int, "300", "Time allowed for one picture, in seconds (1 to 3600)."),
    secret(
        "ai.picture_gen.api_key",
        "IMAGE_GEN_API_KEY",
        "API key for the picture endpoint, if it needs one. Unset while ai.picture_gen.base_url is the same address as ai.base_url: the key of ai.api_key is used.",
    ),
    s("ai.picture_gen.max_concurrent", "IMAGE_GEN_MAX_CONCURRENT", Int, "1", "Pictures generated at the same time (1 to 16)."),
    // ----- [drafts] ----------------------------------------------------------------------------
    s("drafts.max_images", "DRAFT_MAX_IMAGES", Int, "4", "Pictures per draft (1 to 16)."),
    s("drafts.max_image_bytes", "DRAFT_MAX_IMAGE_BYTES", Int, "6291456", "Largest picture of a draft, decoded."),
    s("drafts.max_text_chars", "DRAFT_MAX_TEXT_CHARS", Int, "60000", "Longest pasted text; also the most text taken from a web page."),
    s("drafts.fetch_max_bytes", "DRAFT_FETCH_MAX_BYTES", Int, "2097152", "Largest web page read."),
    s("drafts.fetch_timeout_secs", "DRAFT_FETCH_TIMEOUT_SECS", Int, "15", "Time allowed for fetching one page, redirects included."),
    s(
        "drafts.url_allow_private",
        "DRAFT_URL_ALLOW_PRIVATE",
        Bool,
        "false",
        "Also fetch pages from private, loopback and link-local addresses.",
    ),
    s("drafts.video_ytdlp", "DRAFT_VIDEO_YTDLP", Path, "", "Absolute path of the yt-dlp program. Unset: video links are off."),
    s("drafts.video_timeout_secs", "DRAFT_VIDEO_TIMEOUT_SECS", Int, "90", "Time allowed for one yt-dlp run (5 to 600)."),
    s("drafts.video_max_comments", "DRAFT_VIDEO_MAX_COMMENTS", Int, "20", "Comments asked for, to find the pinned one (0 to 200)."),
    s("drafts.video_sub_langs", "DRAFT_VIDEO_SUB_LANGS", Text, "en.*,en,-live_chat", "Caption languages, as yt-dlp's --sub-langs value."),
    s("drafts.video_max_concurrent", "DRAFT_VIDEO_MAX_CONCURRENT", Int, "2", "yt-dlp runs at the same time (1 to 16)."),
    s(
        "drafts.video_ytdlp_updates",
        "DRAFT_VIDEO_YTDLP_UPDATES",
        Text,
        "managed",
        "Who keeps yt-dlp up to date: managed (administrators install newer releases in Settings, Video import tools; kept in <data directory>/tools/yt-dlp) or external (drafts.video_ytdlp is always used; update it yourself). docs/VIDEO_TOOLS.md.",
    ),
    s(
        "drafts.video_ytdlp_check",
        "DRAFT_VIDEO_YTDLP_CHECK",
        Text,
        "off",
        "Check for a new yt-dlp release by itself: off (only when an administrator presses Check for updates), daily or weekly. Only the server checks, only while video links are on; it asks GitHub's API for the latest release and installs nothing. Changed in Settings, Video import tools, without a restart. docs/VIDEO_TOOLS.md.",
    ),
    new(s(
        "drafts.video_ytdlp_extra_key",
        "DRAFT_VIDEO_YTDLP_EXTRA_KEY",
        Path,
        "",
        "A file with one more OpenPGP public key (armored or binary) that may sign a yt-dlp release, besides yt-dlp's release key built into Simmer: \
         for a change of key at yt-dlp before the next Simmer release. An update installs a release only when the signature of its SHA2-256SUMS \
         verifies with one of the two keys. A file that is named but cannot be read or holds no usable key is a warning at start and refuses every \
         update until it is fixed or the setting removed. Unset: only the built-in key. docs/VIDEO_TOOLS.md.",
    )),
    // ----- [images] ----------------------------------------------------------------------------
    s("images.max_bytes", "IMAGE_MAX_BYTES", Int, "3145728", "Largest picture."),
    s("images.thumb_max_bytes", "IMAGE_THUMB_MAX_BYTES", Int, "307200", "Largest thumbnail."),
    s("images.max_per_recipe", "IMAGE_MAX_PER_RECIPE", Int, "24", "Pictures one recipe may use."),
    s(
        "images.pending_dir",
        "IMAGES_PENDING_DIR",
        Path,
        "<data directory>/pending-images",
        "Where uploaded pictures wait until a recipe is saved. An absolute path.",
    ),
    s("images.pending_ttl_secs", "IMAGES_PENDING_TTL_SECS", Int, "86400", "Uploads no recipe used within this time are deleted (at least 60)."),
    s("images.pending_max_bytes", "IMAGES_PENDING_MAX_BYTES", Int, "268435456", "Total size of waiting uploads."),
    s(
        "images.cache_bytes",
        "IMAGE_CACHE_BYTES",
        Int,
        "16777216",
        "Memory for picture files kept between requests (files up to 1 MiB). 0 turns it off; at most 1 GiB.",
    ),
    s("images.readers", "IMAGE_READERS", Int, "2", "Git processes kept running to read pictures (1 to 16)."),
    // ----- [import] ----------------------------------------------------------------------------
    s("import.roots", "IMPORT_ROOTS", PathList, "<data directory>/import", "Directories on the server that import may read."),
    s("import.max_files", "IMPORT_MAX_FILES", Int, "2000", "Most files in one import."),
    s("import.max_file_bytes", "IMPORT_MAX_FILE_BYTES", Int, "1048576", "Largest imported file (the smaller of this and recipes.max_bytes applies)."),
    s("import.max_total_bytes", "IMPORT_MAX_TOTAL_BYTES", Int, "20000000", "Largest import in total."),
    s("import.upload_max_bytes", "IMPORT_UPLOAD_MAX_BYTES", Int, "536870912", "Largest upload for Import (a backup archive, a zip or recipe files), as it is sent."),
    s("import.unpacked_max_bytes", "IMPORT_UNPACKED_MAX_BYTES", Int, "1073741824", "Most bytes read out of the archives of one upload. Uploads waiting to be applied may use twice this."),
    s("import.archive_max_entries", "IMPORT_ARCHIVE_MAX_ENTRIES", Int, "20000", "Most entries in one uploaded archive."),
    s("import.staging_ttl_secs", "IMPORT_STAGING_TTL_SECS", Int, "3600", "An upload that is not applied within this time is deleted (at least 60)."),
    s(
        "import.git_timeout_secs",
        "IMPORT_GIT_TIMEOUT_SECS",
        Int,
        "120",
        "Import from a git repository: the clone is stopped and nothing is imported after this many seconds (at least 1).",
    ),
    s(
        "import.git_allow_private",
        "IMPORT_GIT_ALLOW_PRIVATE",
        Bool,
        "false",
        "Import from a git repository may reach private, loopback and link-local addresses. Needed for a git server on the home network; leave it off when people you do not trust may import.",
    ),
    s(
        "import.urls_max",
        "IMPORT_URLS_MAX",
        Int,
        "50",
        "Import from web addresses: most addresses read in one batch (1 to 1000; IMPORT_MAX_FILES also applies).",
    ),
    // ----- [recipes] ---------------------------------------------------------------------------
    s("recipes.max_bytes", "MAX_RECIPE_BYTES", Int, "1048576", "Largest recipe text accepted by any write."),
    s("recipes.preview_max_bytes", "PREVIEW_MAX_BYTES", Int, "262144", "Largest text accepted by the preview from someone not logged in."),
    s("recipes.preview_max_concurrent", "PREVIEW_MAX_CONCURRENT", Int, "2", "Previews from people not logged in parsed at the same time."),
    s(
        "recipes.require_revision",
        "REQUIRE_REVISION",
        Bool,
        "true",
        "Updates and deletes must name the revision they change. false is a temporary allowance for old clients.",
    ),
    // ----- [shopping] --------------------------------------------------------------------------
    new(s(
        "shopping.enabled",
        "SHOPPING_ENABLED",
        Bool,
        "false",
        "Shopping lists (docs/SHOPPING_LISTS.md). false: the pages, the API and the MCP tools of the lists are not offered, and nothing is synced; \
         lists that exist are kept. Who may see and change them is access.shopping_read and access.shopping_write. Changed in Settings without a restart.",
    )),
    new(s(
        "shopping.unit_hint",
        "SHOPPING_UNIT_HINT",
        Text,
        "off",
        "Units the lists prefer when they show a total: off (as the recipes say), metric or us.",
    )),
    new(s(
        "shopping.offline",
        "SHOPPING_OFFLINE",
        Bool,
        "false",
        "The shopping lists without a connection (docs/SHOPPING_LISTS.md section 8a): a browser that has opened Simmer keeps the page and a copy of the lists, \
         shows them where the server cannot be reached, and sends the ticks made there when it is back. Needs shopping lists on (shopping.enabled) and https. \
         false: browsers are told to remove what they kept. A lost phone shows its copy of the lists for up to 7 days. Changed in Settings without a restart.",
    )),
    // ----- [shopping.destination] (src/shopping_sync/) ------------------------------------------
    new(s(
        "shopping.destination.type",
        "SHOPPING_DESTINATION_TYPE",
        Text,
        "none",
        "Where the lists go besides Simmer (docs/SHOPPING_LISTS.md section 6): none (Simmer only), webhook (a signed POST of the whole list after every change), home_assistant (a to-do list of Home Assistant) or caldav (a task list on a CalDAV server); docs/SHOPPING_DESTINATIONS.md. \
         Which lists go there is chosen per list by an administrator (docs/SHOPPING_API.md, \"Destinations\"). Another type or address drops the links to the old one here; \
         nothing is deleted there. Changed in Settings without a restart.",
    )),
    new(s(
        "shopping.destination.url",
        "SHOPPING_DESTINATION_URL",
        Text,
        "",
        "The destination's address (http:// or https://; a private address is fine). For the webhook, the address the POST goes to; for Home Assistant, its address; for CalDAV, the server or a task list. Redirects are never followed.",
    )),
    new(s("shopping.destination.user", "SHOPPING_DESTINATION_USER", Text, "", "The user name, for a destination that needs one with its secret.")),
    new(secret(
        "shopping.destination.secret",
        "SHOPPING_DESTINATION_SECRET",
        "The destination's one secret: the webhook's signing secret (HMAC-SHA256 of the body), Home Assistant's long-lived access token, or the CalDAV password or app password. One server has one destination, so it has one secret. \
         Typed into Settings it is kept in <data directory>/secrets/shopping-destination; set by a variable it is fixed. A webhook without a secret sends nothing.",
    )),
    new(s(
        "shopping.destination.direction",
        "SHOPPING_DESTINATION_DIRECTION",
        Text,
        "two_way",
        "What comes back from the destination: two_way (ticks, changed text, deleted and new items), send_and_ticks (only ticks) or send_only (nothing; \
         a change made there to an item Simmer made is overwritten when the destination is next read). A type that cannot take changes back (the webhook) is always send_only.",
    )),
    new(s(
        "shopping.destination.poll_interval_secs",
        "SHOPPING_DESTINATION_POLL_INTERVAL_SECS",
        Int,
        "60",
        "How often Simmer asks the destination for changes made there, in seconds (at least 15). A destination that tells about changes is asked at once.",
    )),
    new(s(
        "shopping.destination.aisle_in_title",
        "SHOPPING_DESTINATION_AISLE_IN_TITLE",
        Bool,
        "false",
        "Put the aisle in front of an item's title (\"Produce: 2 lemons\") where the destination has no categories.",
    )),
    new(s(
        "shopping.destination.recipes_in_description",
        "SHOPPING_DESTINATION_RECIPES_IN_DESCRIPTION",
        Bool,
        "true",
        "Send the line's note and the recipes it is for as the item's description, where the destination has one.",
    )),
    new(s(
        "shopping.destination.keep_ticked_for_a_day",
        "SHOPPING_DESTINATION_KEEP_TICKED_FOR_A_DAY",
        Bool,
        "false",
        "A ticked item stays in the destination for a day and is then deleted there (Simmer's list is not changed). false: it stays there, ticked, until the cart is cleared in Simmer.",
    )),
    new(s(
        "shopping.destination.new_lists",
        "SHOPPING_DESTINATION_NEW_LISTS",
        Text,
        "ask",
        "A list created in Simmer: ask (an administrator chooses where it goes) or create (a list of the same name is made there, where the destination can; a webhook is switched on for it).",
    )),
    new(s(
        "shopping.destination.tls_ca",
        "SHOPPING_DESTINATION_TLS_CA",
        Path,
        "",
        "CA certificate (PEM) that signed the destination's certificate, for one from a private CA. Unset: the system's trusted certificates.",
    )),
    // ----- [meal_plan] -------------------------------------------------------------------------
    new(s(
        "meal_plan.enabled",
        "MEAL_PLAN_ENABLED",
        Bool,
        "false",
        "The meal plan (docs/MEAL_PLAN.md): which recipes are cooked on which day. false: the page, the API and the MCP tools of the plan are not offered; \
         the entries that exist are kept. Who may see and change it is access.meal_plan_read and access.meal_plan_write. Changed in Settings without a restart.",
    )),
    new(s(
        "meal_plan.week_start",
        "MEAL_PLAN_WEEK_START",
        Text,
        "monday",
        "The first day of a week on the meal plan's page: monday, sunday or saturday.",
    )),
    new(s(
        "meal_plan.home_today",
        "MEAL_PLAN_HOME_TODAY",
        Bool,
        "false",
        "A line on Home with today's meals from the plan (recipes and leftovers), for everyone who may see the plan. Changed in Settings without a restart.",
    )),
    new(s(
        "meal_plan.feed_enabled",
        "MEAL_PLAN_FEED_ENABLED",
        Bool,
        "false",
        "The calendar feed (docs/MEAL_PLAN.md 14.7): the plan as an iCalendar file at a private address, for a calendar app to subscribe to. \
         Whoever has the address can read the plan without logging in. Switched off and on again, the address stays the same; \
         Settings, Meal plan, Replace the address makes a new one. Changed in Settings without a restart.",
    )),
    new(s(
        "meal_plan.feed_past_days",
        "MEAL_PLAN_FEED_PAST_DAYS",
        Int,
        "30",
        "How many past days the calendar feed keeps, 0 to 366; 0 keeps today and later only. The server counts from its own day (UTC in a container) and keeps one day more. \
         Changed in Settings without a restart.",
    )),
];

/// Environment variables with the prefix that are not settings: the stdio wrapper's own
/// overrides and the values the build embeds. They never produce an "unknown variable" warning.
pub const OTHER_PREFIXED_VARS: &[&str] = &[
    "SIMMER_ENV_FILE",
    "SIMMER_UNIT_FILE",
    "SIMMER_BIN",
    "SIMMER_SERVICE",
    "SIMMER_USER",
    "SIMMER_GIT_SHA",
    "SIMMER_GIT_SHA_SHORT",
    "SIMMER_GIT_DIRTY",
    "SIMMER_BUILD_TIME",
    "SIMMER_LONG_VERSION",
    // `skip`: start without the setup screen (crate::setup)
    "SIMMER_SETUP",
    // `simmer import --git`: the user name and password or token for the repository
    "SIMMER_IMPORT_GIT_USERNAME",
    "SIMMER_IMPORT_GIT_PASSWORD",
];

pub fn by_name(name: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.name == name)
}

pub fn by_key(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| !s.key.is_empty() && s.key == key)
}
