# Setup and settings API

The API behind the first-run setup screen and the administrator's settings page. The code is
in `src/setup/` (setup mode, the Test calls, the settings API), `src/server.rs` (start-up and
the switch from setup mode to normal operation) and `src/service/live.rs` (settings that
change without a restart).

Contents:

1. [When a server needs setup](#1-when-a-server-needs-setup)
2. [Setup mode](#2-setup-mode)
3. [The setup code](#3-the-setup-code)
4. [Settings in requests and answers](#4-settings-in-requests-and-answers)
5. [Setup API](#5-setup-api)
6. [Test calls](#6-test-calls)
7. [Settings API](#7-settings-api)
8. [What applies without a restart](#8-what-applies-without-a-restart)
9. [Errors](#9-errors)
10. [The files that are written](#10-the-files-that-are-written)
11. [Starting setup over, and changing the database or the recipe store](#11-starting-setup-over-and-changing-the-database-or-the-recipe-store)

All bodies are JSON. Errors have the shape every route of the server uses:
`{"error": {"code": "...", "message": "...", ...}}`.

## 1. When a server needs setup

`simmer serve` decides it at start. It starts in **setup mode** unless one of these is true:

1. The variable `SIMMER_SETUP=skip` is set. This is for unattended installs: the server
   runs with its defaults and whatever the variables say, and never shows the setup screen.
2. The config file exists (`<data directory>/config.toml`, or the file named by `--config` or
   `SIMMER_CONFIG`). Any valid file counts; a file that is not valid stops the start with
   an error, as before.
3. The database (`SIMMER_DATABASE_URL`, or the old name `DATABASE_URL`) **and** the recipe
   store (`SIMMER_REPO_URL`) are both given by environment variables, **and** the server
   has an administrator or needs none from a screen (below).

Rules 1 and 2, and a server that lacks one of the two variables of rule 3, are decided from
the settings alone, before anything is opened.

**A server configured by variables.** The database and the recipe store are the only things
that can be chosen at setup and not afterwards. A server that gets both from its
environment has one thing left to ask: the password of its administrator. So such a server,
with no config file and without `SIMMER_SETUP=skip`, starts normally when the first of these
that applies says so:

| Case | Start |
|---|---|
| Local accounts are switched off by a variable (`SIMMER_AUTH_LOCAL_ENABLED=false`) | normal: there is no account to make |
| A password file is named (`SIMMER_ADMIN_PASSWORD_FILE`) | normal: the start makes the account `admin` with that password if it does not exist ([SETTINGS.md](SETTINGS.md), `auth.local.admin_password_file`) |
| The directory names administrators (the advanced LDAP method with `auth.admin_users` or `auth.ldap.admin_group`) | normal |
| The database holds a local account that is an administrator | normal, as before |
| None of these | **setup mode**: the screen asks for the administrator's password and nothing else |

Only the last two need the database: the server opens it (and brings it up to date, as any
start does), looks for an administrator account, and closes it again before it decides. This
happens in this one case only. If the database cannot be opened, the start fails with a
message that says so; the server does not guess. In the setup mode that follows, the
database and the store are shown as fixed (`fixed: true` in their groups), so the quick
screen has only the password on it; finishing writes the config file, makes the
administrator and serves, on whatever data is already there.

For an installation nobody sits in front of, name a password file
(`SIMMER_ADMIN_PASSWORD_FILE`) or set `SIMMER_SETUP=skip` and run
`simmer set-admin-password` afterwards (on a systemd host
`sudo simmer-admin set-admin-password`, in a container
`docker exec -it <container> simmer set-admin-password`; [LOGIN.md](LOGIN.md)).
Everything else can be changed later on the settings page.

**Upgrading a server that was always configured by variables.** Before this rule such a
server never entered setup mode. It still does not when it has a local administrator
account, a password file, administrators from the directory, or local accounts switched
off. One that has none of these (for example a server nobody ever logged in to) now starts
at the setup screen and serves nothing else until the password is chosen: set
`SIMMER_SETUP=skip` to keep it as it was.

Only `serve` has a setup mode. The other commands (`check-config`, `set-admin-password`,
`mcp-stdio`, `sync`, ...) work as before, with the defaults where nothing is set.

## 2. Setup mode

The database and the recipe repository are not opened. The server answers:

| Request | Answer |
|---|---|
| `GET /` and `GET /assets/...` | the web UI, as always |
| `GET /health` | 200 `{"status": "ok", "version": "...", "commit": "...", "setup_required": true}` |
| `GET /ready` | 503 `{"ready": false, "setup_required": true, "reason": "setup_required", "message": "..."}` |
| `GET /api/setup/state` | 200, see below |
| `POST /api/setup/test/...`, `POST /api/setup/finish` | need the setup code |
| anything else (`/api/me`, `/api/recipes`, `/mcp`, `/images/...`, ...) | 503 `setup_required` |

The 503 of every other route:

```json
{"error": {"code": "setup_required", "message": "this server is not set up yet. Open its address in a browser and enter the setup code from the server's log", "setup_required": true}}
```

So the UI learns that setup is needed in either of two ways: `GET /api/me` answers 503
with the code `setup_required`, or `GET /api/setup/state` answers `"setup_required": true`.

`GET /api/setup/state` also exists on a server in normal operation, where it answers
`{"setup_required": false}` to everyone. The other `/api/setup/` routes
(`POST /api/setup/test/...`, `POST /api/setup/finish`) answer 410 `setup_finished` there,
to everyone and whatever is sent:

```json
{"error": {"code": "setup_finished", "message": "setup is finished: the setup code no longer works. Log in as an administrator and use the settings page"}}
```

## 3. The setup code

The code stops the first person who reaches the port from claiming the server.

- It is made from the system's random source at every start in setup mode: 16 characters
  in four groups, for example `K7QM-2XWD-9RTA-HB4N` (capital letters and digits without
  `0`, `O`, `1`, `I` and `L`).
- It is printed in the log at start, in a line that begins
  `This server is not set up yet.` and ends with the code. A restart makes a new code and
  prints it; there is no other way to see it. It is never written to disk.
- Send it in the header `X-Setup-Code`. Case, dashes and spaces do not matter.
- It is compared in constant time.
- The right code is always accepted. Wrong codes are counted: 10 per client address in 60
  seconds (an IPv6 address counts as its /64 network). After that a wrong code from that
  address gets 429 `too_many_attempts` with `Retry-After` instead of 401. A missing code is
  not counted. The server remembers 4,096 addresses; when they are all in use, new addresses
  share one count. In setup mode no proxy is trusted yet, so behind a proxy every visitor
  counts as the proxy's address.
- It stops working when setup is finished.

| Status | Code | When |
|---|---|---|
| 401 | `setup_code_required` | no `X-Setup-Code` header on a call that needs it |
| 401 | `setup_code_invalid` | the code is wrong |
| 429 | `too_many_attempts` | too many wrong codes; `Retry-After` says how long to wait |
| 410 | `setup_finished` | setup is finished: a request that was on its way while it finished, and every later one |

## 4. Settings in requests and answers

Both APIs name a setting by its **key in the config file**: `access.preset`, `ai.base_url`,
`auth.ldap.url`. The keys, their meaning and their defaults are in `docs/SETTINGS.md`. A
secret is named by its key without `_file` (`ai.api_key`, not `ai.api_key_file`).

### Groups

The screens show the settings in these groups. A setting that is in none of them is changed
in the config file by hand and needs a restart; the settings API lists those under `other`.

| Group | Keys | Changed |
|---|---|---|
| `reach` | `server.public_origin`, `server.cookie_secure`, `server.trusted_proxies`, `server.require_https_login`, `server.allowed_hosts` | at setup and later, live |
| `access` | `access.preset`, `access.read`, `access.add`, `access.modify`, `access.remove`, `access.note`, `access.ai`, `access.admin`, `access.shopping_read`, `access.shopping_write` | at setup and later, live |
| `database` | `database.url` (secret) | at setup only |
| `store` | `storage.repo_url`, `storage.repo_branch`, `storage.ssh_key`, `storage.known_hosts`, `storage.recipes_subdir`, `storage.author_name`, `storage.author_email` | at setup only |
| `ai` | `ai.enabled`, `ai.base_url`, `ai.base_url_fallback`, `ai.model`, `ai.vision_model`, `ai.api_key` (secret), `ai.draft_reasoning`, `ai.features.ask`, `ai.features.smart_scale`, `ai.features.drafts`, `ai.features.picture_gen`, `ai.features.shopping`, `ai.picture_gen.base_url`, `ai.picture_gen.model`, `ai.picture_gen.api_key` (secret) | at setup and later, live |
| `mcp` | `mcp.mode`, `mcp.allowed_origins` | at setup and later, live |
| `mcp_oidc` | `mcp.oidc.enabled`, `mcp.oidc.provider`, `mcp.oidc.issuer`, `mcp.oidc.resource`, `mcp.oidc.scope_read`, `mcp.oidc.scope_write`, `mcp.oidc.scopes_advertised`, `mcp.oidc.groups_claim`, `mcp.oidc.group_read`, `mcp.oidc.group_write`, `mcp.oidc.username_claim`, `mcp.oidc.shared_token`, `mcp.oidc.audience`, `mcp.oidc.require_at_jwt`, `mcp.oidc.tls_ca` | at setup and later, live; the other `mcp.oidc.*` keys are in no group ([MCP.md](MCP.md#sign-in-with-an-oidc-provider)) |
| `ldap` | `auth.ldap.url`, `auth.ldap.name_pattern`, `auth.ldap.bind_dn`, `auth.ldap.bind_password` (secret), `auth.ldap.user_base`, `auth.ldap.user_filter`, `auth.ldap.allowed_group`, `auth.ldap.allowed_users`, `auth.ldap.admin_group`, `auth.admin_users`, `auth.ldap.tls_ca`, `auth.recheck_secs` | at setup and later, live |
| `local_accounts` | `auth.local.enabled` | at setup and later, live |
| `video_tools` | `drafts.video_ytdlp_check` | at setup and later, live; shown in Settings, Video import tools |
| `shopping` | `shopping.enabled`, `shopping.unit_hint` | at setup and later, live; shown in Settings, Shopping lists |

How the choices of the screens map to keys:

| Choice | Keys |
|---|---|
| Reached over plain HTTP | none of the `reach` keys |
| Reached through an HTTPS proxy | `server.public_origin` = the public address, `server.cookie_secure` = true, `server.trusted_proxies` = the proxy's address, `server.require_https_login` = true. `request.suggestion.set` of the setup state holds exactly these for the request at hand |
| Access preset | `access.preset`: `kiosk` (nobody logs in to read; changes are off unless a level opens them), `shared` (anyone reads, a login to change), `private` (a login for everything) |
| Who may add, modify, remove, add a note, use AI | `access.add`, `access.modify`, `access.remove`, `access.note`, `access.ai`: `anyone`, `user`, `admin` or `off`. Unset: the preset's level |
| Database: SQLite in the data directory | no key |
| Database: PostgreSQL | secret `database.url` = `postgres://user:password@host/database` |
| Recipe store: local | no key |
| Recipe store: a git server | `storage.repo_url` (`ssh://git@host/owner/recipes.git` or `git@host:owner/recipes.git`), `storage.repo_branch`, `storage.ssh_key` and `storage.known_hosts` (paths of files on the server). An address that holds a password is refused |
| AI off | `ai.enabled` = false |
| AI on | `ai.enabled` = true, `ai.base_url`, `ai.model`, optionally the secret `ai.api_key` |
| MCP | `mcp.mode`: `off`, `read-only` or `read-write`. When it is not `off` and the server has no token yet, one is generated (shown in "Connect an AI assistant") |
| LDAP off | no `auth.ldap.url` |
| LDAP, simple | `auth.ldap.url`, `auth.ldap.name_pattern` |
| LDAP, advanced | `auth.ldap.url`, `auth.ldap.bind_dn`, secret `auth.ldap.bind_password`, `auth.ldap.user_base`, and optionally the other `ldap` keys |

### A change

The same three fields are used by `POST /api/setup/finish` and `PUT /api/settings`:

```json
{
  "set": {"access.preset": "kiosk", "access.add": "anyone", "ai.enabled": true, "server.trusted_proxies": ["127.0.0.1"]},
  "unset": ["access.remove"],
  "secrets": {"ai.api_key": "sk-...", "auth.ldap.bind_password": null}
}
```

- `set`: key to value. The value's JSON type follows the setting's kind: text and paths are
  strings, numbers are whole numbers, switches are `true` / `false`, lists are arrays of
  strings. `null` or an empty string means the same as naming the key in `unset`.
- `unset`: keys to take out of the config file, so that the default applies again.
- `secrets`: key to secret value. `null` removes the secret. A secret in `set`, or a setting
  that is not a secret in `secrets`, is refused.

Settings that are not named keep their value. A change is all or nothing.

### A setting in an answer

`groups.<group>.fields.<key>` in the setup state and in `GET /api/settings`:

```json
{
  "key": "server.public_origin",
  "kind": "text",
  "secret": false,
  "set": true,
  "value": "https://recipes.example.org",
  "source": "variable",
  "fixed": true,
  "variable": "SIMMER_PUBLIC_ORIGIN",
  "editable": false,
  "applies": "live",
  "help": "The address people type to reach this server, for example https://recipes.example.org ..."
}
```

| Field | Meaning |
|---|---|
| `kind` | `text`, `path`, `number`, `boolean`, `list` or `path_list` |
| `secret` | the setting is a secret; `value` is then always `null` |
| `set` | the setting has a value (for a secret this is all that is told) |
| `value` | the effective value in the JSON type of its kind; `null` when unset or secret |
| `source` | `default`, `file` (the config file) or `variable` (an environment variable or a command-line flag) |
| `fixed` | given by a variable: it cannot be changed through the API |
| `variable` | the variable (or flag) that gives it, when `fixed` |
| `editable` | this API accepts a change of it now |
| `applies` | `live` (a change applies at once), `restart` (changed in the file by hand, applies after a restart) or `locked` (chosen at setup, shown afterwards) |
| `restart_pending` | settings API only, and only for settings that are not `live`: the value on disk differs from the one the running server uses |
| `help` | the setting's description, as in `docs/SETTINGS.md`. It names other settings by their key |

A group also carries `title` and `applies` (`live`, `locked`, or `setup` for a locked group
while it can still be chosen).

A setting that a variable gives is reported as fixed with its source, and a change that
names it is refused with 409 `setting_fixed`. The screens show such a setting and do not
ask for it.

## 5. Setup API

These routes work in setup mode only. On a server that is set up the state says so and the
others answer 410 `setup_finished` (section 2).

### `GET /api/setup/state`

Without the `X-Setup-Code` header (open to everyone, tells nothing about the server):

```json
{"setup_required": true, "code_required": true, "code_header": "X-Setup-Code"}
```

With the code, everything the screen needs. A wrong code is an error and is counted.

```json
{
  "setup_required": true,
  "code_required": true,
  "version": "0.1.0",
  "data_dir": "/data",
  "config_file": "/data/config.toml",
  "request": {
    "host": "recipes.example.org",
    "peer": "172.18.0.2",
    "via_proxy": true,
    "forwarded": {"proto": "https", "host": "recipes.example.org", "for": "203.0.113.7"},
    "https": true,
    "plain_http": false,
    "suggestion": {
      "mode": "https_proxy",
      "public_origin": "https://recipes.example.org",
      "set": {
        "server.public_origin": "https://recipes.example.org",
        "server.cookie_secure": true,
        "server.trusted_proxies": ["172.18.0.2"],
        "server.require_https_login": true
      }
    }
  },
  "admin": {"name": "admin", "min_password_length": 8, "needed": true},
  "defaults": {"set": {"mcp.mode": "off", "ai.enabled": false}},
  "existing": {"database": false, "repository": false},
  "groups": {
    "reach": {"title": "How this server is reached", "applies": "live", "fields": {"server.public_origin": {"...": "..."}}},
    "database": {"title": "Database", "applies": "setup", "fields": {"database.url": {"...": "..."}}}
  },
  "ai_providers": {"list": [{"id": "openai", "...": "..."}], "file": "/data/ai-providers.toml", "file_found": false, "file_error": null}
}
```

- `request` is what this request reveals about how the server is reached. `host` is the
  `Host` header, `peer` the address the connection came from, `forwarded` what
  `X-Forwarded-Proto`, `X-Forwarded-Host`, `X-Forwarded-For` and `Forwarded` said. None of
  it is trusted; it is a suggestion for the screen.
  - Through an HTTPS proxy: `suggestion.mode` is `https_proxy`, and `suggestion.set` holds
    the four settings behind that one answer. The screen shows `public_origin`, asks for one
    confirmation (a ticked box on the quick screen, a choice in the steps) and sends
    `suggestion.set` in `set` of the finish call. Without the confirmation it sends none of
    them: the suggestion is never applied silently.
  - Otherwise: `suggestion.mode` is `http` and `suggestion.set` is empty.
  - `plain_http: true`: show the line that passwords travel unencrypted on this network,
    and carry on.
- `admin.needed` is false when local accounts are switched off by a variable, or when a
  password file is named (`SIMMER_ADMIN_PASSWORD_FILE`: the start that follows the finish
  makes the account from it); then no password is asked.
- On a server whose database and recipe store are both set by variables (section 1),
  `database.url` and `storage.repo_url` are `fixed` in their groups and `existing` is usually
  true for both; the administrator's password is all that is left to ask.
- `defaults.set` is what finishing writes for a new installation when the request does not
  name these keys: MCP off, and AI off unless an endpoint is given. A key that a variable
  gives is not in it. The fields of `groups` tell the same story: a setting that is among
  the defaults is shown with that `value` (`ai.enabled` is `false`, `mcp.mode` is `"off"`),
  so the state as a whole is what a finish that names nothing leads to.
- `existing` says whether the data directory already holds a database file or a local
  repository from an earlier installation. Finishing keeps and uses them.
- `groups` is described in section 4.
- `ai_providers` is the list of provider presets for hosted AI models, as in
  `GET /api/settings` below.

### `POST /api/setup/finish`

Needs the setup code.

```json
{
  "admin_password": "correct horse battery",
  "set": {"access.preset": "shared", "access.remove": "admin", "mcp.mode": "read-only"},
  "unset": [],
  "secrets": {},
  "samples": true
}
```

`admin_password` is the password of the local administrator account `admin` (at least 8
characters). It is required while local accounts are on, and refused when they are off.
With a password file (`SIMMER_ADMIN_PASSWORD_FILE`) it is not required: the account is made
from the file. A password that is sent anyway is the one the account ends up with.
`set`, `unset` and `secrets` are a change as in section 4; any key of any group is accepted.
An empty body with only `admin_password` gives a server with SQLite, a local repository,
the `shared` preset, AI off and MCP off.
`samples` (optional, default `false`) adds the sample recipes once the server runs
([BACKUP.md](BACKUP.md#sample-recipes)). The screen ticks it when `existing.repository` of the
state is false and the recipe store is on this server; a git store may hold recipes already,
so there the box starts unticked.
Shopping lists are off unless `set` names `shopping.enabled = true`, and the meal plan is off
unless it names `meal_plan.enabled = true`. The quick screen offers both under "Features" as
tick boxes, "Shopping lists" and "Meal plan", that start ticked; a box is not shown when a
variable gives its setting, and an unticked box sends nothing. Only the screen turns them on:
a finish call without these keys, a server that was set up before they existed and a server
that is upgraded all keep them off until an administrator switches them on in Settings.
The third box under "Features" is "Use AI features" (`ai.enabled`), unticked, with one line of
what it is for and the rest behind "What does AI add?". Ticked, it opens the provider, the
address, the key and the models on the quick screen, and Finish asks for the address and the
model. What the AI is used for (`ai.features.*`) stays on its step under "More options".

What happens, in order:

1. The request is checked as a whole. The resulting config file is loaded with the same
   loader `simmer check-config` and a start use, with the same environment, so a
   combination that would not start is refused here (422 `invalid_settings`).
2. The secrets are written to `<data directory>/secrets/`, then `config.toml` is written.
3. The server starts for real, in the same process: it opens the database and applies the
   migrations, creates the local repository or clones the git store (which must answer),
   builds the index, creates `admin` with the password, and generates an MCP token when MCP
   is on.
4. With `samples: true`, the sample recipes are imported into the new repository, through the
   ordinary Import (a recipe that is there already is kept). A failure here does not fail
   setup: it is logged, and the answer says so.
5. From the next request on, every route of the server works. No restart.

Answer (200):

```json
{
  "ok": true,
  "setup_required": false,
  "admin": "admin",
  "login": {"local": true, "ldap": false},
  "access": {"preset": "shared", "levels": {"read": "anyone", "add": "user", "modify": "user", "remove": "admin", "note": "user", "ai": "user", "admin": "admin", "shopping_read": "user", "shopping_write": "user"}},
  "mcp": {"mode": "read-only", "token_generated": true},
  "shopping": {"enabled": false},
  "restart_pending": [],
  "warnings": [],
  "samples": {"added": 12, "skipped": 0}
}
```

- `shopping.enabled` says whether shopping lists are on.

- `samples` is there only when the request asked for them: `{"added": 12, "skipped": 0}`
  (`skipped` counts every sample that was not added because the repository has it), or
  `{"error": "the sample recipes were not added: ... Setup is finished; the Import page can add
  them later"}`. Setup is finished either way. When only some of the twelve fail, the answer
  has both the counts and `error`.
- `restart_pending` lists keys that were saved and need a restart. At setup that can only
  be `server.bind`, when it was among `set`: the process keeps listening where it was
  started.
- `warnings` are remarks about the settings for the person at the screen: things that are
  allowed and worth a second look, in plain words, each naming its settings by key
  (`"Passwords are accepted over plain HTTP (server.require_https_login is off): ..."`).
  They are about the same things as the warnings `simmer check-config` prints, which are
  worded for whoever starts the server. A feature that is switched on and cannot work is
  among them, see "Settings that are taken although a feature cannot work" in section 7.
- The answer does not log anyone in. The screen then loads `GET /api/me` and shows the
  login form; the administrator logs in as `admin` with the password just chosen.

When the server cannot start with the settings, the answer is 422 `setup_failed`:

```json
{"error": {"code": "setup_failed", "message": "setup could not be finished: the recipe store cannot be used: the git server refused the connection (check the address and the port). Nothing was saved; correct the settings and try again", "detail": "ssh: connect to host git.example.org port 22: Connection refused", "setting": "storage.repo_url"}}
```

- `message` is a plain sentence about the cause.
- `detail`, when present, is what git or the database said: one line, at most about 200
  characters, without the lines git adds to every failure and with the user part of any
  address in it replaced by `***`.
- `setting`, when present, is the key to look at: `storage.repo_url` for the recipe store,
  `database.url` for the database.

When a step fails, the answer says why (422 `setup_failed`, or the error of the check that
failed), the server stays in setup mode with the same code, and nothing is left behind: the
config file and the secrets of this attempt are removed, and so is what the attempt created
inside the data directory (a new SQLite file, a new local repository, a new clone). Data
that existed before is never removed. Tables created in a PostgreSQL database are left
there; they are harmless and are used by the next attempt.

## 6. Test calls

Each tries one service with values that are not saved yet. In setup mode they are
`POST /api/setup/test/<name>` with the setup code; on a running server
`POST /api/settings/test/<name>` for a logged-in administrator (session cookie and
`X-CSRF-Token`). Request and answer are the same in both places. `oidc` is on a running
server only ([below](#oidc)) and takes a change, not fields of its own. Without the code or an
administrator's session nothing is contacted, so the calls cannot be used by a stranger to
reach addresses from the server.

A field that is left out is taken from the settings the server has. A saved secret is only
ever used against the saved address: the saved AI key is sent only to the saved endpoint
(and to a picture endpoint at that same address that has no key of its own, as the picture
client does; see `ai` below), and the saved LDAP password is used only with the saved server
and service account.

Every answer is 200 with this shape, whether the test passed or not. A 4xx answer means
the request itself was wrong.

```json
{
  "ok": false,
  "summary": "there is no branch main (the repository has: master)",
  "checks": [
    {"id": "reach", "ok": true, "message": "the repository can be reached and read"},
    {"id": "branch", "ok": false, "message": "there is no branch main (the repository has: master)"}
  ]
}
```

`ok` is true when every check passed. `summary` is the message of the first check that
failed, or of the last check. An answer may also have `notes`: a list of sentences that
neither pass nor fail, such as what was not checked (the field is left out when there are
none). No answer ever contains a secret: not the database address, a key or a password.

A check that failed because git failed says what could not be done, then the cause in plain
words where it is one the server knows (the name is not known, the connection was refused,
no answer, the host key is not known, the key was refused, no repository there), then git's
own words in brackets, short and without credentials:
`the repository cannot be reached: the git server refused the connection (check the address and the port) (git said: ssh: connect to host git.example.org port 22: Connection refused)`.

### `database`

Request: `{"kind": "sqlite"}` (the file `simmer.db` in the data directory),
`{"kind": "postgres", "url": "postgres://user:password@host/database"}`, or `{}` for the
database the server is set to use.

Checks: `connect`, `index`. Extra fields: `backend` (`sqlite` or `postgres`), `version`
(`"PostgreSQL 16.4"`, `"SQLite 3.46.0"`, `null` for a file that does not exist yet),
`exists`, `simmer_index` (it has Simmer's tables), `recipes` (how many, or `null`), and
`file` for SQLite. Nothing is created or changed: a SQLite file that does not exist is not
made by the test.

```json
{"ok": true, "summary": "it holds no Simmer index yet; the server creates its tables on the first start", "backend": "postgres", "version": "PostgreSQL 16.4", "exists": true, "simmer_index": false, "recipes": null, "checks": [{"id": "connect", "ok": true, "message": "connected: PostgreSQL 16.4"}, {"id": "index", "ok": true, "message": "it holds no Simmer index yet; the server creates its tables on the first start"}]}
```

### `store`

Request: `{"kind": "local"}`, or
`{"kind": "git", "url": "ssh://git@git.example.org/me/recipes.git", "branch": "main", "ssh_key": "/data/ssh/id_ed25519", "known_hosts": "/data/ssh/known_hosts"}`,
or `{}` for the store the server is set to use. `branch` defaults to `main`. `ssh_key` and
`known_hosts` are paths of files on the server; the key itself is never sent. A path with
white space, `%`, `${`, a quote or a backslash in it, or one that starts with `~` or `-`, is 400
(ssh would read it as something else); the message starts with the field's name. The test
runs git and ssh as the server does: without the service account's git configuration and
without any ssh configuration file. The token of an https store (`storage.https_token_file`) is
given only to the server of `storage.repo_url`, whatever address is tested.

Accepted addresses: `ssh://`, `user@host:path`, `file://` and `http(s)://` without a
password. Anything else is 400. A `file://` address is a repository on the server's own
disk and gets the checks of a local repository, whatever `kind` says.

Checks for a git server: `ssh_key`, `known_hosts` (the files can be read), `reach`
(`git ls-remote` answers), `branch` (the branch exists), `push` (`git push --dry-run` of an
empty commit to a branch name of its own: the git server says whether this key may write,
and nothing is sent or changed). For a local repository: `reach` (it is a git repository,
or nothing is there yet and the server can create it), `branch` and `push` (the directory
can be written); a place where nothing is yet passes with `reach` alone. Extra fields: `kind`, `branch`, `branches`, and `path` for a
local repository. Host keys are always checked.

### `ai`

Request: `{"base_url": "http://ai.example.org:8080/v1", "model": "my-model", "api_key": "sk-..."}`.
`model` and `api_key` are optional, and so are:

- `kind`: `"text"` (the default) or `"pictures"`. It says which saved settings fill in what
  is left out: `ai.base_url`, its key, its fallback and its models, or
  `ai.picture_gen.base_url`, its key and model. A saved key is only ever sent to the saved
  address of the same kind.
- `vision_model` (text only): the model for drafts from pictures. Left out, the saved one is
  used only when the request names no model at all, so a form whose field was emptied is
  tested without one.
- `base_url_fallback` (text only): the second address. Left out, the saved one is used when
  the request gives no `base_url` either. The key goes with it where it was typed, or where
  both addresses are the saved ones.
- `part` (text only): `"text"` or `"vision"` tests that model alone, and not the fallback.
  `"fallback"` tests the second address alone, with the text model (`model`, or the saved one
  where the request names no model and gives no address): the two addresses swap, so the
  checks are `endpoint` and `model` at the second address, the key is the one that goes with it
  (above), and a note says when both addresses resolve to the same machine. It answers 400 when
  there is no second address (given or saved) or no model. The settings screens send one part
  per field: the Test beside each model field and beside the second address.
- `list_only`: `true` reads the endpoint's list of models and nothing else. No model is
  checked and no request is sent to a model. The settings screens use it to offer the models
  under the model fields, whenever the address or the key was changed.
- `make_picture` (pictures only; 400 otherwise): `true` makes one picture, 512×512, with
  the time limit of `ai.picture_gen.timeout_secs`, and answers it as `picture`: a JPEG data
  URL of at most 320 pixels a side. A hosted provider charges for it.

The server asks the endpoint for its models (`GET <base_url>/models`; for `kind: "pictures"`
at the `picture_models_path` of the provider preset with that address, when it names one)
with a time limit of 8 seconds and without following redirects. Extra fields: `models` (up to
2000 names) and, where the list says what a model is for, `model_info`:
`[{"id", "kinds", "context"?}]`. `kinds` holds `text`, `vision` (reads pictures), `pictures`
(makes pictures), `audio` or `embeddings`. They are read from `architecture`
(`input_modalities`, `output_modalities`, `modality`) and `capabilities` as OpenRouter and
llama-swap send them, and for embedding and speech models that say nothing, from well-known
parts of their names (`embed`, `bge-`, `whisper`, `tts`). `context` is `context_length`.

**Text: real requests.** A listed name is not taken on trust: a proxy such as llama-swap can
list names it does not serve. With the time limit of `ai.timeout_secs`, and in the form the
drafts use (a JSON object asked for, the retry without `response_format` on a 400, the quirks
of the provider preset), the server sends:

- check `model`: the text model a small task with a known answer (half of 2 eggs and 200 g
  flour, as `{"eggs", "flour_g"}`). It fails with the endpoint's own words when the request
  fails (the start of its answer on one line, the key replaced by `***`; elsewhere users see
  the status only), with a hint when the endpoint does not serve the name (404, "no router", "model not
  found"), when the answer is not JSON, when it is wrong, and when the model thought and gave
  no answer. A model `model_info` says is not for text is not asked.
- When the endpoint does not serve a name it lists and the name has a prefix (`org/name`),
  the name without it is tried the same way. If that one answers right, the check still fails
  ("the endpoint lists org/name, but does not serve that name; it answers to name … Use name
  instead.") and the extra field `better` names it: `{"model": "name"}` or
  `{"vision_model": "name"}`. A proxy such as llama-swap behind another can list one and serve
  the other.
- check `vision`: the vision model a picture of three stripes, red, green and blue, asking for
  their colours. It fails when the model cannot take the picture or does not name the three
  colours. A model `model_info` says does not read pictures is not asked.
- check `fallback`: the text task at the fallback address (not with `part`; `part: "fallback"`
  tests it as the main address instead).

The check `endpoint` passes on the list, or, where there is no list, on the first answer of a
model. Extra field: `ready`, `{"text": bool, "vision": bool}`, with only the parts tested. Notes:
no text model or no vision model set; a context (from `model_info`) too short for
`drafts.max_text_chars`; a request that took more than half its time limit; a fallback that
resolves to the same machine as the main address. With `list_only` none of this is done.

**Pictures.** Check `model`: the named model must be in the list (unless `make_picture`, which
proves it either way), and must not be listed as something else than a picture model. Check
`picture` with `make_picture`: the picture was made and can be read; a failure gives the
endpoint's own answer.

**The key.** A provider can list its models without a key (OpenRouter does), so a list that
answers says nothing about the key. Unless `list_only` is set, the server then checks the key
where the provider preset with that address names a key check (`key_check_path`,
[MCP.md](MCP.md#provider-presets); OpenRouter: `GET <base_url>/key`), with the same time
limit and without following redirects. Check `key`:

- 2xx: passed, "OpenRouter accepts the key";
- 401 or 403: failed, "OpenRouter answered 401: it does not accept this key";
- no key at all: failed without asking, "no key is set for this endpoint, and OpenRouter
  needs one";
- any other answer, or none: no check, and a note: "the key was not checked: OpenRouter
  answered 500 when asked about it". A key check address that is out of order does not fail
  a test of an endpoint that works.

Where there is no key check, a `kind: "pictures"` test without `make_picture` says so in
`notes`: "the key was not checked for certain: a provider can list its models without a key,
and this test does not make a picture". A key check that fails stops the test there: no model
is asked.

For `kind: "pictures"` with no key sent and no picture key saved, the key of the text
endpoint (`ai.api_key`) is sent when the address is the same as the saved `ai.base_url`
(compared as provider presets are matched: scheme and host in any case, the default port
written or not, a trailing `/` or not, the path as it is; `ai.base_url_fallback` does not
count). This is the rule the picture client follows. The answer then has the note "no key is
set for the picture endpoint, so the key of the AI endpoint above is used: the address is the
same". The text key is never sent to another address.

### `ldap`

Request: the LDAP settings to try, and whom to try them with.

```json
{"url": "ldap://ldap.example.org:389", "name_pattern": "uid={name},ou=users,dc=example,dc=org", "name": "alice", "password": "..."}
```

```json
{"url": "ldap://ldap.example.org:389", "bind_dn": "uid=simmer,ou=services,dc=example,dc=org", "bind_password": "...", "user_base": "ou=users,dc=example,dc=org", "admin_group": "cn=recipe-admins,ou=groups,dc=example,dc=org", "name": "alice"}
```

Fields: `url`, `name_pattern`, `bind_dn`, `bind_password`, `user_base`, `user_filter`,
`allowed_group`, `allowed_users` (list), `admin_group`, `admin_users` (list), `tls_ca`,
`name` (required), `password`.

- Simple method (a name pattern, no service account): the server binds as the pattern with
  the name filled in. `password` is required. Check: `bind`. Extra fields: `method`
  (`simple`), `bind_as`.
- Advanced method (a service account): the server searches for the name. Checks: `find`,
  `allowed`, and `bind` when a `password` was sent. Extra fields: `method` (`advanced`),
  `found`, `dn`, `allowed`, `admin`. No password is needed to learn whether a name is
  found, allowed and an administrator.

### `oidc`

`POST /api/settings/test/oidc` tries the OIDC provider of sign-in for `/mcp`
([MCP.md](MCP.md#sign-in-with-an-oidc-provider)), also while `mcp.oidc.enabled` is false.

Request: a change as `PUT /api/settings` takes it (section 4), usually the `mcp.oidc.*`
values of the form:

```json
{"set": {"mcp.oidc.issuer": "https://idp.example.org", "mcp.oidc.scope_read": "simmer:read"}, "unset": ["mcp.oidc.audience"]}
```

The server works out the settings this change would lead to exactly as the PUT does (the
settings on disk with the change in them, checked as a whole, and the settings that are read
at start only as the process started with them) and tests those, with nothing written and
nothing applied. A change the PUT would refuse is refused here with the same answer (section
7: `setting_not_editable` for `mcp.oidc.allowed_algs` and the other keys in no group,
`invalid_settings` for `mcp.oidc.enabled = true` with settings that cannot work, and so on).
`{}` tests the settings in use.

Checks: `settings` (the settings are complete; the message lists what is missing), `tls_ca`
(only when it is set: the CA file can be read), `discovery` (the discovery document can be
fetched), `issuer` (its `issuer` equals `mcp.oidc.issuer` exactly), `keys` (the key set can be
fetched and at least one key fits `mcp.oidc.allowed_algs`), `resource` (the address of `/mcp`).
Extra fields: `rules` (the permission rules in one sentence), `provider` (the id of
`mcp.oidc.provider`, or null) and `keys`, a list of `{"kid", "alg", "type", "usable"}`. `notes`
holds hints that never fail the test; with a provider chosen they fit that provider, and the
last one says what the test cannot see.

At most one test every 10 seconds on a server, whatever it tests: a second press within that
time contacts nobody and answers with the single check `wait`
(`{"ok": false, "summary": "the test ran less than 10 seconds ago; wait 7 s and press it again", "checks": [{"id": "wait", "ok": false, "message": "..."}]}`).

`GET /api/mcp/oidc/recent` shows the last sign-in tokens `/mcp` checked, so that an
administrator can see why a token was refused without reading the server log. Same guard as
the Test (a logged-in administrator). The server keeps the last 8, newest first, one event per
token (a token sent again is not repeated), in memory only; a change of `mcp.oidc.*` empties
the list. A token refused because the provider's keys could not be fetched (503) is not in
it. Never the token itself.

```json
{"enabled": true, "events": [
  {"at": "2026-12-17T20:01:02Z", "outcome": "refused", "reason": "wrong audience (the token is for: ha)", "principal": null, "name": null, "client": null, "scopes": [], "groups": null, "grant": null},
  {"at": "2026-12-17T20:00:41Z", "outcome": "accepted", "reason": null, "principal": "oidc:wanda", "name": "wanda", "client": "ha", "scopes": ["openid", "simmer:read", "simmer:write"], "groups": ["simmer-writer"], "grant": "read-write"}
]}
```

`enabled` is `mcp.oidc.enabled` of the running settings. `outcome` is `accepted`, `refused`
(401) or `no_grant` (403: a valid token whose scopes and groups give no grant). `reason` is
the text of the server's log line (`null` when accepted). A token refused before its signature
and issuer checked out has a reason and nothing else. `groups` is `null` while the group rule
is off; `grant` is `read-only` or `read-write` for an accepted token.

## 7. Settings API

For a logged-in administrator on a running server. The routes need a session; `PUT` and
`POST` need the `X-CSRF-Token` header like every other change. They ask for an
administrator whatever the access levels say: `access.admin = user` does not open them to
ordinary users, and `access.admin = off` does not close them.

### `GET /api/settings`

```json
{
  "data_dir": "/data",
  "config_file": "/data/config.toml",
  "config_found": true,
  "groups": {"access": {"title": "Who may do what", "applies": "live", "fields": {"access.preset": {"...": "..."}}}},
  "other": {"server.bind": {"key": "server.bind", "applies": "restart", "restart_pending": false, "...": "..."}},
  "restart_pending": [],
  "state": {
    "reach": {"mode": "http", "public_origin": null},
    "access": {"preset": "shared", "levels": {"read": "anyone", "add": "user", "modify": "user", "remove": "user", "note": "user", "ai": "user", "admin": "admin", "shopping_read": "user", "shopping_write": "user"}},
    "database": {"kind": "sqlite"},
    "store": {"kind": "local", "branch": "main"},
    "ai": {"enabled": false, "configured": false, "features": {"ask": false, "smart_scale": false, "drafts": false, "picture_gen": false}},
    "mcp": {"mode": "off", "token_set": false, "token_fixed": false},
    "ldap": {"method": "off"},
    "login": {"local": true, "ldap": false}
  },
  "generation": 0,
  "ai_providers": {
    "list": [
      {"id": "openrouter", "name": "OpenRouter", "base_url": "https://openrouter.ai/api/v1",
       "needs_key": true, "key_url": "https://openrouter.ai/keys",
       "model": null, "vision_model": null,
       "pictures": true, "picture_model": null,
       "picture_path": "images", "picture_models_path": "images/models",
       "key_check_path": "key", "models_headers": {}, "quirks": [], "picture_quirks": []}
    ],
    "file": "/data/ai-providers.toml",
    "file_found": false,
    "file_error": null
  }
}
```

- `groups` and its fields are described in section 4. The `database` and `store` groups are
  shown with `applies: "locked"` and `editable: false` on every field.
- `other` holds the settings that are in no group, in the same form. They are not changed
  here.
- `restart_pending` lists the keys whose value on disk differs from what the running server
  uses, for settings that are not live (someone edited the file, or a variable changed).
- `state` is what the running server does right now.
- `generation` counts the changes applied since the process started.
- `ai_providers` holds the provider presets the AI settings offer
  ([MCP.md](MCP.md#provider-presets)), read again on every request. A preset only fills in
  fields: picking one stores nothing but the address, key and model as usual. `list` is the
  built-in list changed by the file; hidden entries are not in it. An optional text field is
  `null` when unset. `pictures` says the same address makes pictures; `picture_path` and
  `picture_models_path` are where, below the address, when it is not at the OpenAI paths
  (`null`: `images/generations` and `models`). `key_check_path` is where, below the address,
  the Test buttons check the key (`null`: the key is not checked on its own).
  `models_headers` holds the headers sent with the request for the list of models, besides
  the key (`{}`: none).
  `quirks` names the request fields the AI client leaves out for that address
  (`no_temperature`, `no_response_format`), and `picture_quirks` the fields of the picture
  request the picture client leaves out for that address (`no_size`, `no_response_format`;
  set in the file as `picture_no_size` and `picture_no_response_format`). `file` is where the override file goes,
  `file_found` whether there is one, and `file_error` why it is not used (then `list` is the
  built-in list).

### `PUT /api/settings`

A change as in section 4. Only keys of the live groups (`reach`, `access`, `ai`, `mcp`,
`mcp_oidc`, `ldap`, `local_accounts`, `video_tools`, `shopping`) are accepted. The settings that are not named are kept; the call
changes, it does not replace.

```json
{"set": {"access.preset": "kiosk", "ai.enabled": false, "mcp.mode": "read-only"}}
```

The change is checked as a whole (the loader of `check-config`), written to `config.toml`
atomically, and applied. The very next request is served with the new settings; a request
that was already on its way finishes with the settings it started with. The answer is the
answer of `GET /api/settings` after the change, with three more fields:

```json
{"changed": ["access.preset", "ai.enabled", "mcp.mode"], "warnings": [], "mcp_token_generated": true, "...": "..."}
```

- `changed`: the keys the request named, in the order `GET /api/settings` lists them (the
  groups `reach`, `access`, `ai`, `mcp`, `mcp_oidc`, `ldap`, `local_accounts`, `video_tools`, `shopping`, and each group's keys
  in its own order).
- `warnings`: remarks about the settings as they are now, as in the answer of finish
  (section 5). One more is about the change itself: when it leaves sign-in on with
  `mcp.oidc.shared_token` off while the shared token opened `/mcp` before, a sentence says
  that assistants that connect with the access token stop working now and must sign in.
- `mcp_token_generated`: MCP was switched on and the server had no token, so one was made.

Refused, with nothing changed:

| Status | Code | When |
|---|---|---|
| 400 | `unknown_setting`, `invalid_value`, `bad_request` | a key that is not a setting, a value of the wrong kind, an empty change, a body of another shape |
| 409 | `setting_fixed` | the setting is given by a variable (`setting`, `variable` say which) |
| 409 | `setting_locked` | a `database` or `store` setting |
| 409 | `setting_not_editable` | a setting that is in no group |
| 422 | `invalid_settings` | the settings together are not valid; `setting` or `settings` say which. For `[mcp.oidc]` this includes the settings that are read at start only: with `mcp.oidc.enabled = true` the new values together with those must be complete |
| 422 | `would_lock_out` | the change would leave no login method or no administrator, or would make the server stop answering to the address this request came in on; `setting` or `settings` say which of the settings in the request cause it |

**Which setting an error is about.** Every error of finish and of `PUT /api/settings` that
is about settings names them by key, as the API reports them, in the message and in a field:
`setting` (a string) when it is one, `settings` (a list of strings) when there are several.
Never both.

```json
{"error": {"code": "invalid_settings", "message": "these settings are not valid: access.add = \"everyone\" is not an access level (use anyone, user, admin or off)", "setting": "access.add"}}
```

```json
{"error": {"code": "invalid_settings", "message": "these settings are not valid: server.cookie_secure = true needs server.public_origin set to an https:// origin (a Secure cookie on a plain-HTTP origin makes login silently fail)", "settings": ["server.cookie_secure", "server.public_origin"]}}
```

```json
{"error": {"code": "would_lock_out", "message": "this change is refused: no login method would be left (local accounts off and LDAP off), so nobody could log in", "setting": "auth.local.enabled"}}
```

For `invalid_settings` the sentence is the loader's (the one `simmer check-config` prints)
with each setting named by its key where the loader names the variable. For
`would_lock_out` the field holds the settings of this request that decide the lock-out:
of `auth.local.enabled` and the `auth.ldap.*` keys when no login or no administrator would
be left, of `server.public_origin` and `server.allowed_hosts` when the server would stop
answering to the address of the request. It is left out when the request names none of
them.

**Settings that are taken although a feature cannot work.** Two combinations are saved, by
finish and by `PUT /api/settings` alike, because the server has a defined behaviour for
them: it treats the feature as off and says so.

| Settings | What the server does | Where it says so |
|---|---|---|
| `ai.enabled` = true without `ai.base_url` or without `ai.model` | no AI feature is offered; the AI endpoints answer 503 | `state.ai.configured` is false and every `state.ai.features` is false; `ai` of `GET /api/me`; a remark in `warnings` that names what is missing |
| `auth.ldap.url` without `auth.ldap.name_pattern` and without `auth.ldap.bind_password` | LDAP login is off | `state.ldap.method` is `off`, `state.login.ldap` is false; a remark in `warnings` |

On is the default of `ai.enabled`, so the remark about AI is made only where the settings
name AI: the request names a setting of the `ai` group, or one of them is in the config
file or given by a variable. A server that never had AI set up gets no remark at every save. A change that would leave nobody able to log in
is not among these: it is refused (`would_lock_out`).

Settings that are live are read from the config file as a whole at each change. A live
setting that somebody changed in the file by hand is therefore applied at the next start,
or together with the next change made here.

### Video import tools

`GET /api/settings/yt-dlp` and `POST /api/settings/yt-dlp/check`, `/update` and `/restore`
follow the same rules (a session, an administrator whatever the access levels say, the CSRF
token for a `POST`). They show and update the yt-dlp program of video links:
[VIDEO_TOOLS.md](VIDEO_TOOLS.md#2-what-the-section-shows-and-does).

### Logs

`GET /api/settings/logs` follows the same rules (a session, an administrator whatever the
access levels say). It answers the server's last log lines, kept in memory only
([OPERATIONS.md](OPERATIONS.md#14-logs)), with `Cache-Control: no-store`.

| Query parameter | Meaning |
|---|---|
| `after` | A line number (`seq`): only lines after it. Absent or 0: from the oldest held. |
| `level` | `error`, `warn`, `info`, `debug` or `trace`: that level and the more severe ones (`warn` gives warnings and errors). Absent: every level. |
| `limit` | 1 to 2000, default 1000. When more lines match, the newest ones. |

A value that is not one of these is `400 bad_request`; other parameters are passed over.

```json
{
  "entries": [
    {"seq": 41, "at": "2026-01-02T03:04:05.678Z", "level": "warn", "target": "simmer::routes",
     "message": "text of the line", "fields": {"uid": "anna", "error_id": "ab12cd"}}
  ],
  "first_seq": 1,
  "last_seq": 41,
  "started_at": "2026-01-02T03:00:00.000Z",
  "capacity": {"lines": 2000, "bytes": 1048576},
  "capturing": true
}
```

`entries` are in the order they were written. `seq` starts at 1 at each start and is never
reused. `at` is UTC with milliseconds; `fields` holds the other fields of the line as text.
`first_seq` and `last_seq` are the lowest and highest line held, whatever the filters (0 when
none is): a `first_seq` above `after + 1` means lines were dropped in between, and `last_seq`
is the next `after`. `started_at` is when the server began keeping lines. `capturing` is false
when this process keeps none; `entries` is then empty.

## 8. What applies without a restart

One holder (`Live`, `src/service/live.rs`) keeps the current settings together with
everything built from them. The HTTP layer takes a snapshot once at the start of each
request; the gate and the handler of a request use the same snapshot. A change builds the
next snapshot and swaps it in.

Live (a change through `PUT /api/settings` applies with the next request):

| Settings | What reads them |
|---|---|
| `access.preset` and the levels | the gate of every route; `can` and `access` of `GET /api/me` |
| `ai.enabled`, `ai.features.*` | every AI endpoint and MCP tool; `ai`, `drafts`, `images.generate` of `GET /api/me` |
| `ai.base_url`, `ai.base_url_fallback`, `ai.model`, `ai.vision_model`, `ai.api_key` | the text-model client, rebuilt when one of them changes |
| `ai.draft_reasoning` | the reasoning field of the next recipe-draft request; the text-model client and its one inference slot stay |
| `ai.picture_gen.base_url`, `.model`, `.api_key` | the picture-model client, rebuilt when one of them changes |
| `mcp.mode`, `mcp.allowed_origins` | the guard of `/mcp` and the tools offered; `mcp` of `GET /api/me`; the connection dialog |
| the keys of `mcp_oidc` | the gate of `/mcp`, the metadata documents, the connection dialog, `mcp` of `GET /api/me`, the token endpoints. The token validator is rebuilt when one of them changes: its key cache and its memory of tokens seen start empty |
| `auth.ldap.*`, `auth.admin_users`, `auth.recheck_secs` | the login and the session checks. The directory client and the policy are rebuilt; every open session is checked again with the new settings on its next request |
| `auth.local.enabled` | the login, the accounts API, `login` of `GET /api/me` |
| `server.public_origin`, `server.allowed_hosts` | the Host check, the origin checks, the address in the connection dialog |
| `server.trusted_proxies`, `server.require_https_login` | the client address and the login gate |
| `server.cookie_secure` | the session cookie set at the next login |

Kept across a change: the database pool, the repository and its lock, the sync state, the
login rate limit, the MCP token (generating or replacing a token was already live), and
the session epochs, so nobody is logged out by a change.

Need a restart (edit the config file, restart): `server.bind`, `server.cors_allowed_origins`,
`data_dir`, `access.open_write_limit`, `access.open_write_window_secs`, `mcp.stdio_actor`,
`auth.session_secret`, `storage.sync_interval_secs`, `storage.webhook_secret`,
`storage.repo_full_name`, `storage.repo_dir`, `storage.index_max_file_bytes`,
`ai.timeout_secs`, the `ai.max_*` limits, `ai.picture_gen.size`, `.timeout_secs` and
`.max_concurrent`, the `mcp.oidc.*` keys that are not in the group `mcp_oidc`, and
everything in `[drafts]`, `[images]`, `[import]` and `[recipes]`.
The API reports each of them with `applies: "restart"`.

Locked after setup (`applies: "locked"`): `database.url` and the `store` group. See
section 11.

`/mcp`: the token check and the tool server each read the settings once per request. A
client that is connected over stdio (`simmer mcp-stdio`) is a process of its own and reads
the config file when it starts.

## 9. Errors

| Status | Code | Meaning |
|---|---|---|
| 503 | `setup_required` | the server is in setup mode (every route but the setup API) |
| 401 | `setup_code_required`, `setup_code_invalid` | section 3 |
| 429 | `too_many_attempts` | section 3 |
| 410 | `setup_finished` | setup is finished: the setup routes of a running server, and a setup call that was on its way |
| 400 | `admin_password_required` | finish without `admin_password` while local accounts are on |
| 400 | `invalid_password` | the password is too short or not usable |
| 400 | `unknown_setting` | `setting` is not a key of the config file |
| 400 | `invalid_value` | a value of the wrong kind, a secret in `set`, a git address with a password |
| 400 | `bad_request` | a Test call without what it needs; an empty change; a body that is not JSON of the documented shape (an unknown field, a wrong type): `field` names the field, for example `"set"` or `"unset[0]"`, and the message says what is wrong with it |
| 415 | `bad_request` | a body that is not sent as JSON (`Content-Type: application/json`) |
| 409 | `setting_fixed` | the setting is given by a variable; `variable` names it |
| 409 | `setting_locked` | the setting is chosen at setup only |
| 409 | `setting_not_editable` | the setting is changed in the config file by hand |
| 422 | `invalid_settings` | the settings together are not valid; `setting` or `settings` name them (section 7) |
| 422 | `would_lock_out` | the change would lock everybody out of the settings; `setting` or `settings` name what causes it |
| 422 | `setup_failed` | the server could not start with these settings; nothing was saved. `detail` and `setting` as in section 5 |
| 500 | `config_unreadable` | the config file on disk is not valid; fix it by hand (`simmer check-config`) |
| 500 | `write_failed` | a file could not be written; nothing was changed |
| 401 | `unauthorized` | settings API without a session: "log in to see or change the settings, as an administrator (missing or invalid credentials)." |
| 403 | `forbidden` | settings API as a user who is not an administrator, or without the CSRF token |
| 503 | `unavailable` | settings API on a server that was built in code without a settings source (tests only) |

The settings API checks who is asking before it reads the body: a request without an
administrator's session gets 401 or 403 whatever it sends.

An example of a body of another shape (`{"password": "..."}` sent to finish):

```json
{"error": {"code": "bad_request", "message": "the request body has a field that is not known: \"password\" (the fields are \"admin_password\", \"set\", \"unset\", \"secrets\", \"samples\")", "field": "password"}}
```

## 10. The files that are written

`<data directory>/config.toml`, written whole each time:

```toml
# Simmer config file. Written by the setup screen and the settings page; it can be edited
# by hand too (comments are not kept when the server writes it again). ...

version = 1

[server]
public_origin = "https://recipes.example.org"
cookie_secure = true
trusted_proxies = ["172.18.0.2"]
require_https_login = true

[access]
remove = "admin"

[mcp]
mode = "read-only"

[ai]
enabled = false
```

- Only the settings that differ from the defaults are in it, in the order of
  `docs/SETTINGS.md`, so two versions of the file differ only where a setting changed. An
  access level that says what the preset says anyway is left out too (`access.add = "off"`
  under the `kiosk` preset).
- A secret is never in it. Its key ends in `_file` and names a file in
  `<data directory>/secrets/`: `database-url`, `ai-api-key`, `picture-api-key`,
  `ldap-bind-password`. These files have mode 600 and the directory mode 700. The session
  secret and a generated MCP token are kept there too.
- Files are written beside their target and renamed over it, so a crash leaves the old file
  or the new one, never a part.
- Comments added by hand are not kept when the server writes the file again.
- A new config file gets mode 600; a file that exists keeps its mode.
- The administrator's password is not in any file: it is an Argon2id hash in the database.

## 11. Starting setup over, and changing the database or the recipe store

There is no button for either.

**Run setup again.** Stop the server, remove `<data directory>/config.toml`, start it. It
is in setup mode again, with a new code in the log. The recipes, the database and the
accounts are left alone: finishing uses what is there, and the administrator's password is
set to the one chosen on the screen. (`existing` in the setup state says what was found.)
If `SIMMER_SETUP=skip` is set, there is no setup mode to return to. The same holds when the
database and the recipe store are both given by variables and the server has an
administrator (section 1): without the file it simply starts with what the variables say.
Change the settings in the file or the variables instead; the administrator's password is
changed in the web UI or with `simmer set-admin-password`.

**Start from nothing.** Stop the server, remove the data directory, start it.

**Change the database or the recipe store.** Both are chosen at setup and shown, locked,
on the settings page. To change one later:

1. Export a backup with accounts (`simmer export-backup --with-accounts FILE`, or "Export
   backup" in the UI as an administrator). See `docs/BACKUP.md`.
2. Stop the server.
3. Edit `config.toml`: `database.url_file` for another database, or the `[storage]` keys for
   another store. Or remove the file and run setup again with the new choice.
4. Start the server. A new database is filled from the recipe store by itself. Import the
   backup to bring the accounts into a new database, or the recipes into a
   new store.
