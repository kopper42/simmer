# Documents

One line per document, grouped by who reads it. The [README](../README.md) has the overview
and the quick start.

## What you can configure

Nothing has to be configured. The setup screen asks for the main choices, and an administrator
changes most of them later in the web UI under Settings.

| | Choices | Document |
|---|---|---|
| Who may do what | Three presets: `kiosk`, `shared` (reading is open, changes need a login) and `private`; or a level for each of reading, adding, changing, removing, notes, AI and administration | [ACCESS.md](ACCESS.md) |
| Login | Local accounts kept by the server, an LDAP directory, or both | [LOGIN.md](LOGIN.md) |
| Where recipes are kept | A git repository in the data directory (the default), or a repository on your own git server over ssh or https | [OPERATIONS.md](OPERATIONS.md#19-recipes-in-a-local-repository), [SETUP_API.md](SETUP_API.md) |
| Database | SQLite (the default, one file) or PostgreSQL. It holds the search index, which is rebuilt from the recipes, and the accounts | [INSTALL.md](INSTALL.md) |
| AI features | Off by default. An OpenAI-compatible endpoint and model; smart scaling, questions, drafts and pictures made by AI each have their own switch | [MCP.md](MCP.md#ai-features), [DRAFTS.md](DRAFTS.md), [IMAGES.md](IMAGES.md) |
| AI assistants (MCP) | Off by default; read-only or read-write, with an access token made in the web UI, or by signing in with an OIDC provider of your own | [MCP.md](MCP.md), [sign-in](MCP.md#sign-in-with-an-oidc-provider), [Home Assistant](HOME_ASSISTANT.md) |
| Backup and import | "Export backup" writes one archive; "Import" merges an archive or loose recipe files and never replaces a recipe unless told to | [BACKUP.md](BACKUP.md) |
| HTTPS | Through a reverse proxy in front of the server | [HTTPS_ROLLOUT.md](HTTPS_ROLLOUT.md) |

**Every setting** is listed, with its default, in the settings reference:
[docs/SETTINGS.md](SETTINGS.md). A setting can be a variable (`SIMMER_<NAME>`) or a key in
`config.toml` in the data directory; [`deploy/config.example.toml`](../deploy/config.example.toml)
lists every key. `simmer check-config` prints what the server understood.

- [STATUS.md](STATUS.md): what version 0.x means, the limits by design, and what has not been tried on real hardware.

## Running a server

| Document | What it covers |
|---|---|
| [INSTALL.md](INSTALL.md) | The container image, the compose examples, Podman and a NAS, running from source, the data directory, upgrading, going back a version, backing up |
| [SETTINGS.md](SETTINGS.md) | Every setting: config file key, variable, default, meaning. Generated from the code |
| [ACCESS.md](ACCESS.md) | Who may read, add, change, remove and administer: groups, levels, the three presets |
| [LOGIN.md](LOGIN.md) | Local accounts, the administrator, LDAP in its simple and advanced forms, sessions |
| [HTTPS_ROLLOUT.md](HTTPS_ROLLOUT.md) | Putting the server behind an HTTPS proxy; the login rate limit; ending sessions |
| [BACKUP.md](BACKUP.md) | Export backup and Import: the archive, how matching recipes are found, the commands, the limits |
| [VIDEO_TOOLS.md](VIDEO_TOOLS.md) | yt-dlp for video links: its version, updates from Settings, restore, files and permissions, Deno |
| [OPERATIONS.md](OPERATIONS.md) | A server as a systemd service: release scripts, rollback and the database, the stdio wrapper, backups, the restore drill, readiness, the command line |
| [../CHANGELOG.md](../CHANGELOG.md) | What changed in each version and what to do before upgrading |

## Using it

| Document | What it covers |
|---|---|
| [MCP.md](MCP.md) | Connecting an AI assistant; the tools; the API contract for writes (revisions, idempotency keys, outcomes); error codes; the table of every endpoint |
| [HOME_ASSISTANT.md](HOME_ASSISTANT.md) | Connecting Home Assistant to the recipes, step by step: the client at the sign-in provider, Simmer's settings, Home Assistant, certificates from a CA of your own, what to do when it does not work |
| [DRAFTS.md](DRAFTS.md) | Drafting a recipe from a web page, pasted text, pictures or a video link |
| [IMAGES.md](IMAGES.md) | Recipe pictures and pictures made by AI |
| [TAXONOMY.md](TAXONOMY.md) | Tags, categories, tag groups and the definitions file in the repository |
| [RECIPE_WARNINGS.md](RECIPE_WARNINGS.md) | The warnings the editor shows about a recipe |

## Developing it

| Document | What it covers |
|---|---|
| [../CONTRIBUTING.md](../CONTRIBUTING.md) | Building and testing |
| [ARCHITECTURE.md](ARCHITECTURE.md) | Terms, the storage model, the write flow, indexing, the source layout, adding an endpoint |
| [SETUP_API.md](SETUP_API.md) | The API behind the setup screen and the settings page |
| [UI_HANDBOOK.md](UI_HANDBOOK.md) | How the web UI is put together and how to add to it |
| [SHOPPING_LISTS.md](SHOPPING_LISTS.md) | The design of shopping lists: flows, how amounts are added up, destinations, MCP tools, with mockups |
| [SHOPPING_API.md](SHOPPING_API.md) | The web API of shopping lists, and of their destinations |
| [SHOPPING_DESTINATIONS.md](SHOPPING_DESTINATIONS.md) | For administrators: keeping the lists in sync with Home Assistant or a CalDAV server |
| [../dev/README.md](../dev/README.md) | The development containers: Rust toolchain and a throwaway PostgreSQL |
| [../tests/ui/README.md](../tests/ui/README.md) | The browser tests |
| [CI.md](CI.md) | The test workflow and how to run its jobs by hand |
| [RELEASING.md](RELEASING.md) | Version numbers, image tags, the steps of a release, making the public repository |
| [../SECURITY.md](../SECURITY.md) | Reporting a security problem; the security model in short |
