# Settings reference

<!-- Generated from src/config/settings.rs by `simmer settings-doc`. Do not edit by hand: tests/settings.rs compares this file with the table. -->

Every setting can be given in the config file or as an environment variable. Nothing has to be set: with no configuration the server keeps a SQLite database and a local recipe repository in its data directory and runs with login, the access token and the AI features off.

## Where a value comes from

The first of these that is set wins:

1. a command-line flag (`--data-dir` and `--config` only; they go before the command, as in `simmer --data-dir /data serve`);
2. the environment variable, `SIMMER_` followed by the name in the tables below;
3. the old variable name without the prefix (`REPO_URL` for `SIMMER_REPO_URL`). Old names are read in this release only, and each one in use is reported in the log at start-up. An old name that is set to something else than its new name stops the start. `DATABASE_URL` is the exception: it stays valid, without a warning;
4. the config file;
5. the default.

An empty value counts as unset. `simmer check-config` prints every setting with its value and where it came from, hides secrets, and exits with an error when the settings are not valid. It does not contact the database, the repository, LDAP or the AI endpoint.

## The config file

TOML, at `<data directory>/config.toml` unless `--config` or `SIMMER_CONFIG` names another file. The file is optional. It must begin with `version = 1`. A key or a table the server does not know is an error that names the key and the file. `deploy/config.example.toml` lists every key.

## Secrets

A secret is never written into the config file: the file names another file that holds it, with the key ending in `_file` (`token_file = "/data/secrets/mcp-token"`). A secret written directly into the config file is refused. As a variable a secret can be given directly (`SIMMER_MCP_TOKEN`) or by file (`SIMMER_MCP_TOKEN_FILE`); the direct value wins. A named file that cannot be read or is empty stops the start. The line end at the end of the file is not part of the secret. The session secret (`auth.session_secret`), the MCP token (`mcp.token`) and the webhook secret (`storage.webhook_secret`) must have at least 32 characters (blanks at either end do not count); a shorter one stops the start, and `simmer check-config` reports it. `openssl rand -hex 32` makes a good one. The session secret and the MCP token the server makes itself when none is set are long enough. The first password of the administrator is the exception: it is given by file only (`SIMMER_ADMIN_PASSWORD_FILE`), and a variable `SIMMER_ADMIN_PASSWORD` stops the start.

## Kinds of value

| Kind | In the config file | As a variable |
|---|---|---|
| text, path | a string in quotes | the text |
| number | a whole number | the number |
| true / false | `true` or `false` | `true`, `false`, `yes`, `no`, `on`, `off`, `1`, `0` |
| list | a list of strings, `["a", "b"]` | separated by commas or spaces |
| list of paths | a list of strings | separated by `:` |

## Top level

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `data_dir` | `SIMMER_DATA_DIR` | path | see the meaning | no | The data directory (also the flag --data-dir). Everything the server writes is inside it unless another setting names a place: the config file, the local recipe repository, the clone and its lock file, the import directory and the pending pictures. Default: $XDG_DATA_HOME/simmer, else $HOME/.local/share/simmer, else simmer-data in the working directory. It must be on a local disk, not a network share. |
| (none) | `SIMMER_CONFIG` | path | `<data directory>/config.toml` | no | Path of the config file (also the flag --config). The file is optional at its default place; a file named with this setting must exist. |

