# Status and limits

Simmer is at version 0.x: it works and is tested, and settings or behaviour may still change
between minor versions. The [change log](../CHANGELOG.md) says what to do before an upgrade.

Limits by design:

- Running the program directly needs Linux. On Windows and macOS, run the container.
- The data directory must be on a local disk, never on a network share (NFS, SMB): SQLite and
  git can lose data there.
- The server does not speak HTTPS itself; a proxy does that.
- Nothing updates itself, and the server never asks the internet whether a newer version exists.
- One collection per server, and one server process per collection.
- All MCP clients that use the access token share it. Per-person access needs sign-in with an
  OIDC provider, which is optional and needs a provider of your own
  ([MCP.md](MCP.md#sign-in-with-an-oidc-provider)).
- An archive from "Export backup" holds the recipes as they are now, not their history. The
  git repository holds the history.
- A recipe file without an `id:` line has an id made from its path. Moving it outside Simmer
  (for example in the git server's web editor) changes the id and breaks links to it. The
  Library page lists such files; `simmer assign-ids` gives every such file a fixed id.
- A recipe whose id is shared with another file (a copied file) is listed on the Library page
  and repaired over the API or MCP (`POST /api/recipes/{id}/new-id`), not in the web UI.
- An update over MCP or the API that sends a recipe's fields replaces its tags and categories
  with the ones sent: leaving them out removes them ([MCP.md](MCP.md)). This may change before
  1.0.
- Security limits that are known and not fixed yet are listed in
  [SECURITY.md](../SECURITY.md#known-limitations).

Not yet tried with this version on real hardware or against real services. An earlier version
of the server ran for a long time with a git server over ssh, an LDAP directory, MCP clients
and video links; much has changed since, and for this version the automated tests cover the
following with stand-ins only:

- **arm64.** Only an amd64 image is published. The `Dockerfile` can build arm64 too; that has
  not been built or tested.
- **NAS systems.** None has been tried; they are expected to work with the standard image.
- **LDAP login.** Tested against a stand-in directory inside the tests, not against a real
  LDAP server.
- **MCP clients.** The endpoint is tested by the project's own tests, not with a real
  assistant since the access rules and the token changed.
- **Sign-in to MCP with an OIDC provider.** Simmer's checks of the tokens are tested with a
  stand-in provider. Home Assistant (2026.12, Container) was tried against Simmer with Authelia:
  the set-up, the tool list for a reading and a writing person, and the renewal of an expired
  token ([HOME_ASSISTANT.md](HOME_ASSISTANT.md#what-was-tried)). Not tried: a tool call from a
  Home Assistant conversation, Home Assistant with the other providers, and Claude Code.
- **Recipes on a git server over ssh.** The server-side code is tested with local
  repositories; the setup screen's connection test has not been run against a real ssh server.
- **A hosted git service** (GitHub, GitLab and the like) as the recipe store. It needs ssh
  with a key; an address with a password or token in it is refused. Not tried.
- **Video links.** `yt-dlp` is in the image and starts; reading a real video has not been
  tried from the image.
- **Hosted AI models.** The AI features have run against a local model only. A hosted
  (frontier) model behind an OpenAI-compatible endpoint is expected to work and has not been
  tried. The AI settings offer presets for six hosted providers
  ([MCP.md](MCP.md#provider-presets)); their addresses come from the providers' documents and
  only Anthropic's has been tried for text (2026-12-25, with `claude-sonnet-5-6`: the list of
  models, a text request and a request with a picture, each on its own and not through
  Simmer). Its preset names the two fields Anthropic refuses, `temperature` and
  `response_format`. The other presets name no quirks for text requests yet; they get them
  once a provider has been tested. Until then, `ai-providers.toml` can set them. Pictures are below.
- **Pictures made by AI.** Four provider presets are offered for pictures (Google Gemini,
  OpenAI, OpenRouter, xAI). xAI was tried on 2026-12-16 with `grok-imagine-image`: it refuses
  `size`, the request without it made a picture. OpenAI was tried by an outside contributor
  with `gpt-image-2` (pull request 2): it refuses `response_format`. These two presets now
  leave those fields out from the start. Google Gemini and OpenRouter have not been tried for
  pictures; their paths come from the providers' documents (only OpenRouter's key check was
  tried, [MCP.md](MCP.md#provider-presets)). A request that is refused with 400 or 422 is sent
  once more without the field it refuses, and a field that was left out that way and then
  gave a picture is left out of later requests until the server restarts or a picture setting
  changes.
- **Backup archives near the size limits**, and the password prompt of
  `simmer set-admin-password` on a terminal.
- **The test workflow on a Forgejo runner.** The workflows run on GitHub's runners for every
  push, tag and pull request ([CI.md](CI.md)). The copy in `.forgejo/workflows/` has never run
  on a Forgejo runner; its jobs can be run on a developer machine (`scripts/ci/run-local.sh`).
- **The release scripts for a systemd host.** `scripts/install-release.sh` installs each
  version on one Debian server with systemd. Its companions (`rollback.sh`,
  `rebuild-index.sh`) are tested with stand-ins for systemd only, and the scripts that talk to
  a live server (`scripts/e2e_live.py`, `scripts/mcp_live.py`) have not been run against this
  version.