## `[server]`: Listening address, HTTPS proxy, cross-origin access

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `bind` | `SIMMER_BIND` | text | `0.0.0.0:8080` | no | Address and port the HTTP server listens on. Behind an HTTPS proxy on the same host: 127.0.0.1:8080. |
| `public_origin` | `SIMMER_PUBLIC_ORIGIN` | text | unset | no | The address people type to reach this server, for example https://recipes.example.org (scheme://host[:port], no path). With it set, the server answers only to this address (and to server.allowed_hosts) and refuses changes that come from pages of other web sites. Unset: the server answers to any address, and a change by a logged-in person is protected by the token of their login alone. |
| `cookie_secure` | `SIMMER_COOKIE_SECURE` | true / false | `false` | no | Tell the browser to send the login cookie over HTTPS only. Needs server.public_origin to be an https:// address. |
| `trusted_proxies` | `SIMMER_TRUSTED_PROXIES` | list | unset | no | IP addresses or networks (CIDR) of the proxies in front of this server. Only from them does the server believe what a request says about the visitor's address and about HTTPS (the X-Forwarded-For and X-Forwarded-Proto headers). |
| `require_https_login` | `SIMMER_REQUIRE_HTTPS_LOGIN` | true / false | `false` | no | Accept a login only when it came over HTTPS, as a trusted proxy reports it, so that no password is taken over plain HTTP. Needs server.trusted_proxies. |
| `cors_allowed_origins` | `SIMMER_CORS_ALLOWED_ORIGINS` | list | unset | no | Origins (scheme://host[:port]) that may read the API from a browser on another site. Empty: none. `*` is refused. |
| `allowed_hosts` | `SIMMER_ALLOWED_HOSTS` | list | unset | no | More host names the server answers to when server.public_origin is set, besides that address (a host name alone matches any port, host:port only that port). |
| `frame_origins` | `SIMMER_FRAME_ORIGINS` | list | unset | no | Sites that may show Simmer inside a frame of their own pages, for example a dashboard: each one as scheme://host[:port], such as https://dashboard.example.org (no path, no `*`; at most 20). Empty: no site may, and browsers show Simmer only on its own. A listed site can put its own content over or around Simmer's page and so lead people into clicks they did not mean: list only sites you control, and be careful on a server where people who are not logged in may change things. A login carries into the frame only when both pages are on the same site (browsers keep the login cookie away from frames of other sites); otherwise the frame shows what a visitor without a login may see. Changed in Settings without a restart. |

## `[database]`: Database

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `url_file` | `SIMMER_DATABASE_URL`, `SIMMER_DATABASE_URL_FILE`, `DATABASE_URL` | text | unset | yes | The database. Unset: a SQLite file, simmer.db, in the data directory. A SQLite file elsewhere: sqlite:/path/to/simmer.db (on a local disk). A PostgreSQL server: postgres://user:password@host/database. Without sslmode in the address (that is, sslmode=prefer) the connection is encrypted only if the server offers TLS, so nothing guarantees it; for a server on another computer add ?sslmode=require (always encrypted, the server's certificate not checked) or ?sslmode=verify-full (encrypted, and the certificate and host name checked; needs sslrootcert=/path/to/ca.crt or an authority the system trusts). It can hold a password, so it is a secret; the old variable name DATABASE_URL stays valid without a warning. |
| `sqlite_cache_bytes` | `SIMMER_SQLITE_CACHE_BYTES` | number | `4194304` | no | SQLite only: page cache of each database connection (up to 8 are open), 1 MiB to 1 GiB. |
| `sqlite_mmap_bytes` | `SIMMER_SQLITE_MMAP_BYTES` | number | `134217728` | no | SQLite only: how much of the database file is read through a memory map (the system's file cache, shared by all connections). 0 turns it off; at most 4 GiB. |
| `sqlite_temp_store` | `SIMMER_SQLITE_TEMP_STORE` | text | `memory` | no | SQLite only: where large sorts and temporary tables go, memory or file. |

## `[storage]`: Recipe repository (git) and the local clone

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `repo_url` | `SIMMER_REPO_URL` | text | `file://<data directory>/recipes.git` | no | Git address of the recipes repository. file://<path>: a local bare repository, created on the first start. ssh://...: a git server, with storage.ssh_key and storage.known_hosts. https://...: a git server, with storage.https_token_file when it asks for a password. |
| `repo_dir` | `SIMMER_REPO_DIR` | path | `<data directory>/repo` | no | The server's working clone. Its lock file (<name>.lock) is created beside it. |
| `repo_branch` | `SIMMER_REPO_BRANCH` | text | `main` | no | Branch the recipes are on. |
| `repo_full_name` | `SIMMER_REPO_FULL_NAME` | text | unset | no | owner/name of the repository as the git server reports it in push webhooks. Unset: every webhook is ignored (the server still polls). |
| `ssh_key` | `SIMMER_GIT_SSH_KEY` | path | unset | no | Private SSH key for the git server. A plain path: no white space, %, ${, quotes or backslashes, and not starting with ~ or -. Unset: ssh's own default keys. No ssh configuration file (~/.ssh/config, /etc/ssh/ssh_config) is read. |
| `known_hosts` | `SIMMER_GIT_KNOWN_HOSTS` | path | unset | no | known_hosts file with the git server's host key. A plain path, as for storage.ssh_key. Unset: ssh's own default file. Host keys are always checked. |
| `https_token_file` | `SIMMER_GIT_HTTPS_TOKEN`, `SIMMER_GIT_HTTPS_TOKEN_FILE` | text | unset | yes | Password or access token for a recipes repository reached over https://. It is given only to the server named in storage.repo_url, and never over http:// to another machine. Git configuration files of the service account (~/.gitconfig) are not read, so a credential helper set there is not used. Unset: no credentials are sent. |
| `https_username` | `SIMMER_GIT_HTTPS_USERNAME` | text | `git` | no | User name that goes with storage.https_token_file. Most git servers accept any name with an access token; some want the account's name. Unset: the user name in storage.repo_url, else git. |
| `recipes_subdir` | `SIMMER_RECIPES_SUBDIR` | text | unset | no | Directory inside the repository where new recipes are written. Unset: the repository root. |
| `sync_interval_secs` | `SIMMER_SYNC_INTERVAL_SECS` | number | `300` | no | How often the server fetches the repository, in seconds (at least 10 is used). |
| `author_name` | `SIMMER_GIT_AUTHOR_NAME` | text | `Simmer` | no | Name on the server's commits. |
| `author_email` | `SIMMER_GIT_AUTHOR_EMAIL` | text | `simmer@localhost` | no | Address on the server's commits. Only commits by this name and address are trusted as records of the server's own operations, so keep it the same for the life of a repository. |
| `webhook_secret_file` | `SIMMER_WEBHOOK_SECRET`, `SIMMER_WEBHOOK_SECRET_FILE` | text | unset | yes | Shared secret that signs push webhooks from the git server. Unset: webhooks are refused. |
| `index_max_file_bytes` | `SIMMER_INDEX_MAX_FILE_BYTES` | number | `4000000` | no | Largest .cook file the indexer reads. Must be at least 4096 above recipes.max_bytes. |

## `[auth]`: Login sessions and who is an administrator

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `session_secret_file` | `SIMMER_SESSION_SECRET`, `SIMMER_SESSION_SECRET_FILE` | text | unset | yes | Key that signs session cookies. Unset: the server makes one on its first start and keeps it in <data directory>/secrets/session-secret. |
| `admin_users` | `SIMMER_ADMIN_USERS` | list | unset | no | LDAP user names that are administrators (advanced LDAP method only; a local account has its own role). |
| `recheck_secs` | `SIMMER_AUTHZ_RECHECK_SECS` | number | `900` | no | How often an open session's permission to log in is checked again, in seconds. |

## `[auth.ldap]`: LDAP directory

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `url` | `SIMMER_LDAP_URL` | text | unset | no | Address of the LDAP server, for example ldap://ldap.example.org:389 (StartTLS is always used). Unset: LDAP login is off. |
| `bind_dn` | `SIMMER_LDAP_BIND_DN` | text | unset | no | Advanced method: DN of the service account the server searches with. |
| `bind_password_file` | `SIMMER_LDAP_BIND_PASSWORD`, `SIMMER_LDAP_BIND_PASSWORD_FILE` | text | unset | yes | Advanced method: password of the service account. Set: the server searches for the user, then binds as the user (the other auth.ldap settings apply). Unset: the simple method, if auth.ldap.name_pattern is set. |
| `tls_ca` | `SIMMER_LDAP_TLS_CA` | path | unset | no | CA certificate (PEM) that signed the LDAP server's certificate. Unset: the system's trusted certificates. |
| `user_base` | `SIMMER_LDAP_USER_BASE` | text | unset | no | DN below which users are searched. |
| `user_filter` | `SIMMER_LDAP_USER_FILTER` | text | `(&(objectClass=posixAccount)(uid=%s))` | no | Search filter for a user; %s is the name typed at login. |
| `allowed_group` | `SIMMER_LDAP_ALLOWED_GROUP` | text | unset | no | DN of a group whose members may log in. With neither this nor auth.ldap.allowed_users, everyone the search finds may. |
| `allowed_users` | `SIMMER_LDAP_ALLOWED_USERS` | list | unset | no | User names that may log in. |
| `admin_group` | `SIMMER_LDAP_ADMIN_GROUP` | text | unset | no | DN of a group whose members are administrators. |
| `name_pattern` | `SIMMER_LDAP_NAME_PATTERN` | text | unset | no | Simple method: what the server binds as, with {name} for the name typed at login, for example uid={name},ou=users,dc=example,dc=org or {name}@example.org. With auth.ldap.url and this, and no service account, the server binds directly as the user: everyone the directory accepts is a user, nobody from the directory is an administrator, and open sessions are not checked again. When the service account (auth.ldap.bind_password) is set too, the advanced method is used and this is ignored. |

## `[auth.local]`: Local accounts

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `enabled` | `SIMMER_AUTH_LOCAL_ENABLED` | true / false | `true` | no | Local accounts: names and passwords kept by this server (the password as an Argon2id hash). The account named admin is the fallback administrator; `simmer set-admin-password` creates it or resets its password. A name with a local account never logs in through LDAP. docs/LOGIN.md. |
| `admin_password_file` | `SIMMER_ADMIN_PASSWORD_FILE` | text | unset | yes | A file that holds the first password of the administrator account (admin), for an installation nobody sits in front of. When the server starts and there is no account named admin, it creates the account with this password (at least 8 characters, one line). When the account exists the file is not used: it never changes a password, so the password can be changed in the web UI afterwards. By file only: there is no variable that holds the password itself. The file is read at every start, so keep it readable or take the setting out again. |

## `[access]`: Who may do what

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `preset` | `SIMMER_ACCESS_PRESET` | text | `shared` | no | Starting point for the levels below: kiosk (reading is open, nobody needs to log in, changes are off unless a key below opens them), shared (reading is open, changes and the AI features need a logged-in user) or private (everything needs a login). A key below overrides the preset for its group. docs/ACCESS.md. |
| `read` | `SIMMER_ACCESS_READ` | text | see the meaning | no | Who may read recipes, pictures, tags, the search and the export: anyone, user (logged in), admin or off. Default: from the preset (kiosk and shared: anyone; private: user). |
| `add` | `SIMMER_ACCESS_ADD` | text | see the meaning | no | Who may create recipes; file import follows it. anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user). |
| `modify` | `SIMMER_ACCESS_MODIFY` | text | see the meaning | no | Who may change recipes; tags, categories, pictures and the bulk edits follow it. anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user). |
| `remove` | `SIMMER_ACCESS_REMOVE` | text | see the meaning | no | Who may delete recipes. anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user). |
| `note` | `SIMMER_ACCESS_NOTE` | text | see the meaning | no | Who may add a note to a recipe. anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user). |
| `ai` | `SIMMER_ACCESS_AI` | text | see the meaning | no | Who may use the AI features (Ask, smart scaling, drafts, pictures made by AI) where they are set up. anyone, user, admin or off. Default: user in every preset. |
| `admin` | `SIMMER_ACCESS_ADMIN` | text | `admin` | no | Who may use the administration features (ending sessions, the MCP connection details, repository maintenance). admin, user or off; anyone is refused. |
| `shopping_read` | `SIMMER_ACCESS_SHOPPING_READ` | text | see the meaning | no | Who may see the shopping lists, the staples and the aisles, when shopping lists are on (shopping.enabled). anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user). No preset makes it anyone, also where reading recipes is open. |
| `shopping_write` | `SIMMER_ACCESS_SHOPPING_WRITE` | text | see the meaning | no | Who may change the shopping lists: their lines, ticks, the recipes on them, the staples and the aisles. anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user). anyone gets the same checks as other changes without a login. |
| `meal_plan_read` | `SIMMER_ACCESS_MEAL_PLAN_READ` | text | see the meaning | no | Who may see the meal plan, when it is on (meal_plan.enabled). anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user). No preset makes it anyone, also where reading recipes is open. |
| `meal_plan_write` | `SIMMER_ACCESS_MEAL_PLAN_WRITE` | text | see the meaning | no | Who may change the meal plan: add, change, move and remove its entries. anyone, user, admin or off. Default: from the preset (kiosk: off; shared and private: user). anyone gets the same checks as other changes without a login. |
| `open_write_limit` | `SIMMER_ACCESS_OPEN_WRITE_LIMIT` | number | `60` | no | Open editing (a group above set to anyone): the most changes one client address may make without a login in one window. |
| `open_write_window_secs` | `SIMMER_ACCESS_OPEN_WRITE_WINDOW_SECS` | number | `60` | no | Length of that window in seconds (1 to 86400). |

## `[mcp]`: MCP (AI assistants)

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `token_file` | `SIMMER_MCP_TOKEN`, `SIMMER_MCP_TOKEN_FILE` | text | unset | yes | Bearer token for /mcp. It does not work on the web API. When it is set here it is fixed. Unset: an administrator generates and replaces the token in the web UI ("Connect an AI assistant"); it is kept in <data directory>/secrets/mcp-token. |
| `stdio_actor` | `SIMMER_MCP_STDIO_ACTOR` | text | see the meaning | no | Name recorded for changes made through `simmer mcp-stdio`. Default: stdio:<name of the unix user running it>. |
| `mode` | `SIMMER_MCP_MODE` | text | `read-write` | no | What AI assistants may do over MCP: off, read-only or read-write. It applies to /mcp and to `simmer mcp-stdio` alike. off: /mcp answers that MCP is switched off and `simmer mcp-stdio` does not start. read-only: only the tools that change nothing are offered. /mcp needs the token in every mode. |
| `allowed_origins` | `SIMMER_MCP_ALLOWED_ORIGINS` | list | unset | no | Origins (scheme://host[:port]) of web pages that may call /mcp from a browser, besides this server's own address. A request to /mcp that carries any other Origin is refused; MCP clients that are not browsers send none and are not affected. |

## `[mcp.oidc]`: Sign-in to /mcp with an OIDC provider

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `enabled` | `SIMMER_MCP_OIDC_ENABLED` | true / false | `false` | no | Accept access tokens from an OIDC provider at /mcp, besides the shared token. Off: nothing about /mcp changes. Changed in Settings, Sign in with an OIDC provider, without a restart, as are the other settings shown there; the ones that say so are read at start only. |
| `provider` | `SIMMER_MCP_OIDC_PROVIDER` | text | unset | no | The provider in use, when it is one Simmer was tried with: authelia, authentik, keycloak or pocket-id. Empty: another provider. It sets the default of mcp.oidc.scopes_advertised, the notes of the Test button and the examples on the settings page; it does not change how a token is checked. |
| `issuer` | `SIMMER_MCP_OIDC_ISSUER` | text | unset | no | Issuer address of the provider. Required when mcp.oidc.enabled is true. It must equal the iss of the tokens and the issuer of the discovery document exactly, a trailing slash included. |
| `discovery_url` | `SIMMER_MCP_OIDC_DISCOVERY_URL` | text | unset | no | Address of the provider's discovery document. Unset: the issuer with /.well-known/openid-configuration. Set it when the document is elsewhere, or when the server reaches the provider by another address. Read at start only; a change needs a restart. |
| `jwks_url` | `SIMMER_MCP_OIDC_JWKS_URL` | text | unset | no | Address of the provider's signing keys. Unset: the jwks_uri of the discovery document. Set it when the server reaches the provider by another address than the one the document names; the discovery document is then not needed. Read at start only; a change needs a restart. |
| `audience` | `SIMMER_MCP_OIDC_AUDIENCE` | list | unset | no | Audiences a token may carry (its aud). Default: the address of /mcp (mcp.oidc.resource) alone. Set it where the provider cannot put that address into aud, for example to the client ID. |
| `resource` | `SIMMER_MCP_OIDC_RESOURCE` | text | see the meaning | no | The address of /mcp as clients use it. It is told to clients in the metadata document. Default: server.public_origin with /mcp. One of the two must be set to switch OIDC on. |
| `allowed_algs` | `SIMMER_MCP_OIDC_ALLOWED_ALGS` | list | `RS256, ES256, EdDSA` | no | Signature algorithms a token may use. Allowed: RS256, RS384, RS512, PS256, PS384, PS512, ES256, ES384 and EdDSA. none and the HS algorithms are refused. Read at start only; a change needs a restart. |
| `require_at_jwt` | `SIMMER_MCP_OIDC_REQUIRE_AT_JWT` | true / false | `false` | no | true: a token's typ must be at+jwt or application/at+jwt. Switch it on for providers that follow RFC 9068. |
| `jwks_cache_ttl_secs` | `SIMMER_MCP_OIDC_JWKS_CACHE_TTL_SECS` | number | `3600` | no | Seconds the provider's keys are used without a successful refresh. After that they are dropped. At least 1. Read at start only; a change needs a restart. |
| `jwks_min_refresh_secs` | `SIMMER_MCP_OIDC_JWKS_MIN_REFRESH_SECS` | number | `60` | no | Fewest seconds between two fetches of the keys, on an unknown key ID or when no keys are held. At least 1. Read at start only; a change needs a restart. |
| `clock_skew_secs` | `SIMMER_MCP_OIDC_CLOCK_SKEW_SECS` | number | `60` | no | Seconds of clock difference allowed when the times in a token (exp, nbf, iat) are checked. At most 600. Read at start only; a change needs a restart. |
| `scope_read` | `SIMMER_MCP_OIDC_SCOPE_READ` | text | unset | no | A token with this scope may read. No default. A scope name or mcp.oidc.groups_claim must be set to switch OIDC on. |
| `scope_write` | `SIMMER_MCP_OIDC_SCOPE_WRITE` | text | unset | no | A token with this scope may read and change, as far as mcp.mode allows. No default. |
| `scopes_advertised` | `SIMMER_MCP_OIDC_SCOPES_ADVERTISED` | list | see the meaning | no | Scopes clients are told to request. Default: mcp.oidc.scope_read, and mcp.oidc.scope_write while mcp.mode is read-write, followed by the scopes the provider of mcp.oidc.provider needs. Add offline_access, openid, profile or a groups scope when another provider needs them. |
| `groups_claim` | `SIMMER_MCP_OIDC_GROUPS_CLAIM` | text | unset | no | Name of the token claim that lists the user's groups, for example groups. Setting it switches the group mapping on; unset, groups in a token are ignored. Only a flat claim name works. |
| `group_read` | `SIMMER_MCP_OIDC_GROUP_READ` | text | `simmer-reader` | no | Members of this group may read. One group name, compared exactly, case included. It counts only when mcp.oidc.groups_claim is set. |
| `group_write` | `SIMMER_MCP_OIDC_GROUP_WRITE` | text | `simmer-writer` | no | Members of this group may read and change, as far as mcp.mode allows. One group name, compared exactly. It counts only when mcp.oidc.groups_claim is set. |
| `username_claim` | `SIMMER_MCP_OIDC_USERNAME_CLAIM` | text | unset | no | Claim whose value names the user in the history. Unset: oidc:<sub>. Choose a claim users cannot change at the provider. |
| `allowed_clients` | `SIMMER_MCP_OIDC_ALLOWED_CLIENTS` | list | unset | no | Client IDs whose tokens are accepted, compared with azp, or client_id when azp is missing. Unset: any client. Read at start only; a change needs a restart. |
| `tls_ca` | `SIMMER_MCP_OIDC_TLS_CA` | path | unset | no | CA certificate (PEM) that signed the provider's certificate, for fetching the discovery document and the keys. Unset: the system's trusted certificates. |
| `require_https` | `SIMMER_MCP_OIDC_REQUIRE_HTTPS` | true / false | `true` | no | true: mcp.oidc.resource must be an https:// address, and behind a trusted proxy a sign-in token on a plain-HTTP request is refused. false waives both, for an install on a private network without HTTPS; tokens then travel unencrypted. Read at start only; a change needs a restart. |
| `allow_insecure_provider` | `SIMMER_MCP_OIDC_ALLOW_INSECURE_PROVIDER` | true / false | `false` | no | true: the issuer, discovery and key addresses may be plain http://. Without it only localhost may be. Keys fetched without TLS can be swapped by anyone on the network path. Read at start only; a change needs a restart. |
| `shared_token` | `SIMMER_MCP_OIDC_SHARED_TOKEN` | true / false | `true` | no | true: the shared token (mcp.token) still works beside OIDC. false: while OIDC is on, the shared token is not accepted and not generated. |

## `[ai]`: AI text model: Ask, smart scaling, recipe drafts

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `enabled` | `SIMMER_AI_ENABLED` | true / false | `true` | no | Master switch of every AI feature. false: nothing is ever sent to an AI endpoint, whatever the ai.features switches say. true alone turns nothing on: a feature also needs its endpoint and model (ai.base_url, ai.model). |
| `base_url` | `SIMMER_LLM_BASE_URL` | text | unset | no | OpenAI-compatible endpoint, usually ending in /v1. Unset: the AI features are off. |
| `base_url_fallback` | `SIMMER_LLM_BASE_URL_FALLBACK` | text | unset | no | Second endpoint tried when the first cannot be reached. |
| `model` | `SIMMER_LLM_MODEL` | text | unset | no | Model name for text. Unset: the AI features are off. |
| `vision_model` | `SIMMER_LLM_VISION_MODEL` | text | unset | no | Model name for drafts from pictures, on the same endpoint. Unset: drafts from pictures are off. |
| `timeout_secs` | `SIMMER_LLM_TIMEOUT_SECS` | number | `180` | no | Time allowed for one request, both endpoints together, in seconds. |
| `idle_cold_secs` | `SIMMER_LLM_IDLE_COLD_SECS` | number | `300` | no | After this many idle seconds the model is assumed unloaded, so the next call is expected to be slow. Only used for the wait-time estimate. |
| `draft_reasoning` | `SIMMER_LLM_DRAFT_REASONING` | text | `default` | no | How much the model may reason before it answers, for recipe drafts only (from text, pictures, video links and web pages, variations of a recipe and the new dishes of a meal plan suggestion); Ask, scaling, shopping and meal plan suggestions and the Test buttons are not changed. default: nothing is added to the request. off: the request carries "chat_template_kwargs": {"enable_thinking": false}. low: the request carries "reasoning_effort": "low". off and low trade some care in the answer for speed: a model that reasons at length can take a minute or more even for a short caption. They are understood by llama.cpp's llama-server and some other OpenAI-compatible servers, and ignored or refused by others. An endpoint that refuses them (answers 400 or 422) is asked again without them, and without response_format if it refuses that too; this is done for each request and noted in the log. Changed in Settings without a restart. |
| `api_key_file` | `SIMMER_LLM_API_KEY`, `SIMMER_LLM_API_KEY_FILE` | text | unset | yes | API key for the endpoint, if it needs one. |
| `max_question_chars` | `SIMMER_LLM_MAX_QUESTION_CHARS` | number | `2000` | no | Longest question accepted by Ask. |
| `max_history_turns` | `SIMMER_LLM_MAX_HISTORY_TURNS` | number | `8` | no | Most earlier turns sent with a question. |
| `max_history_chars` | `SIMMER_LLM_MAX_HISTORY_CHARS` | number | `16000` | no | Most characters over all earlier turns. |
| `max_response_bytes` | `SIMMER_LLM_MAX_RESPONSE_BYTES` | number | `262144` | no | Largest answer accepted from the model. |

## `[ai.features]`: AI features, one switch each

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `ask` | `SIMMER_AI_FEATURE_ASK` | true / false | `true` | no | Ask: questions about a recipe, and on the home screen questions about cooking or about using Simmer. |
| `smart_scale` | `SIMMER_AI_FEATURE_SMART_SCALE` | true / false | `true` | no | Smart (AI) scaling. Linear scaling needs no AI and is always there. |
| `drafts` | `SIMMER_AI_FEATURE_DRAFTS` | true / false | `true` | no | Recipe drafts made by the model: from pasted text, pictures, video links, and web pages without recipe data. A web page that carries structured recipe data is drafted without AI and is always there. |
| `picture_gen` | `SIMMER_AI_FEATURE_PICTURE_GEN` | true / false | `true` | no | Pictures made by AI. Uploading pictures needs no AI and is always there. |
| `shopping` | `SIMMER_AI_FEATURE_SHOPPING` | true / false | `true` | no | Shopping list suggestions: the aisle of a new food, and a result for amounts that cannot simply be added. Without it a list still works, with rules alone. Needs shopping lists on (shopping.enabled). |
| `plan_suggest` | `SIMMER_AI_FEATURE_PLAN_SUGGEST` | true / false | `true` | no | Meal plan suggestions: an AI model picks meals from your recipes for the free days of the plan. Nothing is planned until a person keeps a suggestion. Needs the meal plan on (meal_plan.enabled). |

## `[ai.picture_gen]`: Pictures made by AI

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `base_url` | `SIMMER_IMAGE_GEN_BASE_URL` | text | unset | no | OpenAI-compatible endpoint that offers /images/generations, usually ending in /v1. Unset: pictures made by AI are off. |
| `model` | `SIMMER_IMAGE_GEN_MODEL` | text | unset | no | Model name. Required when ai.picture_gen.base_url is set. |
| `size` | `SIMMER_IMAGE_GEN_SIZE` | text | `1024x1024` | no | Size asked for, WIDTHxHEIGHT, each side 256 to 2048. |
| `timeout_secs` | `SIMMER_IMAGE_GEN_TIMEOUT_SECS` | number | `300` | no | Time allowed for one picture, in seconds (1 to 3600). |
| `api_key_file` | `SIMMER_IMAGE_GEN_API_KEY`, `SIMMER_IMAGE_GEN_API_KEY_FILE` | text | unset | yes | API key for the picture endpoint, if it needs one. Unset while ai.picture_gen.base_url is the same address as ai.base_url: the key of ai.api_key is used. |
| `max_concurrent` | `SIMMER_IMAGE_GEN_MAX_CONCURRENT` | number | `1` | no | Pictures generated at the same time (1 to 16). |

## `[drafts]`: Recipe drafts: pasted text, pictures, web pages, video links

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `max_images` | `SIMMER_DRAFT_MAX_IMAGES` | number | `4` | no | Pictures per draft (1 to 16). |
| `max_image_bytes` | `SIMMER_DRAFT_MAX_IMAGE_BYTES` | number | `6291456` | no | Largest picture of a draft, decoded. |
| `max_text_chars` | `SIMMER_DRAFT_MAX_TEXT_CHARS` | number | `60000` | no | Longest pasted text; also the most text taken from a web page. |
| `fetch_max_bytes` | `SIMMER_DRAFT_FETCH_MAX_BYTES` | number | `2097152` | no | Largest web page read. |
| `fetch_timeout_secs` | `SIMMER_DRAFT_FETCH_TIMEOUT_SECS` | number | `15` | no | Time allowed for fetching one page, redirects included. |
| `url_allow_private` | `SIMMER_DRAFT_URL_ALLOW_PRIVATE` | true / false | `false` | no | Also fetch pages from private, loopback and link-local addresses. |
| `video_ytdlp` | `SIMMER_DRAFT_VIDEO_YTDLP` | path | unset | no | Absolute path of the yt-dlp program. Unset: video links are off. |
| `video_timeout_secs` | `SIMMER_DRAFT_VIDEO_TIMEOUT_SECS` | number | `90` | no | Time allowed for one yt-dlp run (5 to 600). |
| `video_max_comments` | `SIMMER_DRAFT_VIDEO_MAX_COMMENTS` | number | `20` | no | Comments asked for, to find the pinned one (0 to 200). |
| `video_sub_langs` | `SIMMER_DRAFT_VIDEO_SUB_LANGS` | text | `en.*,en,-live_chat` | no | Caption languages, as yt-dlp's --sub-langs value. |
| `video_max_concurrent` | `SIMMER_DRAFT_VIDEO_MAX_CONCURRENT` | number | `2` | no | yt-dlp runs at the same time (1 to 16). |
| `video_ytdlp_updates` | `SIMMER_DRAFT_VIDEO_YTDLP_UPDATES` | text | `managed` | no | Who keeps yt-dlp up to date: managed (administrators install newer releases in Settings, Video import tools; kept in <data directory>/tools/yt-dlp) or external (drafts.video_ytdlp is always used; update it yourself). docs/VIDEO_TOOLS.md. |
| `video_ytdlp_check` | `SIMMER_DRAFT_VIDEO_YTDLP_CHECK` | text | `off` | no | Check for a new yt-dlp release by itself: off (only when an administrator presses Check for updates), daily or weekly. Only the server checks, only while video links are on; it asks GitHub's API for the latest release and installs nothing. Changed in Settings, Video import tools, without a restart. docs/VIDEO_TOOLS.md. |
| `video_ytdlp_extra_key` | `SIMMER_DRAFT_VIDEO_YTDLP_EXTRA_KEY` | path | unset | no | A file with one more OpenPGP public key (armored or binary) that may sign a yt-dlp release, besides yt-dlp's release key built into Simmer: for a change of key at yt-dlp before the next Simmer release. An update installs a release only when the signature of its SHA2-256SUMS verifies with one of the two keys. A file that is named but cannot be read or holds no usable key is a warning at start and refuses every update until it is fixed or the setting removed. Unset: only the built-in key. docs/VIDEO_TOOLS.md. |

## `[images]`: Recipe pictures

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `max_bytes` | `SIMMER_IMAGE_MAX_BYTES` | number | `3145728` | no | Largest picture. |
| `thumb_max_bytes` | `SIMMER_IMAGE_THUMB_MAX_BYTES` | number | `307200` | no | Largest thumbnail. |
| `max_per_recipe` | `SIMMER_IMAGE_MAX_PER_RECIPE` | number | `24` | no | Pictures one recipe may use. |
| `pending_dir` | `SIMMER_IMAGES_PENDING_DIR` | path | `<data directory>/pending-images` | no | Where uploaded pictures wait until a recipe is saved. An absolute path. |
| `pending_ttl_secs` | `SIMMER_IMAGES_PENDING_TTL_SECS` | number | `86400` | no | Uploads no recipe used within this time are deleted (at least 60). |
| `pending_max_bytes` | `SIMMER_IMAGES_PENDING_MAX_BYTES` | number | `268435456` | no | Total size of waiting uploads. |
| `cache_bytes` | `SIMMER_IMAGE_CACHE_BYTES` | number | `16777216` | no | Memory for picture files kept between requests (files up to 1 MiB). 0 turns it off; at most 1 GiB. |
| `readers` | `SIMMER_IMAGE_READERS` | number | `2` | no | Git processes kept running to read pictures (1 to 16). |

## `[import]`: File import

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `roots` | `SIMMER_IMPORT_ROOTS` | list of paths | `<data directory>/import` | no | Directories on the server that import may read. |
| `max_files` | `SIMMER_IMPORT_MAX_FILES` | number | `2000` | no | Most files in one import. |
| `max_file_bytes` | `SIMMER_IMPORT_MAX_FILE_BYTES` | number | `1048576` | no | Largest imported file (the smaller of this and recipes.max_bytes applies). |
| `max_total_bytes` | `SIMMER_IMPORT_MAX_TOTAL_BYTES` | number | `20000000` | no | Largest import in total. |
| `upload_max_bytes` | `SIMMER_IMPORT_UPLOAD_MAX_BYTES` | number | `536870912` | no | Largest upload for Import (a backup archive, a zip or recipe files), as it is sent. |
| `unpacked_max_bytes` | `SIMMER_IMPORT_UNPACKED_MAX_BYTES` | number | `1073741824` | no | Most bytes read out of the archives of one upload. Uploads waiting to be applied may use twice this. |
| `archive_max_entries` | `SIMMER_IMPORT_ARCHIVE_MAX_ENTRIES` | number | `20000` | no | Most entries in one uploaded archive. |
| `staging_ttl_secs` | `SIMMER_IMPORT_STAGING_TTL_SECS` | number | `3600` | no | An upload that is not applied within this time is deleted (at least 60). |
| `git_timeout_secs` | `SIMMER_IMPORT_GIT_TIMEOUT_SECS` | number | `120` | no | Import from a git repository: the clone is stopped and nothing is imported after this many seconds (at least 1). |
| `git_allow_private` | `SIMMER_IMPORT_GIT_ALLOW_PRIVATE` | true / false | `false` | no | Import from a git repository may reach private, loopback and link-local addresses. Needed for a git server on the home network; leave it off when people you do not trust may import. |
| `urls_max` | `SIMMER_IMPORT_URLS_MAX` | number | `50` | no | Import from web addresses: most addresses read in one batch (1 to 1000; IMPORT_MAX_FILES also applies). |

## `[recipes]`: Recipe size limits and the write contract

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `max_bytes` | `SIMMER_MAX_RECIPE_BYTES` | number | `1048576` | no | Largest recipe text accepted by any write. |
| `preview_max_bytes` | `SIMMER_PREVIEW_MAX_BYTES` | number | `262144` | no | Largest text accepted by the preview from someone not logged in. |
| `preview_max_concurrent` | `SIMMER_PREVIEW_MAX_CONCURRENT` | number | `2` | no | Previews from people not logged in parsed at the same time. |
| `require_revision` | `SIMMER_REQUIRE_REVISION` | true / false | `true` | no | Updates and deletes must name the revision they change. false is a temporary allowance for old clients. |

## `[shopping]`: Shopping lists

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `enabled` | `SIMMER_SHOPPING_ENABLED` | true / false | `false` | no | Shopping lists (docs/SHOPPING_LISTS.md). false: the pages, the API and the MCP tools of the lists are not offered, and nothing is synced; lists that exist are kept. Who may see and change them is access.shopping_read and access.shopping_write. Changed in Settings without a restart. |
| `unit_hint` | `SIMMER_SHOPPING_UNIT_HINT` | text | `off` | no | Units the lists prefer when they show a total: off (as the recipes say), metric or us. |
| `offline` | `SIMMER_SHOPPING_OFFLINE` | true / false | `false` | no | The shopping lists without a connection (docs/SHOPPING_LISTS.md section 8a): a browser that has opened Simmer keeps the page and a copy of the lists, shows them where the server cannot be reached, and sends the ticks made there when it is back. Needs shopping lists on (shopping.enabled) and https. false: browsers are told to remove what they kept. A lost phone shows its copy of the lists for up to 7 days. Changed in Settings without a restart. |

## `[shopping.destination]`: Where shopping lists go: another list app

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `type` | `SIMMER_SHOPPING_DESTINATION_TYPE` | text | `none` | no | Where the lists go besides Simmer (docs/SHOPPING_LISTS.md section 6): none (Simmer only), webhook (a signed POST of the whole list after every change), home_assistant (a to-do list of Home Assistant) or caldav (a task list on a CalDAV server); docs/SHOPPING_DESTINATIONS.md. Which lists go there is chosen per list by an administrator (docs/SHOPPING_API.md, "Destinations"). Another type or address drops the links to the old one here; nothing is deleted there. Changed in Settings without a restart. |
| `url` | `SIMMER_SHOPPING_DESTINATION_URL` | text | unset | no | The destination's address (http:// or https://; a private address is fine). For the webhook, the address the POST goes to; for Home Assistant, its address; for CalDAV, the server or a task list. Redirects are never followed. |
| `user` | `SIMMER_SHOPPING_DESTINATION_USER` | text | unset | no | The user name, for a destination that needs one with its secret. |
| `secret_file` | `SIMMER_SHOPPING_DESTINATION_SECRET`, `SIMMER_SHOPPING_DESTINATION_SECRET_FILE` | text | unset | yes | The destination's one secret: the webhook's signing secret (HMAC-SHA256 of the body), Home Assistant's long-lived access token, or the CalDAV password or app password. One server has one destination, so it has one secret. Typed into Settings it is kept in <data directory>/secrets/shopping-destination; set by a variable it is fixed. A webhook without a secret sends nothing. |
| `direction` | `SIMMER_SHOPPING_DESTINATION_DIRECTION` | text | `two_way` | no | What comes back from the destination: two_way (ticks, changed text, deleted and new items), send_and_ticks (only ticks) or send_only (nothing; a change made there to an item Simmer made is overwritten when the destination is next read). A type that cannot take changes back (the webhook) is always send_only. |
| `poll_interval_secs` | `SIMMER_SHOPPING_DESTINATION_POLL_INTERVAL_SECS` | number | `60` | no | How often Simmer asks the destination for changes made there, in seconds (at least 15). A destination that tells about changes is asked at once. |
| `aisle_in_title` | `SIMMER_SHOPPING_DESTINATION_AISLE_IN_TITLE` | true / false | `false` | no | Put the aisle in front of an item's title ("Produce: 2 lemons") where the destination has no categories. |
| `recipes_in_description` | `SIMMER_SHOPPING_DESTINATION_RECIPES_IN_DESCRIPTION` | true / false | `true` | no | Send the line's note and the recipes it is for as the item's description, where the destination has one. |
| `keep_ticked_for_a_day` | `SIMMER_SHOPPING_DESTINATION_KEEP_TICKED_FOR_A_DAY` | true / false | `false` | no | A ticked item stays in the destination for a day and is then deleted there (Simmer's list is not changed). false: it stays there, ticked, until the cart is cleared in Simmer. |
| `new_lists` | `SIMMER_SHOPPING_DESTINATION_NEW_LISTS` | text | `ask` | no | A list created in Simmer: ask (an administrator chooses where it goes) or create (a list of the same name is made there, where the destination can; a webhook is switched on for it). |
| `tls_ca` | `SIMMER_SHOPPING_DESTINATION_TLS_CA` | path | unset | no | CA certificate (PEM) that signed the destination's certificate, for one from a private CA. Unset: the system's trusted certificates. |

## `[meal_plan]`: Meal plan

| File key | Variable | Kind | Default | Secret | Meaning |
|---|---|---|---|---|---|
| `enabled` | `SIMMER_MEAL_PLAN_ENABLED` | true / false | `false` | no | The meal plan (docs/MEAL_PLAN.md): which recipes are cooked on which day. false: the page, the API and the MCP tools of the plan are not offered; the entries that exist are kept. Who may see and change it is access.meal_plan_read and access.meal_plan_write. Changed in Settings without a restart. |
| `week_start` | `SIMMER_MEAL_PLAN_WEEK_START` | text | `monday` | no | The first day of a week on the meal plan's page: monday, sunday or saturday. |
| `home_today` | `SIMMER_MEAL_PLAN_HOME_TODAY` | true / false | `false` | no | A line on Home with today's meals from the plan (recipes and leftovers), for everyone who may see the plan. Changed in Settings without a restart. |
| `feed_enabled` | `SIMMER_MEAL_PLAN_FEED_ENABLED` | true / false | `false` | no | The calendar feed (docs/MEAL_PLAN.md 14.7): the plan as an iCalendar file at a private address, for a calendar app to subscribe to. Whoever has the address can read the plan without logging in. Switched off and on again, the address stays the same; Settings, Meal plan, Replace the address makes a new one. Changed in Settings without a restart. |
| `feed_past_days` | `SIMMER_MEAL_PLAN_FEED_PAST_DAYS` | number | `30` | no | How many past days the calendar feed keeps, 0 to 366; 0 keeps today and later only. The server counts from its own day (UTC in a container) and keeps one day more. Changed in Settings without a restart. |

## Not settings

`RUST_LOG` sets what is logged (default `info,tower_http=info,sqlx=warn`). `HOME` is where `yt-dlp` keeps its cache. `TEST_DATABASE_URL` is read by the test suite only.
