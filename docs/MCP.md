# API and MCP contract

This document is the contract for the JSON API and the MCP tools: which tools exist, how writes
behave (revisions, idempotency keys, outcomes, operation lookup), multi-file operations with
previews, recipe id operations, taxonomy, readiness and diagnostics, and every error code. The
[parity table](#parity-ui-action--api-endpoint--mcp-tool) at the end lists every endpoint and is
generated from the code. Terms (revision, operation id, idempotency key, definitions file,
normalise, diagnostic) are defined in [ARCHITECTURE.md](ARCHITECTURE.md#terms).

Simmer exposes what an assistant needs of the web UI and the JSON API as [MCP](https://modelcontextprotocol.io)
tools, using the official Rust SDK (`rmcp`); login, session management, administration and a few
routes an assistant does not need have no tool ([Tools](#tools) lists them).
Tools call the same service layer as the HTTP handlers, so writes take the same path: fetch, replay
check, revision check against Git, write the file, commit with operation trailers, fast-forward push,
index. See [Writes](#writes-revisions-idempotency-outcomes).

* **Streamable HTTP**: `http://simmer.example.org:8080/mcp`, with `Authorization: Bearer <token>`. MCP is off on a new
  server: an administrator switches it on (`mcp.mode`, below) and makes the token in the web UI. Optionally, assistants
  can also connect by signing in with a person's account at an OIDC provider
  ([Sign in with an OIDC provider](#sign-in-with-an-oidc-provider)).
* **stdio**: `simmer mcp-stdio`, started on the server itself by the user who owns its data. It opens the same
  repository and database as the running server and needs no token. Under systemd use the wrapper
  `/usr/local/bin/simmer-mcp-stdio` (as root; it loads the service's settings and switches to the service user;
  [OPERATIONS.md](OPERATIONS.md#8-single-writer-and-the-stdio-wrapper)).

## Client configuration

### The "Connect an AI assistant" dialog

The web UI's menu has "Connect an AI assistant" for every logged-in visitor while `mcp.mode` is
not `off`. The dialog shows:

- the `/mcp` address (`server.public_origin` when set, else the address the page was opened on);
- a line saying whether assistants may only read (`read-only`) or also change recipes
  (`read-write`);
- for administrators only, because the token gives full access to every recipe: the token
  (masked, with Show and Copy) and copy-ready set-up for the common clients, each complete with
  the address and the token: the JSON snippet for Claude Desktop / Cursor style clients, the
  Claude Code command line (`claude mcp add --transport http simmer <address> --header
  "Authorization: Bearer <token>"`) and the `mcp-remote` bridge for clients without HTTP
  support (with `--allow-http` when the address is plain HTTP).

Everybody else is told to ask an administrator for the token.

With [sign-in](#sign-in-with-an-oidc-provider) on, the dialog first shows "Sign in with your
account" to everyone it is shown to: the address, the host name of the sign-in provider, the
mode as an upper limit ("At most read-write": the account that signs in may allow less),
that a client ID and secret some assistants ask for come from the provider, not from Simmer,
and, closed until opened, the steps in Home Assistant with this server's address filled in
(the whole set-up is in [HOME_ASSISTANT.md](HOME_ASSISTANT.md)).
The token follows under "With the access token", as above; while the shared token is switched
off (`mcp.oidc.shared_token = false`) one line says so instead, with no token and no buttons.
`GET /api/mcp/connection` always carries `"oidc": {"enabled", "issuer", "shared_token"}`
(`issuer` is null while sign-in is off), and the `mcp` field of `GET /api/me` carries
`"oidc": true|false`. With sign-in on, `url` is the configured `mcp.oidc.resource`; while the
shared token is switched off, `token` is null and the `token` of `/api/me` is false.

**Where the token comes from.**

- *Set in the settings* (`mcp.token_file` or `SIMMER_MCP_TOKEN`): the token is fixed. The
  dialog says so and offers no button; change the file and restart to change it.
- *Not set*: an administrator presses "Generate a token" in the dialog. The server makes a
  random token (32 bytes from the system's random source, as 43 characters of URL-safe text),
  writes it to `<data directory>/secrets/mcp-token` (mode 600, the directory 700) and uses it
  at once. "Replace token" makes a new one the same way; the old token stops working with the
  next request, without a restart, so every assistant that used it must be given the new one.
  Until a token exists `/mcp` lets nobody in, and the dialog tells an administrator to generate
  one and everybody else to ask the administrator.

Generating or replacing a token never changes `mcp.mode`: MCP stays off, read-only or
read-write as set.

The endpoints behind the dialog (administrators' sessions; the token itself is not a way in):

| Endpoint | Answer |
|---|---|
| `GET /api/mcp/connection` | `{"url", "mode", "token", "token_fixed", "token_admin"}`: `token` is null when there is none or the caller is not an administrator; `token_fixed` is true when the token is set in the settings; `token_admin` is true when the caller may see and replace the token |
| `POST /api/mcp/token` | makes the first token and answers like the GET; 409 `conflict` when a token exists already, the token is set in the settings, or the shared token is switched off (`mcp.oidc.shared_token = false`) |
| `POST /api/mcp/token/replace` | makes a new token in place of the current one and answers like the GET; 409 `conflict` when the token is set in the settings or the shared token is switched off |

`GET /api/me` carries `"mcp": {"mode", "token", "connect"}` for the menu: the mode, whether a
token exists (never the token) and whether this visitor is shown "Connect an AI assistant".

HTTP with bearer token (Claude Desktop / Cursor style, `mcp-remote` as a bridge when the client has no native HTTP transport):

```json
{
  "mcpServers": {
    "recipes": {
      "url": "http://simmer.example.org:8080/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

```json
{
  "mcpServers": {
    "recipes": {
      "command": "npx",
      "args": ["-y", "mcp-remote", "http://simmer.example.org:8080/mcp", "--allow-http",
               "--header", "Authorization: Bearer <token>"]
    }
  }
}
```

stdio over SSH (runs on the server; no token is needed, because the SSH login is the credential):

```json
{
  "mcpServers": {
    "recipes-stdio": {
      "command": "ssh",
      "args": ["-o", "BatchMode=yes", "root@simmer.example.org", "/usr/local/bin/simmer-mcp-stdio"]
    }
  }
}
```

MCP Inspector CLI:

```bash
npx @modelcontextprotocol/inspector --cli http://simmer.example.org:8080/mcp --transport http \
  --header "Authorization: Bearer $TOKEN" --method tools/list
npx @modelcontextprotocol/inspector --cli http://simmer.example.org:8080/mcp --transport http \
  --header "Authorization: Bearer $TOKEN" --method tools/call --tool-name recipes_search --tool-arg q=garlic
```

## Sign in with an OIDC provider

> **Experimental.** Sign-in is new and has seen little real use. Expect rough edges, and its
> settings may still change between versions; the settings page marks it "Experimental" too.
> The shared access token is the tried way to connect.

The shared access token above is one key for everybody: every assistant that holds it may do
the same, and every change it makes is recorded as `bearer`. As a second way in, `/mcp` can
accept a **sign-in token** from an OIDC provider instead. OIDC (OpenID Connect) is the standard
behind "sign in with your account": a separate program, the provider (Authelia, Authentik,
Keycloak, Pocket ID and others), keeps the accounts and lets people sign in. An assistant that
supports it sends its user to the provider, gets a token back, and sends that token to `/mcp`.

What this gives you:

- **Per-person access.** What an assistant may do depends on the person who signed in: one
  person may only read, another may also change recipes.
- **Per-person records.** A change is recorded under the person who signed in, not as `bearer`.
- **Home Assistant.** Its MCP integration cannot send a fixed token for a server added by its
  address; it connects only by signing in. So Home Assistant needs this.

It is **off by default**. With `mcp.oidc.enabled = false` nothing about `/mcp` changes.

What Simmer does and does not do: it runs no sign-in of its own, never sees a password, and
stores no tokens. It only checks the tokens the provider issued (the signature against the
provider's published keys, the issuer, the audience, the times) and decides what the token
allows. In OAuth terms Simmer is a *resource server*; the provider is the *authorization
server*.

What the provider must do:

- issue access tokens as **JWT** (JSON Web Token, a signed token Simmer can check by itself),
  not opaque tokens (a random string only the provider can look up);
- put the address of `/mcp` (or another value you set as `audience`) into the token's
  audience claim `aud`;
- let the client of each assistant be registered with it, with a client ID and a secret.

### Setting it up

1. Choose the provider. Simmer was tried with four: Authelia, Authentik, Keycloak and Pocket ID
   (`provider = "authelia"`, `"authentik"`, `"keycloak"` or `"pocket-id"`; empty for another
   one). The choice does three things: it adds the scopes that provider needs to the default of
   `scopes_advertised`, it makes the Test button's notes fit that provider, and it makes the
   settings page show what to set up there and examples of the values. It does not change how a
   token is checked: a token that passes with one choice passes with any other.
2. Register a client for each kind of assistant at the provider, as the section of that
   provider below says ([Authelia](#authelia), [Authentik](#authentik),
   [Keycloak](#keycloak), [Pocket ID](#pocket-id)). Note the issuer address the provider uses.
3. Fill in the settings. An administrator does it on the settings page, under "MCP (AI
   assistants)", in "Sign in with an OIDC provider". The page first asks which provider is used
   and shows what to set up there. Then it asks for the issuer and the address of `/mcp`, and
   "Who decides what an assistant may do?", with three answers: the person's groups
   (recommended), the scopes the provider gives the app, or both (the lower counts). The rest,
   such as "Scopes assistants ask for" (`scopes_advertised`), is under "More sign-in
   settings". A change there is checked as a whole, saved to the config file and used from the
   next request on, without a restart. The same settings can be written into the config file
   (`config.toml` in the data directory) by hand, for example:

   ```toml
   [mcp.oidc]
   enabled = true
   provider = "authelia"                        # or authentik, keycloak, pocket-id; unset for another
   issuer = "https://idp.example.org"           # exactly as the provider writes it into its tokens
   # audience = ["https://simmer.example.org/mcp"] # what the provider puts into "aud"; default: resource
   # resource = "https://simmer.example.org/mcp" # default: server.public_origin with /mcp
   scope_read = "simmer:read"
   scope_write = "simmer:write"
   groups_claim = "groups"                      # switches the group rule on
   # group_read = "simmer-reader"               # the default
   # group_write = "simmer-writer"              # the default
   # scopes_advertised = ["simmer:read", "simmer:write", "offline_access", "groups", "profile"]
   #                                            # the default with provider = "authelia"
   # username_claim = "preferred_username"      # unset: changes are recorded as oidc:<sub>
   # tls_ca = "/etc/simmer/idp-ca.pem"          # when the provider's certificate is from a private CA
   ```

   `resource` is the address of `/mcp` as people type it into their assistant. It comes from
   the settings only, never from the request: `mcp.oidc.resource`, else
   `server.public_origin` with `/mcp`. One of the two must be set. `audience` defaults to that
   address alone; set it only when the provider puts something else into `aud`.
4. Before saving, press the Test button ([below](#testing-a-set-up)): it tries the values in
   the form, also while the switch is still off. With `enabled = true` the settings page and
   `simmer check-config` refuse settings that cannot work and name the setting: no issuer, no
   audience and no address of `/mcp`, no permission rule (a scope name or `groups_claim`), an
   unknown signature algorithm, an `http://` address where HTTPS is required. They do not
   contact the provider; the Test button does.
5. Switch it on and save, then connect one assistant. A settings change that alters the sign-in
   settings starts with an empty key cache: the provider's keys are fetched again with the
   first token, and every token is logged once more. After a change by hand in the config file,
   restart the server. Whether the provider's tokens carry the right audience and groups shows
   only now: the settings page lists the recent sign-ins, with the reason of a refusal
   ([below](#testing-a-set-up)).

**What is changed where.** On the settings page (and with `PUT /api/settings`): `enabled`,
`provider`, `issuer`, `resource`, `audience`, `scope_read`, `scope_write`, `scopes_advertised`,
`groups_claim`, `group_read`, `group_write`, `username_claim`, `shared_token`,
`require_at_jwt` and `tls_ca`. In the config file only, read at start, so a change needs a
restart: `discovery_url`, `jwks_url`, `allowed_algs`, `jwks_cache_ttl_secs`,
`jwks_min_refresh_secs`, `clock_skew_secs`, `allowed_clients`, `require_https` and
`allow_insecure_provider`. A setting given by a variable (`SIMMER_MCP_OIDC_...`) is shown and
cannot be changed on the page.

Every key, with its variable and default, is in
[SETTINGS.md](SETTINGS.md#mcpoidc-sign-in-to-mcp-with-an-oidc-provider). The ones not shown
above are for special cases: `discovery_url` and `jwks_url` when the server reaches the provider
by another address than the one the provider names; `allowed_algs`; `require_at_jwt` for
providers that mark access tokens as `at+jwt` (RFC 9068; Authelia and Pocket ID do); `allowed_clients` to
accept tokens of named clients only; the key cache times and `clock_skew_secs`.

### Who may do what

Two rules can give a token its rights:

- **Scopes** say what the *client* was given. A scope is a name the assistant asks for when it
  sends its user to sign in. `scope_read` and `scope_write` name the scopes that count; they have
  no default.
- **Groups** say what the *person* may do. They count only when `groups_claim` names the claim
  in the token that lists the person's groups (for example `groups`); without it, groups in a
  token are ignored. The group names are `simmer-reader` and `simmer-writer` unless you set
  `group_read` and `group_write` to other names. Each is one name, compared exactly, upper and
  lower case included. A member of the write group need not also be in the read group.

At least one rule must be set. The token's grant:

| Rules set | The token may |
|---|---|
| scopes only | read and change with the write scope; else read with the read scope; else nothing |
| groups only | read and change as a member of the write group; else read as a member of the read group; else nothing |
| both | the lower of the two; nothing when either gives nothing |

There is no fallback: a valid token that matches no rule is refused with 403. Why the lower of
the two: a scope is asked for by the client, not earned by the person. Home Assistant asks for
every scope it is told about, and most providers grant any scope that is set up for the client,
whoever signs in. All four providers that were tried give scopes per client, not per person.
So **with scopes only, read versus write is decided per client, not per person**, and every
person who can sign in gets the rights of the app. Read-only access for some people needs
groups. That is why the settings page recommends the groups.

The result is never more than `mcp.mode` allows:

| Token | `mcp.mode = off` | `read-only` | `read-write` |
|---|---|---|---|
| shared token | 403 `mcp_off` | read-only | read-write |
| sign-in token, may read and change | 403 `mcp_off` | read-only | read-write |
| sign-in token, may read | 403 `mcp_off` | read-only | read-only |
| sign-in token, may do nothing | 403 `mcp_off` | 403 `insufficient_scope` | 403 `insufficient_scope` |
| missing or invalid token | 401 | 401 | 401 |
| more than 10 wrong tokens in 60 seconds from one address | 429 | 429 | 429 |

A read-only grant works like the server-wide read-only mode: the assistant is offered only the
read-only tools, and the others answer `mcp_read_only`.

These rights are separate from the web access levels ([ACCESS.md](ACCESS.md#6-the-access-token-is-for-mcp-only)):
a person who may change recipes over MCP may use every write tool, whatever `[access]` says
for that person on the web.

### Who a change is recorded as

Every change a sign-in token makes carries `Recipe-Server-Caller: oidc:<sub>` in its commit
([Callers](#writes-revisions-idempotency-outcomes)). `sub` is the token's subject: the
provider's id of the person, the only claim OIDC promises is stable and unique. At many
providers it is an opaque id, such as a UUID.

- `username_claim` (for example `preferred_username`) records a readable name instead:
  `oidc:<name>`. Choose only a claim people cannot change themselves at the provider, or someone
  could write under another person's name and reuse their retry keys. Choose it before the first
  change: switching it later records the same person under a new name. A token without that
  claim is recorded as `oidc:<sub>`, so make sure the provider always sends it (at Authelia, the
  `profile` scope must be in `scopes_advertised`). A value that would have to be cleaned up to
  fit (control characters, extra spaces, more than 200 bytes in all) is refused, not changed.
- A new `issuer` is a new set of names: the same `sub` at another provider is another person. If
  the provider loses its records and gives everybody a new `sub`, everybody is a new caller too.
- A Home Assistant entry holds one sign-in and uses it for every request, whoever speaks to the
  assistant. Everything that entry does is recorded as the person who set it up.
- The shared token still records `bearer`.
- The history view of the web UI names the person only for changes made through a web login
  (the `Created-by` trailer). For a change through an assistant the name is in the
  `Recipe-Server-Caller` trailer of the commit.

### The shared token beside sign-in

By default both ways in work: the shared token as before, and sign-in tokens.
`mcp.oidc.shared_token = false` switches the shared token off while sign-in is on. It is then
not accepted, not generated and not shown in the "Connect an AI assistant" dialog, and the
dialog offers no Generate or Replace button. The switch takes effect with the next request:
when a change on the settings page leaves the shared token off while it worked before, the
answer warns that assistants that connect with it stop working now and must sign in. A token
that is already stored is not deleted: set the switch back to `true` and that token works
again.

### HTTPS

A sign-in token lets its holder act as that person until it expires, so it should not travel
unencrypted.

- `require_https` (default `true`): sign-in cannot be switched on unless the address of `/mcp`
  (`resource`) starts with `https://`. When `server.trusted_proxies` is set, a sign-in token on a
  request that the proxy did not mark as HTTPS is refused with 403. Without a trusted proxy the
  server cannot tell how a request arrived, so there is no check per request.
  `require_https = false` waives both, for an install on a private network without HTTPS; sign-in
  tokens then travel unencrypted, and the start-up log and the Test button say so. The shared
  token is not affected by this setting.
- `allow_insecure_provider` (default `false`): the issuer, discovery and key addresses must be
  `https://`, except on `localhost`. `true` allows `http://` for a provider on a trusted network.
  Keys fetched without TLS can be swapped by anyone on the way, who could then make tokens of
  their own; keep it off where you can.
- `tls_ca`: the CA certificate (PEM) that signed the provider's certificate, when it comes from
  a private CA. Unset, the system's trusted certificates are used.

### What clients see

For people who debug a client. Nothing here is a secret.

- **A request without a valid token** gets 401 with, for example:

  ```
  WWW-Authenticate: Bearer realm="simmer", resource_metadata="https://simmer.example.org/.well-known/oauth-protected-resource/mcp", scope="simmer:read simmer:write"
  ```

  `scope` is `scopes_advertised` (default: the read scope, and the write scope while `mcp.mode`
  is `read-write`, followed by the scopes the chosen `provider` needs), left out when the list
  is empty. A token that was sent and refused adds
  `error="invalid_token"`. While sign-in is off, or `mcp.mode` is `off`, the header is the bare
  `Bearer` as before.
- **Too many wrong tokens.** Wrong bearer tokens are counted per client address (an IPv6
  address counts as its /64): a token that is neither the shared token nor a valid sign-in
  token, and a sign-in token sent over plain HTTP where `mcp.oidc.require_https` refuses it.
  After 10 in 60 seconds, a wrong token gets **429 `too_many_attempts` with `Retry-After`**
  (the seconds until the window ends) instead of 401. The right token is checked first and
  always gets in, also from an address that is over the limit, so a stranger behind the same
  address cannot lock an assistant out. Not counted: a request without an `Authorization:
  Bearer` header (an assistant's first request, before it signs in, carries none), a valid
  sign-in token without a grant (403), and a sign-in token that could not be checked (503).
  The numbers are provisional.
- **The metadata document** (RFC 9728, OAuth Protected Resource Metadata) tells a client where
  to sign in. It is served without a login at `/.well-known/oauth-protected-resource/mcp` and
  at `/.well-known/oauth-protected-resource`:

  ```json
  {
    "resource": "https://simmer.example.org/mcp",
    "authorization_servers": ["https://idp.example.org"],
    "scopes_supported": ["simmer:read", "simmer:write", "offline_access", "groups", "profile"],
    "bearer_methods_supported": ["header"],
    "resource_name": "Simmer"
  }
  ```

  Both addresses answer 404 while sign-in is off. They keep answering while `mcp.mode` is `off`,
  since they only repeat the settings.
- **Which tokens are access tokens.** Only an access token opens `/mcp`. A token with an
  `at_hash` or `c_hash` claim, or a payload `typ` of `ID`, is an ID token and is refused. A
  token whose header `typ` is `at+jwt` is an access token. Any other token must carry a `scope`
  or `scp` claim, else it is refused with the reason `not marked as an access token (no at+jwt
  type and no scope claim): an ID token?`. A `nonce` claim is no reason to refuse (Authentik
  copies it into access tokens).
- **A token for another audience** is refused with a reason that names the audience it
  carries: `wrong audience (the token is for: ...)`.
- **A valid token that may do nothing** gets 403 with `error="insufficient_scope"` in the same
  header.
- **While the provider's keys cannot be fetched** (the provider is down or unreachable, or its
  certificate is not trusted), a sign-in token gets **503 with `Retry-After`**, not 401: the
  token may be fine, and a 401 would make Home Assistant ask its user to sign in again. Keys are
  fetched when the first token arrives and kept for `jwks_cache_ttl_secs`, so a provider that
  starts after Simmer needs no restart of Simmer. The shared token keeps working meanwhile.
- **While `mcp.mode` is `off`**: 403 `mcp_off`, as for the shared token.

### Testing a set-up

**The Test button** ("Test the sign-in provider", on the settings page beside the sign-in
settings, administrators only) tests the values in the form before they are saved, together
with the settings that are read at start only; with nothing changed in the form it tests the
settings in use. It works also while sign-in is still off, and nothing is saved or applied by
it. A value the settings page would refuse on saving is refused by the test in the same words.
It checks that the provider's discovery document can be fetched over verified TLS
(a certificate that does not verify is named, with a hint to `tls_ca`), that its `issuer`
equals the configured one exactly, that the keys can be fetched and at least one fits
`allowed_algs`, and that `resource` is an `https://` address. It also gives notes that do not
fail the test: the provider does not offer `client_secret_post` or PKCE with `S256` (Home
Assistant needs both); `scopes_advertised` lacks `offline_access` (not for Keycloak, which gave
a refresh token without it); HTTPS is waived. About groups it does not guess: with no provider
chosen it gives a note only when the provider's discovery document lists a scope with "group"
in its name and `scopes_advertised` holds none of them. With a provider chosen the notes come
from what was seen with it:

- `require_at_jwt` is on, but the provider does not mark its tokens `at+jwt` (Authentik,
  Keycloak): every token will be refused. Or it is off, and the provider does mark them
  (Authelia, Pocket ID): it can be switched on.
- Authentik, with `audience` holding only the address of `/mcp`: every token will be refused as
  "wrong audience" until the Client ID is entered in `audience`.
- Keycloak, when an advertised scope is not in its discovery document's `scopes_supported`:
  Keycloak refuses a sign-in that asks for a scope it does not know. The note names them.
- Authentik, when no published key can be used: a signing key must be chosen on the provider.
- With the group rule on, how the groups reach the access token at that provider: the scope
  `groups` (Authelia) or `profile` (Authentik) among the advertised scopes, the "Group
  Membership" mapper with the full path off (Keycloak), the claim mapping (Pocket ID).

The last note always says what the test cannot see: it reads the provider's documents and sees
no token. Whether tokens carry the audience and the groups Simmer looks for shows only when an
assistant signs in. The answer also names the `provider` and states the rules in force. One
test every 10 seconds on the server, whatever is tested.

**One person's rights.** Groups exist only in the token of someone who has signed in, so no
button can test them. Instead the server writes one log line for each new token it sees at
`/mcp` (not one per request): for an accepted token the caller, the client, the scopes and
groups seen and the grant; for a refused one the reason, such as "no matching group", with the
groups seen. To check a person, connect an assistant as that person and read the line under
Settings, Logs ("OIDC token accepted at /mcp" or "OIDC token refused at /mcp"). Tokens and headers are never logged, and claims only from tokens whose signature
and issuer checked out.

**Recent sign-ins.** The server also keeps the last 8 sign-in tokens it judged, in memory: the
time, whether the token was accepted, refused or gave no rights, the reason, and the name,
client, scopes and groups as in the log line, never the token. They are kept until the sign-in
settings change or the server restarts. The settings page shows them under "Recent sign-ins";
an administrator reads them at `GET /api/mcp/oidc/recent`. After a refused sign-in, look there
first.

### Authelia

Simmer's sign-in was built and tried with Authelia (4.39). Authelia gives opaque access tokens
unless the client asks for JWT, so the client needs `access_token_signed_response_alg`.

Define the two scopes and a claims policy that copies the name and the groups into the access
token, then the client. The names below are made up:

```yaml
identity_providers:
  oidc:
    scopes:
      'simmer:read':
        claims: []
      'simmer:write':
        claims: []
    claims_policies:
      'simmer-resource':
        access_token: ['preferred_username', 'groups']
    authorization_policies:
      'simmer-users':                 # who may sign in at all
        default_policy: 'deny'
        rules:
          - policy: 'one_factor'
            subject: 'group:simmer-writer'
          - policy: 'one_factor'
            subject: 'group:simmer-reader'
    clients:
      - client_id: 'simmer-home-assistant'
        client_name: 'Simmer (Home Assistant)'
        client_secret: '<the digest from: authelia crypto hash generate>'
        public: false
        authorization_policy: 'simmer-users'
        claims_policy: 'simmer-resource'
        require_pkce: true
        pkce_challenge_method: 'S256'
        redirect_uris:
          - 'https://my.home-assistant.io/redirect/oauth'
          - 'https://ha.example.org/auth/external/callback'
        audience:
          - 'https://simmer.example.org/mcp'   # equal to Simmer's resource
        requested_audience_mode: 'implicit'
        scopes: ['offline_access', 'profile', 'groups', 'simmer:read', 'simmer:write']
        grant_types: ['authorization_code', 'refresh_token']
        response_types: ['code']
        token_endpoint_auth_method: 'client_secret_post'
        access_token_signed_response_alg: 'RS256'   # JWT access tokens; the default 'none' gives opaque ones
```

The scopes: `offline_access` gives the assistant a refresh token, so that it can get new tokens
without a new sign-in; `groups` and `profile` put the `groups` and `preferred_username` claims
into the access token. `openid` is not needed; without it Authelia issues no ID token. (An ID token is the wrong kind
of token for `/mcp`, and Simmer refuses one.) List the same scopes in `scopes_advertised`: Home Assistant
asks for exactly those, and Authelia refuses a sign-in that asks for a scope not on the client
(`invalid_scope`).

The matching settings:

```toml
[mcp.oidc]
enabled = true
provider = "authelia"
issuer = "https://idp.example.org"        # Authelia's address, no trailing slash
audience = ["https://simmer.example.org/mcp"]
scope_read = "simmer:read"
scope_write = "simmer:write"
groups_claim = "groups"
# scopes_advertised: with provider = "authelia" the default is the two scopes above, then
# offline_access, groups and profile
username_claim = "preferred_username"     # only if people cannot change it in your directory
require_at_jwt = true
# tls_ca = "/etc/simmer/idp-ca.pem"
```

What was seen with Authelia (sign-in and tokens, with a test client):

- The access token is a JWT with `typ` `at+jwt`, so `require_at_jwt = true` works.
- The scopes arrive in `scp`, as a list; there is no `scope` claim. The client is in
  `client_id`; there is no `azp`.
- Authelia puts the address Home Assistant sends as `resource` into `aud`, if it is on the
  client's `audience` list; another address is refused with `invalid_target`.
- `groups` is `null` for a person in no group. Simmer reads that as "no groups".
- `groups` is in the token only when the `groups` scope was asked for, `preferred_username`
  only with `profile`. With the group rule on and `groups` missing from `scopes_advertised`,
  every token arrives without groups and is refused.
- Without `offline_access` there is no refresh token.
- **Authelia grants every scope listed on the client to every person it lets sign in.** So
  read versus write per person needs the group rule.
- The `sub` is an opaque id kept in Authelia's database. Back that database up: if it is lost,
  everybody gets a new `sub`, and so a new caller name in Simmer.
- Authorization codes live one minute. If the hand-off back to the assistant is slow, the
  sign-in fails with `invalid_grant`; start it again.
- Each refresh gives a refresh token with a full new lifetime. An assistant stays signed in as
  long as it refreshes at least once within that lifetime (Authelia's default is 90 minutes);
  if it is off for longer, someone must sign in again. Lifetimes are set under
  `identity_providers.oidc.lifespans`.

### Home Assistant

Home Assistant's MCP integration connects by signing in. It has no field for a fixed token when
a server is added by its address. The steps, from the client at the provider to the check in
Simmer, with certificates from a CA of your own and what to do when it does not work, are on a
page of their own: [HOME_ASSISTANT.md](HOME_ASSISTANT.md). They were tried with Home Assistant
2026.12 against Simmer and Authelia.

In short:

- The client at the provider is confidential with `client_secret_post` and PKCE `S256`; its
  redirect addresses are `https://my.home-assistant.io/redirect/oauth` and
  `https://ha.example.org/auth/external/callback` (Home Assistant's own address).
- The address typed into Home Assistant must equal `resource` exactly: Home Assistant compares
  the address it was given with the `resource` of the metadata document and stops when they
  differ. It then asks the provider for every scope in `scopes_advertised`.
- Home Assistant must trust the CA that signed Simmer's certificate and the one that signed the
  provider's. It refuses a CA certificate whose Basic Constraints are not marked critical
  ("Basic Constraints of CA cert not marked critical"); such a CA certificate can be signed
  again with the same key ([how](HOME_ASSISTANT.md#certificates-from-your-own-ca)).
- A 401 from `/mcp` makes Home Assistant ask for a new sign-in, which someone must do by hand.
  That is why Simmer answers 503, not 401, while it cannot reach the provider.
- One entry signs in once and records that person for every request ([above](#who-a-change-is-recorded-as)).

### Claude Code

Claude Code can sign in with a client registered by hand at the provider:

```bash
claude mcp add --transport http simmer https://simmer.example.org/mcp \
  --client-id simmer-claude-code --client-secret --callback-port 33418
```

`--client-secret` asks for the secret; `--callback-port` fixes the local port Claude Code
receives the sign-in on, so that its redirect address can be registered at the provider. This
was **not tried** against a provider yet, and which redirect address Claude Code sends was not
checked.

### Authentik, Keycloak and Pocket ID

Authentik 2026.11.1, Keycloak 26.8.3 and Pocket ID 3.2.0 were tried in December 2026, with
scripted sign-ins (authorization code with PKCE) for a writer, a reader and a person in neither
group, all on one machine over plain HTTP, set up through the providers' APIs. No real assistant
(Home Assistant, Claude Code) and no HTTPS were tried with these three. All three work; the
values differ per provider. The settings page shows the same set-up steps once the provider is
chosen.

In all four providers scopes are given per client, not per person: with the scope rule alone
every person who can sign in gets the rights of the app. Groups are the per-person rule.

### Authentik

The values for Simmer:

```toml
[mcp.oidc]
enabled = true
provider = "authentik"
issuer = "https://auth.example.org/application/o/simmer/"   # one per application, slash at the end
audience = ["simmer-home-assistant"]       # the Client ID: Authentik puts it into aud
groups_claim = "groups"
username_claim = "preferred_username"
# scopes_advertised: by default the rule's scopes, then openid, profile and offline_access
```

What to set up at Authentik:

- Choose a signing key on the OAuth2 provider. Without one Authentik signs with a shared secret
  (HS256), which Simmer refuses; the Test button then finds no usable key.
- Authentik puts the client ID into a token's audience and ignores the `resource` parameter.
  Enter the Client ID in "Audiences a token may carry" (`audience`).
- The groups (plain names) and the user name come with the scope `profile`. There is no
  `groups` scope, and scopes Authentik does not know are silently dropped.
- A refresh token is given only when `offline_access` is asked for.
- Custom scopes, such as `simmer:read`, are scope mappings on the provider, and every person
  gets them.
- The issuer is one address per application, with the slash at the end. Authentik builds it
  from the host name of each request, so use the host name assistants reach it by.

What was seen: the header `typ` is `JWT`, the token lives 3600 seconds, it is signed with RS256
once a signing key is chosen, and `groups` is `[]` for a person in no group. Authentik copies the
`nonce` of the sign-in into the access token.

### Keycloak

The values for Simmer:

```toml
[mcp.oidc]
enabled = true
provider = "keycloak"
issuer = "https://auth.example.org/realms/home"   # the realm's address, no slash at the end
# audience: the default, the address of /mcp, put there by the "Audience" mapper
groups_claim = "groups"
username_claim = "preferred_username"
# scopes_advertised: by default the rule's scopes, then openid and profile; only scopes of the realm
```

What to set up at Keycloak:

- An "Audience" mapper on the client, with the address of `/mcp` as a custom audience. Without
  it tokens are for `account` and are refused; Keycloak ignores the `resource` parameter.
- A "Group Membership" mapper on the client: claim name `groups`, in the access token, full
  group path off. With it on, names arrive as `/simmer-writer` and do not match.
- A sign-in that asks for a scope Keycloak does not know fails altogether (`invalid_scope`), so
  "Scopes assistants ask for" may hold only scopes of the realm. Custom scopes, such as
  `simmer:read`, are client scopes, given to the client as optional scopes. The Test button
  names advertised scopes the realm does not list.

What was seen: the header `typ` is `JWT`, the token lives 300 seconds, and Keycloak gave a
refresh token also without `offline_access`.

### Pocket ID

The values for Simmer:

```toml
[mcp.oidc]
enabled = true
provider = "pocket-id"
issuer = "https://id.example.org"           # its own address, no slash at the end
# audience: the default, the address of /mcp, given by the API below
groups_claim = "groups"
username_claim = "preferred_username"
require_at_jwt = true
# scopes_advertised: by default the rule's scopes, then offline_access, groups and profile
```

What to set up at Pocket ID:

- The feature "Claim mappings": a policy that includes `groups` and `preferred_username` in the
  access token, assigned to the client.
- The feature "APIs": an API whose resource address is the address of `/mcp`, with the client
  allowed to use it on behalf of people (with permissions such as `simmer:read` and
  `simmer:write` when the scope rule is used). Without it tokens are for the client ID and are
  refused, and a sign-in that sends a `resource` Pocket ID does not know is refused.

What was seen: the header `typ` is `at+jwt`, the token is signed with RS256 and lives 3600
seconds. Pocket ID offers no dynamic client registration, so each assistant needs a client
registered by hand. People sign in with a passkey.

### Other providers (not tried)

Other providers are expected to work if they can do what is listed at the top of this section.
Leave `provider` empty and check that the provider:

- issues JWT access tokens, not opaque ones;
- can put the address of `/mcp` (or a value you set as `audience`) into `aud`;
- offers a flat claim with the groups, if you use the group rule.

### Which clients

- **Home Assistant**: tried against Simmer with Authelia ([HOME_ASSISTANT.md](HOME_ASSISTANT.md#what-was-tried)),
  not with the other three.
- **Claude Code**: possible with a client registered by hand; not tried.
- Any other client that follows the MCP authorization standard and has a client registered at
  the provider is expected to work, and was not tried.
- Clients that depend on dynamic client registration (registering themselves at the provider)
  need a provider that offers it; Simmer has no part in it.
- Clients that run in a web browser are not supported in this version.

### Limits

- **No revocation.** A token stays valid until it expires: switching a person off at the
  provider does not stop a token already issued. Set short access-token lifetimes at the
  provider, 5 to 15 minutes; assistants with a refresh token get new ones by themselves.
- **Opaque access tokens are not supported.**
- **Clocks.** The times in a token are checked against the server's clock, with
  `clock_skew_secs` (default 60) of leeway. Keep the clocks of the server and the provider set
  by NTP.

### Troubleshooting

| What you see | Why | What to do |
|---|---|---|
| Every sign-in token is refused (401); the log says `wrong audience (the token is for: ...)` | `audience` (by default the address of `/mcp`) is not what the provider puts into `aud`; the reason names what it does put there | Authentik: enter the Client ID in `audience`. Keycloak: add the "Audience" mapper (a token for `account` lacks it). Pocket ID: add the API for the address of `/mcp` (a token for the client ID lacks it). Otherwise set `audience` to the value the provider uses |
| Every sign-in token is refused (401); the log says `ID token` or `not marked as an access token` | The assistant sends the ID token, or the provider's access token has neither the type `at+jwt` nor a `scope` or `scp` claim | Make the assistant send the access token; make the provider put the scopes into its access tokens |
| Every sign-in token is refused (401); the log says `wrong issuer` | `issuer` differs from the token's `iss`, often by a trailing slash | Write `issuer` exactly as the provider does; the Test button compares it with the discovery document |
| Every sign-in token is refused (401); the log says `not a JWT` | The provider issues opaque tokens | Make it issue JWT access tokens (Authelia: `access_token_signed_response_alg`) |
| 403 for everybody with the group rule on; the log says `no matching group` and shows no groups | The provider does not put the groups into the access token | Authelia: `groups` in `scopes_advertised`. Authentik: `profile` there (it has no `groups` scope). Keycloak: the "Group Membership" mapper (do not add a `groups` scope: an unknown scope makes every sign-in fail). Pocket ID: the claim mapping. Choosing the provider sets the scopes and makes the Test button say this |
| 403 for everybody with the group rule on; the log shows groups such as `/simmer-writer` | Keycloak sends the full group path | Switch "full group path" off in the "Group Membership" mapper |
| 403 for everybody with the group rule on | The group names differ from `group_read` and `group_write`, or `groups_claim` names another claim | Compare with the groups the log line shows; names are compared exactly, case included |
| A new sign-in every few minutes | No refresh token: `offline_access` is not in `scopes_advertised` or not allowed on the client | Add it in both places (Keycloak gave a refresh token without it) |
| A sign-in fails at the provider with `invalid_scope` | `scopes_advertised` holds a scope the provider does not know (Keycloak, Authelia) | Set up the scope at the provider, or take it out of "Scopes assistants ask for" |
| 503 with `Retry-After` | The server cannot fetch the provider's keys: the provider is down, unreachable from the server, or its certificate is not trusted | Press the Test button; set `tls_ca` for a private CA; set `discovery_url` or `jwks_url` when the server reaches the provider by another address |
| The server does not start, `simmer check-config` fails, or the settings page refuses to save | A setting is missing or wrong | The message names the setting |
| Home Assistant stops after reading the metadata | The address typed into the client is not `resource` exactly | Type the same address, or set `resource` to the address people use |
| A sign-in token on plain HTTP is refused with 403 | `require_https` and a trusted proxy that did not mark the request as HTTPS | Reach the server over HTTPS, or set `require_https = false` on a private network |

## Tools

Results are structured JSON (`structuredContent`, also mirrored as text). Failures are tool errors (`isError: true`) with
`{"error": {"code", "message", ...}}`, the same object the HTTP API returns (`bad_request`, `not_found`, `conflict`,
`revision_required`, `idempotency_key_reused`, `outcome_unknown`, `not_saved`, `git_error`, …). Recipe ids accept a uuid, a slug or a repo path.

There are 59 tools: 35 for the recipes, 22 for the [shopping lists](#shopping-lists), which are
listed only while shopping lists are switched on, and 2 for the [meal plan](#meal-plan), listed only
while the meal plan is switched on. The tool descriptions are written for an assistant
and say when to use a tool; the conventions all tools share (recipe ids, revisions, retries, the
preview of multi-file operations) are in the server's instructions, which a client receives when it
connects. Some REST routes have no tool on purpose (below; the parity table at the end marks them with —).

| Group | Tools (main arguments) |
|---|---|
| server | `server_version` (an answer also shows the server is up; database, clone and index state are in `repo_sync_status`) |
| recipes, read | `recipes_search` (`q`, `tag`, `tags`: a comma-separated list of tags a recipe must all have, `category`, `ingredient`: only recipes that use it, `variation`: `true` only variations / `false` only recipes that are not, `adapted_from`: only the variations of this recipe (id, path or slug), `limit`, `offset`), `recipes_get` (`id`) (summaries and the detail carry `author`, read from the `author` key only (its spelling normalised as for every key, so `Author:` counts); `source` still falls back to `author` when a file has no source; summaries and the detail carry `variation: true\|false` (the front matter key `adapted_from` names another recipe's id, also one that was deleted); the detail carries `adapted_from`: `{path, id, slug, title}` of the recipe the front matter key `adapted_from: <id>` names (written when a variation draft is saved), or `null`, and `adapted_from_id`, that id also when its recipe is gone; see [docs/DRAFTS.md](DRAFTS.md#variations-of-a-saved-recipe); the detail carries `weighable: true|false`, whether showing the recipe by weight could change an amount, see [Weights](#weights); the detail's pictures are `image`, `images` (gallery), `steps[].images` and `source_images` (original pictures: the photographed recipe card or page, always present, `[]` when there are none), see [docs/IMAGES.md](IMAGES.md#references); the stored .cook text is `cook_source`), `recipes_export` (optional `recipes`: ids, slugs or paths; only those, see [docs/BACKUP.md](BACKUP.md#export-chosen-recipes); without them every recipe), `recipes_preview` (recipe fields or `cook`, optional `id` when editing; answers the assembled text, parsed fields including `author` and `servings_text`, `errors`, and the advisory `warnings: [{code, message, line, column}]`, always present and never affecting `ok`; an ingredient that references another recipe, `@./other{}`, carries `reference: {path, id, slug, title}` or `null`, see [docs/RECIPE_WARNINGS.md](RECIPE_WARNINGS.md)) |
| recipe history | `recipes_history` (`id`, `limit` (default 50, at most 200), `before`: a commit from the previous page), `recipes_history_get` (`id`, `commit`, `diff`), both read-only; `recipes_restore` (`id`, `commit`, `expected_revision`, `drop_missing_pictures`, `idempotency_key`); see [History and restore](#history-and-restore) |
| recently deleted (administration) | `recipes_deleted` (`limit` (default 50, at most 200), `before`: `next_before` of the previous page; or `commit` and `path` for one deleted recipe), read-only; `recipes_undelete` (`commit`, `path`, `new_path`, `drop_missing_pictures`, `idempotency_key`); see [Recently deleted recipes](#recently-deleted-recipes) |
| recipes, write | `recipes_create` (recipe fields: `title`, `description`, `servings`, `prep_minutes`, `cook_minutes`, `source` (the link to the original, or a book title), `author` (front matter `author:`, who the recipe is credited to), `tags`, `categories`, `metadata`, `body` or `steps`, `image`, `images`, `source_images` (original pictures; absent keeps, `[]` removes); or `cook`; `idempotency_key`), `recipes_update` (`id`, `expected_revision`, `idempotency_key`, optional `variation_instruction` or `converted_to_weights`, recipe fields or `cook`; see [Writes](#writes-revisions-idempotency-outcomes)), `recipes_delete` (one recipe: `id`, `expected_revision`, `idempotency_key`), `recipes_delete_many` (several: `recipes`: ids, slugs or paths, with the [multi-file arguments](#multi-file-operations); see [Removing several recipes](#removing-several-recipes)), `recipes_add_note` (`id`, `text`, optional `date`, `expected_revision`, `idempotency_key`; see [Notes](#notes)) |
| pictures | `images_upload` (`media_type`, `data` base64, optional `thumb`; without `thumb` the server makes the thumbnail unless the picture is small enough to be its own); the picture is committed with the next recipe save that references it, see [docs/IMAGES.md](IMAGES.md#thumbnails) |
| pictures made by AI | `images_generate` (`recipe`: id, slug or path; or `draft`: `{title, description?, body?, tags?, categories?}`; optional `hint`: how the picture should look, at most 300 characters); answers like `images_upload` plus `generated: true`, `model` and `prompt`; the picture is pending until a save references it (with front matter `image_generated: true`); errors `feature_off` (switched off), `unavailable` (no picture model set up), `busy`, `not_found`, `no_recipe_text`, `bad_gateway`, `picture_key_refused`; see [docs/IMAGES.md](IMAGES.md) |
| drafts | `recipes_draft` (`source`: `url` with `url`, `text` with `text`, `image` with `images: [{media_type, data}]`; `text` and `image` take an optional `url`, the link to the original; `choices`, `pick` and `combine` for material with several recipes); saves no recipe (not a read-only tool: it may store the page's picture as a pending upload, and a draft from pictures keeps those pictures, re-encoded as JPEG without EXIF data and with thumbnails, as pending uploads whose paths are `draft.source_images`, in the request's order; a picture that cannot be kept is a warning); the draft carries the create fields (`source_images` included) plus `servings_text`, `suggested_tags` and `suggested_categories`, see [docs/DRAFTS.md](DRAFTS.md). `recipes_draft_variation` (`recipe`, `instruction`, optional `context` and `copy_image`): a saved recipe rewritten by the model as a new recipe, the same as `POST /api/recipes/draft` with `source: "variation"`; the draft's `adapted_from` names the original, saved as `metadata: {"adapted_from": "<id>"}`; `copy_image: true` keeps the original's main picture. `recipes_draft` still accepts `source: "variation"` with those fields, but its schema no longer lists them. |
| scale | `recipes_scale` (`id`, `mode`, and one target: `factor`, `servings`, or `ingredient`/`occurrence` with `quantity` and `unit`; `constraints` in AI mode; `weights` and `lookup` for amounts by weight, `lookup` refused in `read-only` mode; see [ARCHITECTURE.md](ARCHITECTURE.md#scaling-and-questions) and [Weights](#weights)) |
| import | `recipes_import` (`files: [{name, content}]`, with the [multi-file arguments](#multi-file-operations)) |
| labels (tags and categories) | `labels_list` (`kind`), `labels_create` (`kind`, `name`, `recipes`), `labels_rename` (`kind`, `name`, `new_name`), `labels_merge` (`kind`, `sources`, `target`), `labels_delete` (`kind`, `name`), `labels_assign` / `labels_unassign` (`kind`, `id`, `name`, `expected_revision`, `idempotency_key`). `kind` is required: `tag` or `category`. `labels_assign` does not need a defined label: a new name is added to the recipe as written. |
| tag groups | `tag_groups_set` (`groups: [{name, tags}]`, the complete list; `expected_revision` or the multi-file arguments) |
| ingredients | `ingredients_list` (`q`, `limit`, `offset`), `ingredients_rename` (`from`, `to`), `ingredients_merge` (`sources`, `target`) |
| repo | `repo_sync` (`full`), `repo_sync_status` |
| operations | `operations_get` (`id`: an operation id) |
| shopping lists | `shopping_lists_list`, `shopping_lists_get`, `shopping_lists_text`, `shopping_lists_create`, `shopping_lists_update`, `_delete`, `shopping_lists_preview_add`, `shopping_lists_add_recipes`, `_rescale_recipe`, `_remove_recipe`, `_refresh_recipe`, `shopping_lists_add_items`, `shopping_lists_check`, `_update_item`, `_answer_item`, `_delete_item`, `_restore_item`, `shopping_lists_clear_checked`, `staples_list`, `staples_update`, `aisles_list`, `aisles_update`; see [Shopping lists](#shopping-lists) |
| meal plan | `meal_plan_get` (`from`, `to`), `meal_plan_set` (`add`, `update`, `remove`, `idempotency_key`), `meal_plan_shift` (`from` or `entry`, `reach`, `idempotency_key`); see [Meal plan](#meal-plan) |

`labels_assign`, `labels_unassign` and `recipes_add_note` name the recipe `id`, like every `recipes_*` tool; the
old name `recipe` is still accepted.

Multi-file tools (`labels_create`/`rename`/`merge`/`delete`, `ingredients_rename`/`merge`, `recipes_import`,
`recipes_delete_many`, `tag_groups_set`) also take `preview`, `preview_token`, `expected_revision` and
`idempotency_key`.

**REST routes without a tool.** These stay in the API; over MCP there is no tool for them, by design:

| Route | Over MCP instead |
|---|---|
| `GET /health` | `server_version` (it answers whenever the server is up) |
| `GET /api/recipes/{id}/cook` | `recipes_get` carries the stored text as `cook_source` |
| `GET /api/ingredients/{name}/recipes` | `recipes_search` with `ingredient` |
| `GET /api/facets` | `recipes_search`; the filter-menu counts are for the web UI |
| `POST /api/recipes/{id}/ask` | none: the MCP client is the assistant |
| `POST /api/import/dir` | `recipes_import` with the files' content; on the server, `simmer import-dir` |
| `POST /api/recipes/{id}/normalize-id`, `POST /api/recipes/{id}/new-id`, `POST /api/admin/assign-ids` | none: administration, see [Recipe id operations](#recipe-id-operations) (`simmer assign-ids`) |
| `POST /api/taxonomy/export` | none: a one-time migration, `simmer export-taxonomy` |
| `GET /api/meal-plan/changes` | `meal_plan_get` answers `change`; polling is for the page |
| `GET /api/meal-plan/recent` | `recipes_search`; the recently planned recipes are for the page's picker |
| `POST /api/meal-plan/entries/{id}/restore` | none: Undo of the page. Over MCP, add the entry again with `meal_plan_set` (it gets a new id) |
| `POST /api/meal-plan/shift` with `undo` | none: Undo of the page. Over MCP, move the entries back with `meal_plan_set` |
| `GET /api/meal-plan/feed/{file}`, `GET /api/meal-plan/feed`, `POST /api/meal-plan/feed/replace` | none: the calendar feed is for calendar apps, its address for the page and for administrators ([MEAL_PLAN.md](MEAL_PLAN.md) 14.7) |
| `POST /api/meal-plan/suggest`, `GET` and `DELETE /api/meal-plan/suggest/{job}` | none: an assistant that plans is itself the one that suggests; it reads the collection with `recipes_search` and plans with `meal_plan_set` |

## Feature switches: MCP mode, Origin check, AI features

### MCP mode

`[mcp] mode` (`SIMMER_MCP_MODE`) is `off`, `read-only` or `read-write`. It applies to `/mcp` and to
`simmer mcp-stdio` alike. When it is not set the mode is `read-write`, which is what the server did
before the setting existed: every tool, over HTTP whenever a token is set, and over stdio. (A new
install gets `off` written by the setup screen.)

| Mode | `/mcp` (Streamable HTTP) | `simmer mcp-stdio` |
|---|---|---|
| `off` | 403 `mcp_off` for every request | does not start; the message names the setting |
| `read-only` | lists and accepts only the read-only tools | the same |
| `read-write` | every tool | every tool |

Over HTTP the bearer token (or a [sign-in token](#sign-in-with-an-oidc-provider)) is required in
every mode and is checked first: a request without it is 401 whatever the mode. A call to a tool that is not read-only while the mode is `read-only` is a tool
error with the code `mcp_read_only`; nothing is run. `GET /api/mcp/connection` (the "Connect an AI
assistant" dialog, [above](#the-connect-an-ai-assistant-dialog)) carries `mode`, one of the three values.

A tool is marked read-only (`annotations.readOnlyHint: true`) only when it writes nothing on the
server: not the repository, not the index, not a pending picture, not a shopping list, not the meal
plan. These 19 are:

`server_version`, `recipes_search`, `recipes_get`, `recipes_preview`, `recipes_export`, `recipes_scale`,
`recipes_history`, `recipes_history_get`, `recipes_deleted`, `operations_get`, `labels_list`,
`ingredients_list`, `repo_sync_status`, and of the shopping lists `shopping_lists_list`,
`shopping_lists_get`, `shopping_lists_text`, `shopping_lists_preview_add`, `staples_list`, `aisles_list`,
and of the meal plan `meal_plan_get`.

The other 40 are not, and are refused in `read-only` mode. Besides the tools that commit, that is
`repo_sync` (it moves the clone and rewrites the index), `images_upload` and `images_generate` (they
store a pending picture), and `recipes_draft` and `recipes_draft_variation`: they save no recipe, but a
draft from a page or a video stores that page's picture as a pending upload, and `recipes_draft` fetches
addresses the caller names. `recipes_scale` is read-only although it may ask the AI model, with one
exception: `lookup: true` stores the model's answers in the density cache ([Weights](#weights)), so in
`read-only` mode a call with `lookup: true` is refused with `mcp_read_only` before anything runs (the
message says to call again without `lookup`). `operations_get` may fetch from the git remote to answer. `shopping_lists_preview_add` is read-only although it may
ask the AI model about aisles and conversions: it stores nothing the model said. The first call of
any shopping tool makes the household's defaults (a store with its aisles, the default list, the
default staples) when they are not there yet, as the first visit of the shopping pages does; that is
the one thing a read-only shopping tool may write.

Per the MCP specification a tool that is not read-only counts as destructive unless it says
otherwise. The tools that only add say `destructiveHint: false`: `recipes_create`, `recipes_draft`,
`recipes_draft_variation`, `images_upload`, `images_generate`, `recipes_import`, `recipes_add_note`,
`recipes_undelete`, `labels_create`, `labels_assign` and `repo_sync`. `recipes_delete`,
`recipes_delete_many`, `labels_delete` and `meal_plan_set` (it can remove entries) say
`destructiveHint: true`. `recipes_draft`,
`recipes_draft_variation` and `images_generate` say `openWorldHint: true`.

The shopping tools also follow `[shopping] enabled`; see [Shopping lists](#shopping-lists). The meal
plan's tools follow `[meal_plan] enabled`; see [Meal plan](#meal-plan).

### Origin and Host of `/mcp`

So that a web page open in someone's browser cannot drive the server, `/mcp` checks `Origin` as the
MCP specification requires:

* no `Origin` header (every MCP client that is not a browser): accepted;
* `Origin` is this server's own address: accepted. That is `SIMMER_PUBLIC_ORIGIN` when it is set, otherwise
  the host and port in the request's own `Host` header;
* `Origin` is listed in `[mcp] allowed_origins` (`SIMMER_MCP_ALLOWED_ORIGINS`): accepted;
* anything else, `null` included: 403 `origin_not_allowed`.

The token is checked before the origin. `Host` is checked for every route, `/mcp` included, when
`SIMMER_PUBLIC_ORIGIN` is set (`SIMMER_ALLOWED_HOSTS` adds names). Without `SIMMER_PUBLIC_ORIGIN` the server does not
know its own name, so a page that reaches it under a host name of its own passes the origin check;
it still needs the token. Set `SIMMER_PUBLIC_ORIGIN` on a server that browsers can reach.

### AI features

`[ai] enabled` is the master switch and `[ai.features]` has one switch each for `ask`,
`smart_scale`, `drafts` and `picture_gen`. A switch that is not set is on. A feature is available
when the master switch is on, its own switch is on, and the endpoint and model it needs are
configured (the text model for Ask, smart scaling and drafts; the picture model for pictures). On a
new install every switch is on and nothing is configured, so no AI feature is available.

| Feature | Endpoints | Tools |
|---|---|---|
| `ask` | `POST /api/recipes/{id}/ask`, `POST /api/ask` | none (the REST routes stay; the MCP client is the assistant); also needed by `recipes_draft_variation` |
| `smart_scale` | `POST /api/recipes/{id}/scale` with `mode: "ai"` or `lookup: true` | `recipes_scale` with `mode: "ai"` or `lookup: true` |
| `drafts` | `POST /api/recipes/draft` from text, pictures, a video, or a page without recipe data, or a variation | `recipes_draft`, the same; `recipes_draft_variation` (needs `ask` too) |
| `picture_gen` | `POST /api/images/generate` (its jobs: `GET` and `DELETE /api/images/generate/{job}`) | `images_generate` |

A feature that is switched off answers 403 `feature_off` with `feature` (one of the four names) and
a message that names the setting; nothing is sent to the AI endpoint. With the master switch off the
server has no AI endpoint at all. A feature that is on but not configured, or whose model cannot be
reached, answers 503 `unavailable` as before, so a client can tell "switched off" from "not working
right now" by the code.

`GET /api/me` reports what is available, for anonymous callers too:
`"ai": {"ask": bool, "smart_scale": bool, "drafts": bool, "picture_gen": bool}`. The fields it had
before follow the switches: `drafts.text`, `drafts.image` and `drafts.video` are false while drafts
are off, and `images.generate` while pictures made by AI are off. `drafts.url` stays true.

Not affected by any of these switches: creating and editing recipes, file import, tags, search,
linear scaling, weights from the built-in table and the cache, picture upload, and a draft from a web page that carries schema.org Recipe data.

### Provider presets

The AI features talk to any OpenAI-compatible endpoint: a local model (llama-swap,
llama-server, Ollama and the like) or a hosted ("frontier") one. For hosted models the AI
settings offer a **Provider** list that fills in the address and says where to get a key.
A preset only fills in fields. What is saved is the address, key and model as before, so
the presets need no migration and changing the list never changes a saved setting.

Simmer does not follow redirects from the AI address: set the final address. A redirect
answer is reported as an error.

Built in, by name:

| id | Provider | Address | Pictures |
|---|---|---|---|
| `anthropic` | Anthropic | `https://api.anthropic.com/v1` | no (it has no picture models) |
| `google` | Google Gemini | `https://generativelanguage.googleapis.com/v1beta/openai` | yes |
| `mistral` | Mistral | `https://api.mistral.ai/v1` | no (only through its agents API, which is not OpenAI-compatible) |
| `openai` | OpenAI | `https://api.openai.com/v1` | yes |
| `openrouter` | OpenRouter | `https://openrouter.ai/api/v1` | yes, at `images`; models at `images/models` |
| `xai` | xAI | `https://api.x.ai/v1` | yes |

"Pictures" means the same address also makes pictures, and the preset is offered as a
"Picture provider". Pictures are asked for at `<address>/images/generations` and the picture
models are listed at `<address>/models`, unless the preset with that address names other
paths (`picture_path`, `picture_models_path`): OpenRouter makes pictures at `/images` and
lists its picture models at `/images/models`, with the same request and answer. A picture
endpoint whose address is no preset's uses the OpenAI paths.
A preset can also name a key check (`key_check_path`): a path below the address that answers
2xx only with a valid key. OpenRouter's is `key`, because its model lists answer without a
key; the Test buttons of the AI settings ask it ([SETUP_API.md](SETUP_API.md#ai)). No other
built-in preset has one, since none was tried. A preset can name headers to send with the
request for the list of models, besides the key (`models_headers`): Anthropic's has
`anthropic-version`, because its address refuses the list without it (400) although the
requests to a model need no such header. A list that comes in pages (`has_more` and
`last_id` in the answer, as Anthropic's) is read to its end. Google's address is known to
serve its Imagen models; its other picture models may not answer there.
The built-in presets suggest no model names, because those go out of date; type the model
the provider lists. Only the picture endpoints of xAI and OpenAI have been tried against the
real provider ([STATUS.md](STATUS.md)); they are the two presets with picture quirks.

**The override file.** `ai-providers.toml` in the data directory changes the list. It holds
`[[provider]]` entries ([deploy/ai-providers.example.toml](../deploy/ai-providers.example.toml)
shows every field):

- an entry with the `id` of a built-in replaces it completely, in its place;
- `hidden = true` removes the entry with that `id` (only `id` is needed);
- any other `id` is added at the end, in the order of the file.

Fields: `id` (lowercase letters, digits, `-` and `_`), `name`, `base_url`, `needs_key`
(default true), `key_url`, `model`, `vision_model`, `pictures` (default false),
`picture_model`, `picture_path` and `picture_models_path` (paths below the address, without a
`/` at either end; defaults `images/generations` and `models`), `key_check_path` (a path of
the same kind; default none), `models_headers` (a table of at most 8 header names and values,
such as `{ anthropic-version = "2023-06-01" }`; not `authorization`, `host` or `cookie`;
default none), the quirks `no_temperature` and `no_response_format` (default false),
and the picture quirks `picture_no_size` and `picture_no_response_format` (default false).
`base_url` and `key_url` must be `http://` or `https://` addresses without a user name,
password, query or fragment. An unknown field, an id used twice, more than 100 entries or a
file over 256 KiB makes the whole file invalid. A missing file is normal. A file that cannot
be read or is not valid never stops the server: it is logged, the built-in list is used, and
the settings screen shows the reason, naming the entry and the field.

**Quirks** are request fields a provider refuses. When an endpoint's address is the address
of a preset (compared without a trailing `/`, scheme and host in any case), the AI client
leaves out `temperature` (`no_temperature`) or `response_format` (`no_response_format`) in
every request to that endpoint. Anthropic's preset has both: its models answer 400 to
`temperature` and to a `response_format` of `json_object`. The fallback endpoint has its own preset, or none. A
provider that refuses `response_format` with 400 is also retried without it, quirk or not.
The AI client reads the file at start, and again when a setting of the text model changes
(the master switch, an address, the key, a model name, the time limit or a size limit).
After editing the file, restart the server, or save such a change. The settings screens
read the file on every visit.

**Picture quirks** are fields of the picture request a provider refuses, kept apart from the
quirks above because a provider can refuse a field in one request and take it in the other.
When the picture endpoint's address is the address of a preset that makes pictures, the
picture client leaves out `size` (`picture_no_size`) or `response_format`
(`picture_no_response_format`) from the first request on. Built in: xAI has `no_size`
(`grok-imagine-image` refuses `size`) and OpenAI has `no_response_format` (its gpt-image
models refuse it and always answer in base64). Without a picture quirk a refused field still
costs only one request: the picture client asks again without it, and once a picture was
made that way it leaves the field out until the server restarts or a picture setting changes
([IMAGES.md](IMAGES.md)). The picture client reads the file at start and when a picture
setting changes.

## Writes: revisions, idempotency, outcomes

The rules below are implemented once in the service layer (`src/service/write.rs`), and both transports call the same
functions, so the validation, preconditions, outcomes and error objects are the same (`tests/mutation_flow.rs` compares the error
objects byte for byte; `tests/glue.rs` checks structured updates over both). That does not make the transports identical. What
differs, deliberately or not yet aligned:

* the caller (below): a web session is `user:<uid>`, a web visitor without a login is `visitor` (where the access settings let one write), every MCP client over HTTP is `bearer`, stdio is its configured actor;
* `recipes_scale` with `mode: "ai"` or `lookup: true` needs no login over MCP (the bearer token or stdio access is the credential); over the web API it
  needs the access group `ai` (by default: a login; the token is for `/mcp` only, [ACCESS.md](ACCESS.md));
* `recipes_export` always returns JSON (HTTP defaults to a zip);
* some routes have no tool ([Tools](#tools), "REST routes without a tool");
* login, logout and session revocation exist only over HTTP;
* when `SIMMER_PUBLIC_ORIGIN` is set, every request (`/mcp` included) must name this server in `Host`: the public origin's host or
  an `SIMMER_ALLOWED_HOSTS` entry, else `403 forbidden` (DNS-rebinding protection; requests without `Host` and loopback `/health`,
  `/ready` pass). An MCP client that connects by IP address or another name needs that name in `SIMMER_ALLOWED_HOSTS`.

**Callers.** Every commit the application makes carries `Recipe-Server-Caller`:

| transport | principal | `Created-by` trailer |
|---|---|---|
| web session | `user:<uid>` (lowercased) | `<uid>` |
| bearer token (`/mcp`) | `bearer` | none |
| sign-in token (`/mcp`, [OIDC](#sign-in-with-an-oidc-provider)) | `oidc:<sub>`, or `oidc:<name>` with `mcp.oidc.username_claim` | none |
| `simmer mcp-stdio` | `SIMMER_MCP_STDIO_ACTOR`, default `stdio:<unix user>` | none |
| CLI subcommands that write (`import-dir`) | `cli:<unix user>` | none |

Idempotency keys are bound to the caller: all MCP clients with the shared token are one caller (`bearer`), each person who signs in is their own, and each web user is their own, so a key used over MCP cannot be retried over the web API or the other way round (`422 idempotency_key_reused`).

**Commit messages and trailers.** Titles, tag, category and ingredient names, file names and other user text that appear in a
commit message are neutralised: control characters and Unicode line separators become spaces, and any line that looks like a Git
trailer (`Token: value` or `Token #value`) is prefixed with `> `, so user text cannot add or override a trailer. When the server
reads operation records back (replay, `operations_get`), it trusts a commit only if its committer is the server's own identity
(`SIMMER_GIT_AUTHOR_NAME <SIMMER_GIT_AUTHOR_EMAIL>`) and its last paragraph is a well-formed trailer block naming each application trailer
exactly once. Caveat: Git does not authenticate the committer field, so anyone with push access to the repository can still
write a commit that the server will accept as its own. The trust boundary is write access to the repository.

**Revisions.** Reads return `blob_sha`. Updates and deletes must send it back as the expected revision:

| | HTTP | MCP |
|---|---|---|
| update | body field `expected_revision`, or `If-Match: "<blob_sha>"` | `recipes_update.expected_revision` |
| delete | `?expected_revision=<blob_sha>`, or `If-Match` | `recipes_delete.expected_revision` |
| restore | body field `expected_revision`, or `If-Match` | `recipes_restore.expected_revision` |
| tag/category add/remove | optional: body `expected_revision` (add) / `?expected_revision=` (remove), or `If-Match` | optional `expected_revision` |

The revision is compared with the file in Git at the freshly fetched remote head (never with the index). Missing revision on an
update or delete: `428 revision_required` (unless the server runs with `SIMMER_REQUIRE_REVISION=false`, a temporary compatibility mode that
logs every such write). Tag/category assignment edits the current file in Git, so it needs no revision to be safe.

A recipe path that is a symbolic link (or any other non-regular entry) in the repository is never followed: update, delete and
tag/category assignment answer 400, and a create over such a path answers `409 conflict` with `reason: "already_exists"`.

**Structured updates** (`recipes_update` / `PUT` without `cook`) are applied to the file as it is in Git at the base revision, not
regenerated: front matter the request does not cover (other keys, comments, the recipe `id`) is kept; `title` is set;
`description` changes only when sent; `servings`, `prep_minutes`, `cook_minutes` and `source` are kept when omitted (remove one
with `metadata: {"<key>": null}`); `author` is kept when omitted by every client, including the web form (`"author": ""` removes
it), and setting `source` never overwrites an `author:` key; `tags` and `categories` are replaced by what is sent (omitted means none). The web form, which
always sends every field, uses the same path, where an empty field clears it. `recipes_preview` with `id` builds the text the same
way, so a preview shows what the save will write (from the indexed text; it can differ only if the file changed in Git since the
last index). An update with `cook` replaces the whole file.

**Replacing a recipe with a variation.** An update may carry `variation_instruction` (body field of `PUT /api/recipes/{id}`, argument of `recipes_update`): what the
user asked the model for when the new text is an AI variation of this recipe that replaces it (the web UI's "Use once", then
"Replace original…"). It changes only the commit subject, to `Replace recipe with a variation: {title} ({instruction})`,
which the [recipe history](#history-and-restore) shows. It is trimmed; empty or absent is an ordinary update
(`Update recipe: {title}`). The subject is cleaned and shortened to 150 characters like every commit subject, so a long
instruction is cut, never refused. Everything else is an ordinary update: op type `update`, the same revision check, the
same answer (`changed: false`, no commit) when the text is identical, and the instruction is part of the idempotency request (the same key with
another instruction is `422 idempotency_key_reused`). `POST /api/recipes` and `recipes_preview` do not take it.

**Keeping the weights.** In the same way an update may carry `converted_to_weights: true` when the new text is the
recipe with its amounts converted to weights (the web UI's "Keep these weights", which saves the
`cook_as_written` of a [weights](#weights) request without a target). It changes only the commit subject, to
`Convert recipe amounts to weights: {title}` (cleaned and shortened like every subject). `false` or absent is an
ordinary update and hashes exactly as before; `true` is part of the idempotency request. Sending it together with a
non-empty `variation_instruction` is `400`.

**Content that cannot be indexed.** A create or update whose text contains a NUL byte or is larger than
`SIMMER_INDEX_MAX_FILE_BYTES` is refused with `400 bad_request` before anything is committed ("... Nothing was saved").

**Idempotency.** Send a random key with every write you might retry: HTTP header `Idempotency-Key: <key>`, MCP argument
`idempotency_key` (1–128 characters of `A-Z a-z 0-9 . _ : -`). Without one the server generates an id. Either way the result
carries `operation_id`. A retry with the same key and the same request (operation, target, payload, expected revision) returns the
original result with `replayed: true` and makes no commit, even if the first response was lost and even after a database rebuild
(evidence: the commit's `Recipe-Server-Op-Id`/`-Caller`/`-Op-Type`/`-Request-Hash` trailers, searched for 90 days). The same key with
a different request, or from a different caller: `422 idempotency_key_reused`. One namespace for HTTP and MCP.

**Results** of single-recipe writes (`201` for an HTTP create, `200` otherwise, including replays):

```json
{ "operation_id": "…", "outcome": "saved_indexed | saved_index_pending", "indexed": true, "changed": true, "replayed": false,
  "commit": "<sha>", "path": "soup.cook", "id": "<uuid>", "revision": "<blob sha written; null after delete>", "recipe": { … },
  "indexable": true, "diagnostic": null, "warnings": [ { "code": "cookware_multiword", "message": "…", "line": 7, "column": 5 } ] }
```

`warnings` lists advisory findings about the text as saved, the same `RecipeWarning` objects as the preview's
([docs/RECIPE_WARNINGS.md](RECIPE_WARNINGS.md)); it is omitted when empty and never means the save failed.

`indexable: false` means the file **is saved** in Git, but the index could not read it (for example a database limit the server
could not check in advance). `diagnostic` (`{path, blob_sha, class, severity, message, ...}`, the same object as in
`repo_sync_status.diagnostics`) says why; reads show the last readable version marked `stale`, or nothing for a new recipe. Do not
retry the write: fix the content and save again with the new `revision`. The web editor shows this as "Saved, but the recipe cannot be
shown" with the diagnostic message.

`saved_index_pending` means saved in Git; the index catches up on the next sync/poll/write without another commit, and `recipe` is
`null` meanwhile. Do not write again; poll `GET /api/operations/{operation_id}` / `operations_get` if needed.

**Errors** (inside `{"error": {...}}`):

| status | `code` | extra fields | meaning |
|---|---|---|---|
| 400 | `bad_request` | | invalid input (including NUL bytes, oversized text, symlinked paths); nothing was saved |
| 409 | `conflict` | `reason` (`revision_mismatch`, `deleted`, `already_exists`, `remote_busy`), `path`, `expected_revision`, `current_revision`, `operation_id` | nothing was saved; reload (the current revision is given) and re-apply |
| 409 | `preview_expired` | Shopping lists: a commit of an add (`POST /api/shopping/lists/{list}/recipes`, `shopping_lists_add_recipes`) whose `preview_token` is older than 15 minutes (`reason: "expired"`) or whose preview no longer matches the list, the recipes or the staples (`reason: "changed"`). Carries `preview`, a fresh preview of the same request. Nothing was saved. A revision mismatch of a list or an item is a `conflict` with `id` and `revision`. |
| 428 | `revision_required` | | send `expected_revision` |
| 422 | `image_not_found` | A create or update references a picture (`image`, `images`, `source_images` or a `[- image: … -]` step token) that is neither in the repository nor uploaded (pending, `images_upload` / `POST /api/images`); `image` names the path. Nothing was saved. |
| 422 | `too_many_images` | A create or update would make the recipe reference more than `SIMMER_IMAGE_MAX_PER_RECIPE` (default 24) distinct pictures. Nothing was saved. |
| 422 | `idempotency_key_reused` | `operation_id` | use a new key for a new request |
| 502 | `outcome_unknown` | `operation_id`, `outcome: "unknown"`, `commit` | the push may have landed; resolve with the operation id, do not create again |
| 502 | `not_saved` | `operation_id`, `outcome: "not_saved"` | the remote was unreachable before the write, or refused it; safe to retry with the same key |

**Operation status** (`GET /api/operations/{id}`, `operations_get`): `{operation_id, status: "saved" | "not_saved" | "unknown",
outcome: "saved_indexed" | "saved_index_pending" | "not_saved" | "unknown", indexed, op_type, commit, committed_at, path, id, revision,
message}`. `not_saved` means the remote was checked and has no such commit (retrying with the same key is safe); `unknown` means the
remote could not be reached (the message names no remote and carries no Git error text; it gives an error id). Over HTTP the lookup
needs someone who may change recipes (any of the access groups `add`, `modify`, `remove`, `note`; by default a login, `401` otherwise). The id must be a valid idempotency key
(`400` otherwise). An operation the server's cache knows is answered from the database; any other id is checked against Git, one
such lookup at a time per repository: a second one meanwhile gets `429 busy` with `Retry-After` (retry after that many seconds).

### Weights

`POST /api/recipes/{id}/scale` and `recipes_scale` can show a recipe by weight (`src/density.rs`). Nothing is
saved. The request field `weights` is `off` (the default), `dry` or `all`; it combines with every target and both
modes, and a request with `weights` and no target converts the recipe as it is (factor 1). Conversion runs on the
scaled amounts, after the factors. `small_amounts: true` (only with `weights` dry or all, else 400) weighs small
amounts too; see [Small amounts](#small-amounts) below.

The recipe detail (`GET /api/recipes/{id}`, `recipes_get`, a version from the history) carries `weighable`: `true`
when at least one ingredient, as written, is not fixed, has an amount that can be read, and is either a mass in a
unit other than grams that comes to at least 1 g or a volume of at least one tablespoon that is not a reference to
another recipe: that is, when `weights: all` could show some amount differently. Neither the table nor the cache is
consulted, so an ingredient nothing is known about counts. It is worked out when the detail is read, not stored.
`weighable_small` is the same with `small_amounts: true`: a volume below one tablespoon (not a pinch or a dash) or
a mass below 1 g counts too. It is true whenever `weighable` is.

To keep the converted amounts, save the result's `cook_as_written` with an ordinary update and
`converted_to_weights: true` ([Keeping the weights](#writes-revisions-idempotency-outcomes)). A request with
`weights` and no target answers it: the recipe's file exactly as stored, with only the ingredients whose amount
the conversion changed rewritten in place (`@flour{2%cups}` becomes `@flour{250%g}(2 cups)`; the note keeps the
volume as the file wrote it, `0.5 cup`, and the note the ingredient had). Every other byte stays: the front
matter, `>>` lines, blank lines, notes, comments, step pictures and the other amounts. The server
parses the edited text before it answers and checks that only those ingredients changed; when that check fails,
or with a target, or with `weights` off, `cook_as_written` is `null`. Do not save `cook` for this: it is written
by the server's Cooklang writer, so other text comes back in that writer's form (the front matter is written
anew, so YAML comments and a flow list's brackets go and `>>` lines move into it; blank lines are normalised;
consecutive `>` lines become separate notes; block comments, and so step pictures, become line comments; `{}`
after a name is dropped), and every scalable amount is rewritten as scaling writes it (`0.5` becomes `1/2`,
`3.14159` becomes `3.14`). A whole-file save writes LF line ends, whatever the file had.

* **What is converted.** A volume (tsp, tbsp, cup, ml, l, fl oz, pint, quart) of an ingredient the server knows
  becomes grams: millilitres times its density, an estimate. In `dry` a liquid (water, milk, oils, juices, ...)
  stays a volume but is shown in ml (ml and litres stay as written); sticky syrups, honey and melted butter are
  weighed; in `all` it is weighed too. oz and lb become grams exactly (not
  estimates), and so does less than 1 kg written in kg.
* **Kilograms and litres.** From 1000 g a weight is shown in kg, and from 1000 ml a liquid kept as a volume in l,
  to two decimals without trailing zeros (`4 lb` is `1.81 kg`, `2500 g` worth of cups is `2.5 kg`); a range is in
  one unit, chosen by its smaller end. Below 1000 the amount is whole grams or millilitres. `scaled_unit` says which.
* **What is left as written**, with the reason in the row's `weight.reason`: counts and no unit (`count`: `2 eggs`,
  `3 cloves`), a unit the server does not know (`unknown_unit`: `1 can`), fixed `=` quantities (`fixed`),
  quantities without a number (`no_quantity`), a volume below one tablespoon after scaling or a mass below one gram
  (`small_amount`), amounts already in grams, or in kg from 1 kg (`grams`), liquids in `dry` (`liquid_kept`, shown in ml), ingredients
  nothing is known about (`unknown_ingredient`), ingredients the cache marks as not weighed (`not_weighed`), and
  names whose weight depends on the brand (`depends_on_brand`: plain "kosher salt"; Diamond Crystal weighs about
  60% of Morton). Such a row keeps its amount and gets `weight.by_brand`: `[{brand, quantity, unit}]`, the amount
  weighed in each brand with the rounding of an estimate ("Diamond Crystal", "5.6", "g"). It is never offered for a
  lookup; a name with the brand ("Morton kosher salt") converts as usual.
  A range converts at both ends; its lower end decides whether it is too small.
* **Rounding.** Estimates below 50 g to the gram, from 50 g to 5 g; ml of a liquid kept as a volume the same way;
  exact conversions to the gram.
* <a id="small-amounts"></a>**Small amounts** (`small_amounts: true`). Volumes below one tablespoon are weighed
  too, down to 1/16 tsp; a pinch or a dash never is (`small_amount`), and in `dry` a liquid below a tablespoon
  stays a spoon (`liquid_kept`, unchanged: no jug measures it). Masses below 1 g convert too. Grams below 10, estimates and exact
  conversions alike, are shown to two significant figures (`0.38` g for 1/16 tsp salt, `1.5`, `9.2`); from 10 g
  the rounding above applies. The densities are not more precise than that, so do not present more digits.
  `weights.small_amounts` echoes the request.
* **Each row** has `weight`: `{source, estimate, density, entry, reason, from_quantity, from_unit}`. `source` is
  `table` (the built-in table of about 220 ingredients), `cache` (an earlier lookup or an administrator's entry)
  or `exact`; `density` is the g/ml used; `entry` the table entry the name matched. A converted row's
  `scaled_quantity`/`scaled_unit` are the new amount and `from_quantity`/`from_unit` the scaled amount it
  replaced.
* **The whole result** has `weights`: `{mode, small_amounts, converted, estimated, unknown, lookup_count, looked_up, model,
  disclaimer}`. `unknown` names the ingredients left as written for want of a density, `lookup_count` how many of
  them a lookup could ask about, `disclaimer` (when any amount is an estimate) says that volume-to-weight figures
  are estimates.
* **The Cooklang text** (`cook`, `sections`, `steps`) carries the converted amounts. Where an estimate replaces a
  volume, the scaled volume goes into the ingredient's note so nothing is lost: `@flour{250%g}(2 cups)`, or
  `@flour{250%g}(2 cups, sifted)` when the note was `sifted`.
* **Names** are matched case-insensitively with simple plurals; preparation and quality words around a name
  ("sifted", "chopped", "melted", "packed", "organic", ...) are ignored, and the longest matching name wins. A word
  that changes the ingredient is never ignored: "almond flour" is not flour, "coconut milk" not milk, "brown sugar"
  not sugar, "peanut butter" not butter. Plain "kosher salt" and "sea salt" are not in the table (the brands differ
  by a factor of almost two); "Diamond Crystal kosher salt", "Morton kosher salt", "fine sea salt" and "flaky sea
  salt" are.

**Lookup.** `lookup: true` (with `dry` or `all`) asks the AI model, in one call for the recipe, about the
ingredients that neither the table nor the cache knows (at most 24 names of at most 60 characters). It needs what
`mode: "ai"` needs: the access group `ai` over the web API, and smart scaling available (`feature_off` with
`feature: "smart_scale"` when it is switched off; `unavailable` when no model is set up). It stores what it
learns (below), so over MCP in `read-only` mode it is refused with `mcp_read_only`. For each name the model
answers with one of `{"same_as": "<table key>"}`, `{"density": <g/ml>, "liquid": bool}` or `{"not_weighed":
true}`, never with grams. The server keeps a key only when it is in the table and a density only from 0.1 to 1.6
g/ml; anything else is dropped and that ingredient stays as written. Model text that is not usable JSON converts
nothing and is not an error; the endpoint unreachable, timing out or busy is an error as in smart scaling
(`503`, `502`, `429`). The names go into the prompt as JSON strings, with the instruction that they are data.

**The cache.** Every usable answer is stored per normalised name (table `user_state.density_cache`, migration
0016; SQLite `user_state_density_cache`, 0007) with the model's name, and used from then on for every reader,
with or without the `ai` group, as source `cache`. A lookup asks only about names that are in neither. The
built-in table always wins over the cache. The table is user state: an index rebuild keeps it. It is not part of
a backup ([BACKUP.md](BACKUP.md)): model answers come back with the next lookup, and an administrator's entries
can be listed with the endpoint below and set again.

| Endpoint (access group `admin`; not MCP tools) | Answer |
|---|---|
| `GET /api/admin/densities` | `{entries: [{name, verdict, density, same_as, liquid, source, model, updated_at}], table: [{key, density, g_per_cup, liquid, aliases}]}`: the cache (`verdict` is `density`, `same_as` or `not_weighed`; `source` is `ai` or `admin`) and the built-in table |
| `PUT /api/admin/densities/{name}` | Body exactly one of `{"same_as": "<table key>"}`, `{"density": 0.1 to 1.6, "liquid": bool}`, `{"not_weighed": true}`, checked like a model's answer (else `400`). Replaces the name's entry (source `admin`). `400` for a name the built-in table knows, since that entry would never be used. Answer `{created, entry}` |
| `DELETE /api/admin/densities/{name}` | Removes the entry (`404` when there is none); the next lookup may ask the model again. Answer `{deleted}` |

### Multi-file operations

Imports (`recipes_import`, `POST /api/import/dir`, multipart upload), tag/category create/rename/merge/delete
(`labels_*`), ingredient rename/merge, removing several recipes (`recipes_delete_many`, `POST /api/remove`),
`POST /api/taxonomy/export` and `tag_groups_set` share one contract (code: `src/service/bulk.rs`). Over MCP the
server instructions state it once and each such tool says "Multi-file operation (preview first)":

1. **Preview**: send `"preview": true` (query parameter `?preview=true` for `DELETE` and the multipart upload). Nothing is
   written. The response is `{preview: true, op_type, commit, preview_token, targets: [{path, id, revision, action,
   occurrences, summary}], changed_recipes, definitions_changed, files?, detail?}`. `action` is `modify`, `create`
   (a file an import creates; `revision` is then `null`), `remove` (a file `recipes_delete_many` removes) or `definitions`
   (the definitions file). `files` is the
   per-file report an import would give; `detail` carries operation-specific data (for the taxonomy export, the
   definitions that would be written; for `tag_groups_set`, `tag_groups`, the list that would be written).
2. **Execute**: send the same parameters with `"preview_token": "<token>"` (and an `Idempotency-Key` header, or
   `idempotency_key` in MCP). The operation is recomputed against the current head and applied only if the set of affected
   files and their revisions is exactly the previewed one. One commit per operation, with the usual trailers and a real
   `Recipe-Server-Request-Hash`; all files or none.
3. Operations that only touch the definitions file (creating a label with no recipes, the taxonomy export,
   `tag_groups_set`) may send
   `expected_revision` (the `definitions.revision` from `GET /api/tags`; 40 zeros when the file does not exist) instead of a token.
4. With `SIMMER_REQUIRE_REVISION=true`, executing without a token (or `expected_revision`) is `428 revision_required`; with it off the
   operation is applied to the latest state and a warning is logged. In-process callers (CLI) use the latest state.

Errors: `409 conflict` with `reason: "target_set_changed"` and `changed`, `appeared`, `disappeared` (arrays of objects: `changed` items carry `path`, `id`, `expected_revision`, `current_revision`; `appeared` items `path`, `id`, `revision`, `summary`; `disappeared` items `path`, `id`, `expected_revision`), `preview_commit`,
`current_commit` (preview again); `reason: "preview_stale"` when the token's commit is no longer in history; `reason: "remote_busy"`
after three rejected pushes (each rejection rebuilds the operation on the new head and re-checks the set); `reason:
"taxonomy_migration_required"` while definitions exist only in the database (run `export-taxonomy`, see TAXONOMY.md);
`reason: "definitions_invalid"` when `recipe-taxonomy.json` does not parse. `400` when the token does not belong to these
parameters, `422 idempotency_key_reused` for a key with different parameters, `404` when nothing matches the source names.

Reports. Label and ingredient operations return `EditReport {op_type, changed, changed_recipes, paths, changes: [{path,
occurrences, summary}], definitions_changed, commit, operation_id, outcome, replayed, indexed}`. `tag_groups_set`
returns `{groups: [{name, tags}], edit: EditReport}`. `POST /api/taxonomy/export`
returns `{exported: [{kind, name, recipes, defined}], edit: EditReport, comparison: {identical, compared, missing,
added, message}}`. Imports return `ImportReport {created, updated (always 0), unchanged, duplicates, conflicts, errors,
files: [{name, path, status, id, error}], commit, operation_id, outcome, changed, replayed, indexed}`, where each file's
`status` is `created`, `unchanged`, `duplicate`, `conflict` (the path exists with
other content; imports never overwrite; or the file's `id` is already used by another recipe), `error` or `skipped`. An import
is a create through the application: a file without an `id` gets a new random UUID v4 in its front matter (drawn at
execution, so the preview shows `id: null` for it and the executed report shows the id; a replay reports the committed id); a
file with an unused `id` keeps it. Re-importing a file that is already in the repository with the server's `id` added is
`unchanged`. Whole-text updates (`recipes_update` with `cook`, `PUT /api/recipes/{id}`) keep the recipe's `id`: omitted, it
is written back; the same id is accepted; a different id is refused (400) with an explanation. A replay with the same key returns the same report with
`replayed: true`, also after the operations table is truncated (rebuilt from the commit trailers). An operation that changes
nothing makes no commit and returns `changed: false`; replaying its key re-runs the check: still nothing to do returns the same
no-change report, while files that have since appeared in the target set give `409 target_set_changed`.

### Removing several recipes

`POST /api/remove` (access group `remove`) and the MCP tool `recipes_delete_many` remove recipes in one commit, with the
[multi-file contract](#multi-file-operations) above. The body is `{"recipes": ["<id, slug or path>", ...]}` plus
`preview` / `preview_token` (`expected_revision` is a `400` here, as for every operation that changes recipe files). The references are trimmed, sorted and deduplicated,
so their order does not matter for the token; an empty list is `400`.

- **What goes.** Every recipe a reference names (its `.cook` file), and, in the same commit, the picture files (and their
  thumbnails) that one of these recipes uses and no recipe that stays mentions; the rule is the one a single delete or
  edit follows ([docs/IMAGES.md](IMAGES.md)). A picture a remaining recipe still uses stays. When the check of the other
  recipes cannot be made, the pictures stay and `pictures_kept_reason` says why.
- **Preview.** `targets` lists the recipe files and the picture files (`action: "remove"`, `revision`: the file's blob);
  `changed_recipes` counts the recipes. `detail` is `{recipes: [{reference, status, path, id, title, error}], pictures:
  [path], warnings: [{kind, path, title, target_path, target_title}], pictures_kept_reason}`. `status` is `remove`, or
  `error` for a reference that names no recipe (`error` says so; it is never skipped silently, and it does not block the
  others). A warning names a recipe that stays and points at one that goes: `kind: "reference"` (it uses it as an
  ingredient, `@./other{}`) or `"variation"` (its `adapted_from` names it). Warnings do not block.
- **Execute.** The same body with the `preview_token` and an `Idempotency-Key`. A recipe edited or removed since the
  preview, or a picture that a recipe has started (or stopped) using, changes the set: `409 target_set_changed`. The
  commit's subject is "Remove recipes", its body lists every file, and it carries the usual trailers.
- **Report.** `RemoveReport {op_type: "recipes_remove", removed, recipes, pictures, warnings, pictures_kept_reason,
  commit, operation_id, outcome, changed, replayed, indexed}`. References that name nothing alone make no commit
  (`changed: false`). A replay answers the same report (`replayed: true`), also after the operations table is truncated.
  The operation type stays `recipes_remove` (it is written into commit trailers) although the tool is now
  `recipes_delete_many`.

### Recipe id operations

[ARCHITECTURE.md](ARCHITECTURE.md#storage-model) says what a recipe id is, and
[OPERATIONS.md section 16](OPERATIONS.md#16-giving-existing-recipes-persistent-ids) how to give ids to a repository of
existing files.

These are administration and have no MCP tool; use the HTTP routes or the CLI.

| Operation | HTTP | Effect |
|---|---|---|
| Normalise one recipe | `POST /api/recipes/{id}/normalize-id` | Writes the recipe's current path-derived id into its front matter (a random id if another recipe already holds that id). A recipe that already has an `id` is left unchanged. |
| Repair a duplicate | `POST /api/recipes/{id}/new-id` | Gives the file a new random id. Address it by path when its id is shared (URL-encode `/` as `%2F`). |
| Migrate every recipe | `POST /api/admin/assign-ids` (an administrator's session) | Normalises every recipe without an id in one commit; `{"dry_run": true}` writes nothing. CLI: `simmer assign-ids`. |

Bodies are optional: `{expected_revision, convert_meta_lines}` (single recipe; `If-Match` also works) or `{dry_run,
convert_meta_lines}` (migration), plus an `Idempotency-Key` header. A file whose metadata is only in `>>` lines is skipped
(migration) or refused with `400` (single recipe) unless `convert_meta_lines` is true, because holding an id means moving
those lines into YAML front matter. All three return `IdAssignReport {dry_run, operation_id, outcome, commit, replayed,
assigned, random, already_persistent, skipped, files: [{path, current_id, current_id_source, new_id, action, reason,
converted_meta_lines?, revision?}]}`; `action` is `assign_path_id`, `assign_random_id`, `already_persistent` or `skip`. A
replay returns `replayed: true` with an empty `files` list.

The id key is reserved: a whole-text update may repeat the recipe's own `id` or omit it (it is written back), but a different
`id` is refused with `400`; a structured update never changes it. A write addressed by an id that several files carry is
`409 conflict` with `reason: "id_conflict"` and `paths`.

### History and restore

Every save is a Git commit, so a recipe's earlier versions are the commits that changed its file.

| Operation | HTTP | MCP | Access group |
|---|---|---|---|
| List the versions | `GET /api/recipes/{id}/history?limit=&before=` | `recipes_history` | `read` |
| One version | `GET /api/recipes/{id}/history/{commit}` | `recipes_history_get` | `read` |
| What that version changed | `GET /api/recipes/{id}/history/{commit}?diff=true` | `recipes_history_get` with `diff: true` | `read` |
| Restore a version | `POST /api/recipes/{id}/restore` | `recipes_restore` | `modify` |

**The list** is `{recipe: {path, id, slug, title}, versions: [{commit, time, subject, created_by, op_type, revision, path}],
has_more}`, newest first, read from Git at the commit the index was built from (`git log --follow`, so versions from before a rename
are listed with their old `path`). `subject` is the commit's first line; `created_by` and `op_type` come from the application's
trailer block (`Created-by`, `Recipe-Server-Op-Type`) and are `null` for commits made elsewhere. `limit` defaults to 50, at most
200; for the next page pass the last `commit` as `before`. A commit that deleted the file is not listed.

**One version** answers in the shape of `GET /api/recipes/{id}`, parsed from the file at that commit: `cook_source` is the text then,
`blob_sha` and `revision` its blob sha, `path` and `slug` the version's; `id` is the recipe's current id. It adds
`version: {commit, time, subject, created_by, op_type}`. Pictures carry `available`: `false` when the picture is no longer in the
repository, so its url answers 404 (restore brings it back). With `?diff=true` the answer is `{commit, path, old_path, diff}`
instead: the unified diff of the recipe file from the version before that commit (`old_path` set when the commit renamed it).

**The `commit`** is full or abbreviated hex (at least 4 characters). It must be in the history of the indexed commit and must have
changed this recipe's file; anything else (another branch, a commit that did not touch the file, a ref name such as `HEAD`) is
`404 not_found`.

**Restore** takes `{commit, expected_revision, drop_missing_pictures}` (`If-Match` and `Idempotency-Key` work as for an update). It
never rewinds Git: it writes the old text as a new commit (`Restore recipe: <title> (version from <date>)`, op type `restore`) on
top of the current file, so the restore is itself a version and can be undone by restoring the one before it. The revision is
required as for an update (`428 revision_required` without one, unless `SIMMER_REQUIRE_REVISION=false`; `409 conflict` /
`revision_mismatch` when the file has moved on). The recipe keeps its current `id` and path: the restored text gets the current id (or none, if
the recipe has none now). Pictures the old version references that have since been removed are copied back from that version's
commit, with their thumbnails, in the same commit. A picture found neither in the repository nor in that commit gives
`422 missing_pictures` with `pictures` (the paths), nothing saved; send `drop_missing_pictures: true` to restore the text without
those references (the main picture, gallery entries, original pictures and step pictures). The result is the update result plus `unchanged` (the old
text equals the current file: no commit, `changed: false`), `restored_from` (the full commit sha), `restored_pictures` and
`dropped_pictures` (both empty on a replay).

### Recently deleted recipes

An administrator can list the recipes that were deleted and bring one back. Nothing about it is stored: the list is read from
Git's history, so deletions made by hand, on the git server or by one commit that removed several files are listed too.

| Operation | HTTP | MCP | Access group |
|---|---|---|---|
| List them | `GET /api/admin/deleted?limit=&before=` | `recipes_deleted` | `admin` |
| One of them | `GET /api/admin/deleted/preview?commit=&path=` | `recipes_deleted` with `commit` and `path` | `admin` |
| Restore one | `POST /api/admin/deleted/restore` | `recipes_undelete` | `admin` |

**The list** is `{recipes: [{title, path, id, deleted_at, deleted_by, op_type, commit, subject, tags, picture_count, cursor}],
has_more, next_before}`, newest deletion first, read from Git at the indexed commit (`git log -M --diff-filter=D`). An entry is one
`.cook` file one commit deleted, named by `commit` and `path`; one commit that deleted several files gives one entry each, one
after the other. `title`, `tags`, `id` (the persistent id, `null` when the file had none) and `picture_count` come from the deleted
file itself; `deleted_by` and `op_type` from the commit's trailers (`null` for commits made elsewhere), `subject` is its first line.
Left out:

- a file that was moved or renamed (Git sees a rename, not a deletion);
- an entry without a persistent id whose path holds a recipe again at the indexed commit (a recipe with an id whose file name
  another recipe has taken since stays listed; restoring it needs `new_path`);
- an entry whose persistent id a recipe at the indexed commit carries (moved by hand as a delete plus an add, or restored at
  another path);
- older deletions of the same recipe (the same persistent id, or the same path for a file without one): only the newest counts.

`limit` defaults to 50, at most 200. For the next page pass `next_before` (`<commit>:<path>`, the `cursor` of the last entry) as
`before`; a bare full commit sha continues after every deletion of that commit. A `before` that is not in the list is `404`, one
that is not of this form `400`. The log is read only as far as the page needs, and the list is kept in memory for the indexed
commit, so asking again while nothing changed runs no git command.

Not listed, by design: a deletion made only inside a merge's conflict resolution (Git shows a merge without changes), and
anything removed by rewriting history. Entries never expire: "recent" means the first page.

**One deleted recipe** (`commit` full or abbreviated hex, and `path`) answers in the shape of [one version](#history-and-restore),
parsed from the file in the deleting commit's first parent: `cook_source` is its text, `blob_sha` and `revision` its blob sha.
`id` is its persistent id or else the id derived from its path (`id_source`), `id_status` is `deleted`, `created_at` and
`updated_at` are the time of that parent commit. It adds `deleted` (the list entry, also when it would not be listed any more).
Pictures carry `available`. The commit must be in the history of the indexed commit and must have deleted that `.cook` file
compared with its first parent; anything else is `404 not_found`.

**Restore** takes `{commit, path, new_path?, drop_missing_pictures?}` and an `Idempotency-Key`. It never reverts or resets: it
writes the file as it was before the deletion as a new commit (`Restore deleted recipe: <title>`, op type `undelete`) through the
normal write flow. It checks, at the freshly fetched head, that the commit is an ancestor of the head and deleted that `.cook` file
(else `404`), and that the path is free: when it holds a file the answer is `409 conflict` with `reason: "path_taken"`; send
`new_path` (a repository path ending in `.cook`, checked as a create checks paths; `400` otherwise) to restore it under another
name. The recipe keeps its old persistent id unless a recipe at the head carries it; then it gets a new random id, as does a file
that had no usable id (as a new recipe would). Pictures follow restore: those the text references that are not at the head are
copied back from the commit before the deletion, with their thumbnails, in the same commit; a picture found nowhere is
`422 missing_pictures` unless `drop_missing_pictures: true`. The result is the create result (`path` is where the recipe is now,
`id` its id) plus `restored_from` (the deleting commit, full sha), `deleted_path`, `id_kept` (`null` on a replay),
`restored_pictures` and `dropped_pictures` (both empty on a replay).

### Search

`q` on `GET /api/recipes`, `GET /api/facets` and `recipes_search` searches the full-text index:
the title, description, ingredient names, tags, categories, steps and cookware. Both databases read the same syntax:

* **Limits.** At most 256 characters, 32 terms (words and quoted phrases, negated ones included; a repeated term
  counts once) and 8 alternatives joined with `or`. A longer search is refused with a 400 `bad_request` that names
  the limit; it is never cut short.
* **Words.** Every word must match, without regard to case. A word that is a word of the collection matches as a
  whole word: `pie` finds "pie" and "pies", not "piece" or "pierce"; `egg` does not find "eggplant". A word that is
  not one matches as the start of a word: `tom` finds "tomato", `garl pas` finds "Garlic Pasta". Words are stemmed in
  English first, so `boiling` finds "boil" and "boiled", and `tomatoes` finds "tomato". A word counts as a word of the
  collection when some recipe has it, or its plural or singular formed with -s or -es (`pies` is a whole word when
  the recipes only say "pie", and `pie` when they only say "pies"). Words of one or two letters always match as the
  start of a word. English stop words ("the", "with", "and", ..) are left out; a search of stop words only finds
  nothing.
* **`word*`** matches every word that starts with it, also when the word itself is one of the collection: `pie*`
  finds "pie", "pies", "piece" and "pierce". (Until this release every word matched that way.)
* **Not the middle of a word.** `berry` does not find "strawberry" and `cake` does not find "cheesecake". (Until
  this release a search also matched any part of the title, description, an ingredient or a tag.)
* **`"quoted phrases"`** match exactly: those whole words, in that order (`"olive oil"`).
* **`-word`** leaves out recipes with the word, by the same rule: `-nut` leaves out "nut" and "nuts" when the
  collection has the word, and every word starting with "nut" when it does not; `-nut*` always also leaves out
  "nutmeg"; `-"nut"` leaves out only the whole word.
* **`or`** between alternatives: `soup or stew`. It binds weaker than the implied "and".
* Punctuation splits words: `gluten-free` is the words "gluten" and "free" next to each other. Accents count:
  `creme` does not find "crème".
* Results are ordered by how well they match (a match in the title counts most), then by title.

**Partly typed words.** Results do not vanish while a word is being typed. The index holds word stems ("roasting" is
indexed as "roast"), so a typed word of three letters or more that is matched as the start of a word (it is not a word
of the collection, or it is written `word*`) is matched in two ways: as the start of a stem, as above, and as any whole
word of the indexed recipes that starts with it. `roa`, `roast`, `roasti`, `roastin` and `roasting` all
find "roasting"; `bakin` finds "baking" and `runni` "running", and `-roasti` leaves those recipes out. This is the same
on both databases (which stem slightly differently, SQLite with Porter and PostgreSQL with Snowball): every start of a
word from its third letter finds the recipe on both, except a start that is itself a word of the collection (typing
"pieces", `pie` finds only "pie" and "pies" until the next letter; `pie*` finds all of them). When no word of the collection starts with what was typed, the
ending it has started is finished instead (`roasti` to "roasting", `runn` to "running", `generousl` to "generously") and
matched as a whole word, so `roasti` also finds a collection that only says "roasted". The endings are -ing, -ings,
-ed, -er, -ers, -es, -ies and -ly. What still does not match:

* the middle or end of a word (`berry`, `cake`, `oasting`), and a misspelt fragment;
* a fragment in quotes (`"roasti"` is the exact word "roasti", which no recipe has) or joined to another word by
  punctuation (`slow-roasti` is completed only as far as the stems go, as before);
* a fragment that starts more than 40 words of the collection is completed to the 40 shortest only (it still matches
  as the start of a stem); a fragment of one or two letters, and a word longer than 64 letters, are matched as the
  start of a stem only.

The list of whole words is kept with the index: a saved recipe adds its words at once, and a full reindex rebuilds the
list from the recipes there are. Deleting a recipe does not take its words off the list, so a word that no recipe has
any more still matches as a whole word (and finds nothing) until the next full reindex. A completed fragment can rank
its results a little differently from before.

### Taxonomy

Tags and categories that exist without recipes live in the definitions file, `recipe-taxonomy.json`
([TAXONOMY.md](TAXONOMY.md)). `GET /api/tags`, `GET /api/categories` and `labels_list` (`kind: tag` or `category`) return
`{items: [{name, kind, recipes, defined, group}], groups: [{name, tags}], definitions: {path, revision, exists, valid,
stale, error, source}, diagnostics: [...]}`. `definitions.revision` is the definitions file's revision (40 zeros while it does not exist); send it as
`expected_revision` to create an empty tag or category without a preview. `source` is `legacy` until database-only
definitions from the original version have been exported (`POST /api/taxonomy/export`, `simmer export-taxonomy`), then `file`.

**Tag groups.** A tag can be a member of one named group ([TAXONOMY.md](TAXONOMY.md#tag-groups)); the web UI shows one
filter menu per group. `items[].group` is the name of the tag's group, `null` when it has none. `groups` lists the
groups in the definitions file's order, each with its member tags in file order (display names; a member that no recipe
uses and nobody defined is listed here but not in `items`). For categories `group` is always `null` and `groups` is
empty.

`PUT /api/tag-groups` / `tag_groups_set` replaces the whole list: body `{"groups": [{"name": "Cuisine", "tags":
["american", "italian"]}, ...], "expected_revision": "<definitions.revision>"}`. Groups left out are removed and `[]`
removes them all; tags, categories and recipes are not touched. It follows the [multi-file contract](#multi-file-operations)
for operations that only touch the definitions file: `expected_revision` or preview and `preview_token`,
`Idempotency-Key`, one commit with the usual trailers (`Recipe-Server-Op-Type: tag_groups_set`), `409
revision_mismatch`, `taxonomy_migration_required` and `definitions_invalid` as for creating a tag, and the same
authorization (the access group `modify` on the web API, the token over MCP). A list that breaks the file's rules (a name the naming rule refuses, a group name
twice, a tag in two groups or twice in one, all without regard to case) is `400`. The same list again changes nothing
(`edit.changed: false`, no commit). Renaming, merging and deleting a tag keep the groups correct in the same commit.

**Filtering by several tags.** `GET /api/recipes` and `recipes_search` take `tags`, a comma-separated list (names
cannot contain commas): only recipes that carry **all** of them, compared without regard to case; entries are trimmed
and empty ones ignored. The single `tag` still works and is one more tag the recipes must carry.

**Facet counts.** `GET /api/facets` (no MCP tool) takes the recipe list's filters (`q`, `tag`, `tags`,
`category`, `ingredient`; `limit` and `offset` are ignored) and answer in one call, however many recipes there are:

```json
{ "total": 7,
  "categories": [{"name": "Dinner", "recipes": 4}, {"name": "Lunch", "recipes": 0}],
  "groups": [{"name": "Cuisine", "tags": [{"name": "american", "recipes": 2}, {"name": "italian", "recipes": 3}]}],
  "other": [{"name": "make-ahead", "recipes": 3}] }
```

`total` is the recipe list's `total` for the same filters. Each menu allows one choice, so its counts say how many
recipes choosing that option **instead** would give: `categories` (every category, by name) is counted with all the
filters except `category`; each group's `tags` (every member, in file order, by display name) are counted with all
the filters except the selected tags that belong to that same group. `other` (every tag that is in no group, by name;
every tag when there are no groups) is one more menu, counted with all the filters except the selected tags that are in
no group. A name is matched as the recipe list's filters match it: without regard to case, and otherwise as written
(`make-ahead` is not `make ahead`). An option with `recipes: 0` leads to an empty list.

### Health, readiness, sync status and diagnostics

| Endpoint | Answer |
|---|---|
| `GET /health` | Liveness: `200 {"status": "ok", "version", "commit"}` whenever the process runs. It does not check the database. Not an MCP tool: over MCP any answer of `server_version` shows the same. |
| `GET /ready` | Readiness: `200` when the database answers, the clone has a HEAD and an index has been built at least once, otherwise `503`. Body: `{ready, version, commit, checks: {database: {ok}, clone: {ok, head, remote_head}, index: {ok, indexed_head, caught_up, format_version, stored_format_version}}}`. An index that lags the remote (`caught_up: false`) does not make the server unready. Not an MCP tool. |
| `GET /api/version`, `server_version` | `{name, version, commit, commit_short, dirty, build_time, repo, branch, recipes_dir}` |
| `GET /api/sync/status`, `repo_sync_status` | `{repo, branch, indexed_head, local_head, remote_head, remote_head_known, in_sync, indexing_pending, index_format_version, stored_index_format_version, recipes, stale_recipes, diagnostics, identity_diagnostics, poll_interval_secs, last_successful_sync_at, last_indexed_at, last_sync_at, last_sync_ok, last_sync_error, last_sync_trigger, last_sync_report}`. It never waits for the repository lock. |
| `GET /api/ai/status?task=` | The wait estimate of one AI task, for the web UI's waiting states; not an MCP tool. `task` is `draft_text` (drafts from text, pages, videos), `draft_picture`, `ask`, `scale`, `weights` (the density lookup of weight conversion) or `picture_gen`; another value is `400 bad_request`. Answer: `{task, model, state, busy, samples, typical_secs, upper_secs, idle_cold_secs}`. `state` is `cold` when no call to the model succeeded in the last `ai.idle_cold_secs` seconds, else `warm`, and `unknown` with no model, no endpoint or no successful call yet. `typical_secs` and `upper_secs` are the median and 90th percentile of the last 50 successful calls of that task and model that started in the same state (all of them when fewer than three match), `null` with fewer than three calls. `busy`: the AI (or picture) slot is taken. Kept in memory only. |
| `POST /api/sync`, `repo_sync` | `{full, old_head, new_head, added, updated, deleted, unchanged, failed, full_reason, errors}`. `full: true` needs the administrator role on the web, and over MCP the shared access token or stdio (a personal sign-in gets `forbidden`); one full sync at a time, a second one while it runs is `409 conflict`. |

Index diagnostics (`diagnostics`, and `diagnostic` on a stale recipe or a write result) are `{path, blob_sha, commit_sha,
file_commit, class, severity, message, recorded_at, has_stale_row}`, with `class` one of `rejected_path`,
`not_regular_file`, `too_large`, `invalid_utf8`, `nul_byte`, `parse`, `database`, `search_truncated`, and `severity`
`error` (not indexed; an older version may be served with `stale: true`) or `warning` (indexed with a caveat). Identity
diagnostics (`identity_diagnostics`) are `{path, class, severity, recipe_id, paths, winner, message, commit_sha}` with
`class` one of `id_conflict` (error), `id_shadowed` (warning), `id_invalid` (warning), `moved_unnormalised` (info).
Every recipe summary also carries `id_source` (`persistent` or `path`), `id_status` (`unique`, `winner`, `loser`,
`ambiguous`, `shadowed`) and, for duplicates, `id_conflict_paths`. A summary of a recipe with ingredients has
`ingredient_names`: the names of its first six ingredients, each once, in the order the recipe uses them (the web UI
shows them on a card without a description).

## Shopping lists

When shopping lists are switched on (`[shopping] enabled`), 22 tools keep the household's lists,
staples and aisles: thin wrappers over the same service as the shopping pages
([SHOPPING_LISTS.md](SHOPPING_LISTS.md), section 7). They answer the objects of the web API
([SHOPPING_API.md](SHOPPING_API.md)) and its error codes. Lists live in the database, not in Git:
no tool here commits.

| Tool | Read-only | Main arguments; what it does | Route |
|---|---|---|---|
| `shopping_lists_list` | yes | `archived`; the lists with counts and destination, and `default_id` | `GET /api/shopping/lists` |
| `shopping_lists_get` | yes | `list`; the whole list (`ListDetail`): aisles, items, recipes, skipped staples | `GET /api/shopping/lists/{list}` |
| `shopping_lists_text` | yes | `list`; `{text}`, the open lines by aisle | `GET .../{list}/text` |
| `shopping_lists_create` | no | `name` | `POST /api/shopping/lists` |
| `shopping_lists_update` | no | `list` (required), any of `name`, `is_default: true`, `archived` (true or false), `expected_revision`; rename, make default, archive, bring back | `PATCH .../{list}` (not `store_id`) |
| `shopping_lists_delete` | no | `list` (required) | `DELETE .../{list}` |
| `shopping_lists_preview_add` | yes | `list`, `recipes` or `plan` (`from`, `to`, `restore`, `shelf`: build from the meal plan; `shelf: true` also builds the meals planned without a day; meals ticked as cooked are left out), `skip_staples`; writes nothing | `POST .../{list}/preview` |
| `shopping_lists_add_recipes` | no | the preview's request plus `preview_token`, `learned`, `answers`, `exclude`, `include` | `POST .../{list}/recipes` |
| `shopping_lists_rescale_recipe` | no | `list`, `list_recipe`, `servings` or `factor`, `expected_revision` | `PATCH .../{list}/recipes/{list_recipe}` |
| `shopping_lists_remove_recipe` | no | `list`, `list_recipe`, `expected_revision` | `DELETE .../{list}/recipes/{list_recipe}` |
| `shopping_lists_refresh_recipe` | no | `list`, `list_recipe`, `expected_revision` | `POST .../{list}/recipes/{list_recipe}/refresh` |
| `shopping_lists_add_items` | no | `list`, `lines` or `text` | `POST .../{list}/items` |
| `shopping_lists_check` | no | `list`, `items: [{id, checked}]` or `names` with `checked` | `POST .../{list}/check` |
| `shopping_lists_update_item` | no | `item`, any of `name`, `amount`, `note`, `aisle_id`, `reset_override`; `expected_revision` | `PATCH /api/shopping/items/{item}` |
| `shopping_lists_answer_item` | no | `item`, `use`, `text`, `expected_revision` | `POST .../items/{item}/answer` |
| `shopping_lists_delete_item` | no | `item` | `DELETE .../items/{item}` |
| `shopping_lists_restore_item` | no | `item` | `POST .../items/{item}/restore` |
| `shopping_lists_clear_checked` | no | `list`; deletes the ticked lines | `POST .../{list}/clear-checked` |
| `staples_list` | yes | the staples, the suggestions and `skip_staples` | `GET /api/shopping/staples` |
| `staples_update` | no | `action` (an enum): `set` (`name`, `synonyms`, `running_low`), `remove` (`name`), `dismiss` (`name`) or `skip_staples` (`skip_staples`) | `PUT` and `DELETE /api/shopping/staples/{name}`, `POST .../staples/dismiss`, `PUT /api/shopping/settings` |
| `aisles_list` | yes | stores, aisles, and `foods` (the foods with a learned aisle) | `GET /api/shopping/aisles`, `GET /api/shopping/foods` |
| `aisles_update` | no | `aisles` (and `store_id`, which may be left out while there is one store): a store's aisles in order; or `food` with `aisle`: a food's aisle | `PUT /api/shopping/aisles`, `PUT /api/shopping/foods/{name}/aisle` |

Every write tool takes an optional `idempotency_key`. `shopping_lists_update` needs at least one
of `name`, `is_default` and `archived` (else `bad_request`); several may go in one call, such as
`{"archived": false, "is_default": true}` to bring a list back as the default. `is_default: false`
is refused: make another list the default instead. The default list cannot be archived.

**Descriptions and annotations.** A tool's description says what the tool is for, when to use it
rather than a neighbour, what to tell or ask the person, and the result fields the assistant
passes on to another tool; the parameters' own descriptions carry the details of each argument.
The writes that only add or change (`shopping_lists_create`, `_update`, `_add_recipes`,
`_add_items`, `_check`, `_restore_item`, `_refresh_recipe`, `_rescale_recipe`, `_answer_item`)
are marked `destructiveHint: false`; `shopping_lists_delete`, `_remove_recipe`, `_delete_item` and
`_clear_checked` are marked `destructiveHint: true`; `shopping_lists_update_item`,
`staples_update` and `aisles_update` carry no mark, which the MCP specification reads as
destructive.

**Which list.** `list` is an id, the list's exact name (case ignored, runs of spaces read as
one; archived lists count) or `default`; left out, the default list. A name that matches no list is
`not_found`, and the message names the lists; a name two lists share is `bad_request`, and the
message names both with their ids. A name is never matched in part. `shopping_lists_update` and
`shopping_lists_delete` need `list`: they never act on the default list unless it is named. The item tools take the item's `id` (from `shopping_lists_get`); when
they are given `list` as well, an item of another list is `not_found`. The recipe tools take
`list_recipe`, the id of the recipe's entry on the list (`recipes[].id`), not the recipe's own id.

**Adding recipes: preview, then commit.** An assistant cannot see the add dialog, so it gets the
same information as data before anything is written:

1. `shopping_lists_preview_add` with the recipes and their servings. It writes nothing. It answers
   what each line does (`effect`: new, merge, extra, removed, unchanged; `selected`), the staples it
   would skip, the `questions` (merges the rules will not make on their own) and `learned` (what the
   AI model proposed, if it was asked).
2. Tell the person what will be merged, skipped and asked, and ask the questions.
3. `shopping_lists_add_recipes` with the same request, the `preview_token`, `learned` unchanged and
   the choices: `answers` by question id, each `{"use": "suggestion"}`, `{"use": "apart"}` or
   `{"use": "text", "text": "4 onions"}`; `exclude` and `include` (line ids of the preview). A
   question left unanswered keeps the amounts apart and stays on the line, where
   `shopping_lists_answer_item` answers it later.

A token is good for 15 minutes. A tick or a line of another food does not spoil it; a change to a
line the preview touches, to one of the recipes or to the staples does. Then the commit answers
`preview_expired` with `preview`, a fresh preview of the same request: show what changed, and commit
that one.

An example exchange (shortened):

```json
→ shopping_lists_preview_add {"list": "Groceries", "recipes": [{"recipe": "onion-stew", "servings": 4}]}
← {"preview_token": "sp1.…", "learned": {"aisles": [], "conversions": []},
   "recipes": [{"title": "Onion stew", "servings": 4, "lines": [
     {"id": "r0-l0", "name": "onion", "effect": "merge", "before_text": "2 onions",
      "after_text": "2 + 2 cups onions (chopped)", "question_id": "q1", "selected": true}, …]}],
   "questions": [{"id": "q1", "name": "onion", "amounts": ["2", "2 cups"], "suggestion": null}],
   "skipped_staples": [{"line_id": "r0-l1", "name": "olive oil", "amount_text": "4 tbsp"}]}
   (the assistant asks: "You have 2 onions on the list and the stew needs 2 cups chopped. How many should it say?")
→ shopping_lists_add_recipes {"list": "Groceries", "recipes": [{"recipe": "onion-stew", "servings": 4}],
   "preview_token": "sp1.…", "learned": {"aisles": [], "conversions": []},
   "answers": {"q1": {"use": "text", "text": "5 onions"}}}
← {"detail": {…}, "added": ["…"], "raised": [], "skipped": [], "change": 418}
```

**Ticking by name.** `shopping_lists_check` with `names` applies only the names that match exactly
one line (by food, or by the line's exact text) and returns the rest:
`{applied: [Item], ambiguous: [{name, candidates: [{id, display_text}]}], not_found: [...]}`.
Nothing is guessed; ask the person and tick the ambiguous ones by `id`. A tick sets a state and
takes no revision.

**Revisions and who.** A list's and an item's `revision` are counters. `expected_revision` is
checked when it is sent; a mismatch is `conflict` with `id` and the current `revision`. Writes are
attributed to the MCP caller: `bearer` over `/mcp`, the stdio actor (`MCP_STDIO_ACTOR`) over
`simmer mcp-stdio`, in `added_by`, `checked_by` and the change's outbox row. A change made over
stdio adds its outbox row like any other, so it reaches a linked destination too. The `[access]`
groups `shopping_read` and `shopping_write` govern the web API only; over MCP the token decides.

**Errors**: `not_found`, `bad_request`, `conflict` (with `id` and `revision`), `preview_expired`
(with `preview`), `idempotency_key_reused`, `feature_off` (with `feature: "shopping"`) and
`mcp_read_only`.

**The switch and the modes.** While `[shopping] enabled` is false the 22 tools are not listed and a
call answers `feature_off` with `feature: "shopping"`, in every mode. The switch can change while the
server runs: `/mcp` reads it on every `tools/list` and every call, also in a session that is open
(a client that keeps its tool list should ask for it again). `simmer mcp-stdio` reads the settings
when it starts. In `read-only` mode only the six read-only tools are listed; the others answer
`mcp_read_only`, and nothing is run.

## Meal plan

When the meal plan is switched on (`[meal_plan] enabled`), three tools read and change it: thin
wrappers over the same service as the plan's page ([MEAL_PLAN.md](MEAL_PLAN.md), sections 4 and
7). They use the web API's rules and error codes. The plan lives in the database, not in Git: no
tool here commits.

| Tool | Read-only | Main arguments; what it does | Routes |
|---|---|---|---|
| `meal_plan_get` | yes | `from`, `to` (dates); every day of the range with its entries | `GET /api/meal-plan` |
| `meal_plan_set` | no | `add`, `update`, `remove`, `idempotency_key`; several changes in one transaction | `POST /api/meal-plan/entries`, `PATCH` and `DELETE /api/meal-plan/entries/{id}`, `POST /api/meal-plan/batch` |
| `meal_plan_shift` | no | `from` or `entry`, `reach`, `idempotency_key`; moves the meals not cooked one day later | `POST /api/meal-plan/shift` |

**Days.** A day is a date, `YYYY-MM-DD`. Without `from`, `meal_plan_get` reads from the server's
today, which in a container is the day in UTC unless `TZ` is set, and may not be the person's.
So the tool's description asks the assistant to send dates worked out from the person's today, and
the answer says which days it read. Without `to`, the range is 7 days. A read covers at most 92
days.

**`meal_plan_get`** answers

```
{ from, to, today, change,
  days: [{ day, weekday, entries: [{ id, day, kind, recipe, title, recipe_deleted,
                                     servings, factor, leftover_of, leftover_of_day,
                                     note, done, revision }] }],
  shelf: [{ id, day: null, kind: "recipe", ... }] }
```

`today` is the server's day; `days` holds every day of the range, the empty ones too, and the
entries of a day in their order. `kind` is `recipe`, `leftover` or `note`. A recipe entry has
`servings` (null for a recipe without numeric servings) and `factor`; leftovers have neither and
name their meal in `leftover_of`, with its day in `leftover_of_day` (also when it is outside the
range; null when the meal was removed); a note has `note`. `recipe` is the recipe's id, for
leftovers the meal's recipe. `title` is the recipe's title now, or the one stored with the entry
when the recipe was deleted (`recipe_deleted: true`). `done` is true for a meal that was
cooked or leftovers that were eaten (a tick). `shelf` holds the recipes planned without a day, in
their order, whatever the range; it is never more than 40.

**`meal_plan_set`** takes up to three lists, at most 100 rows together:

- `remove`: entry ids.
- `update`: `[{id, day, before | after, servings, factor, note, done, expected_revision}]`, the
  fields of `PATCH /api/meal-plan/entries/{id}`. `day` moves the entry: left out, the entry keeps its
  day; `null` puts a recipe on the shelf, which removes its leftovers and its tick. `before` or
  `after` names an entry of that day (or of the shelf) it goes next to (neither: the end). `done`
  sets or clears the tick; only an entry with a day, and never a note, can be ticked. `expected_revision` that does not match
  is `conflict` with `id` and `revision`.
- `add`: `[{day, recipe | leftover_of | note, servings | factor, ref}]`, the body of `POST
  /api/meal-plan/entries`, at the end of the day, in the order sent. `day: null` puts a recipe on
  the shelf; leftovers and notes need a day. `ref` is a name the caller
  chooses; `leftover_of` is an entry id or the `ref` of another row of the same `add`, so a meal
  and its leftovers are planned in one call.

The rows are applied in the order remove, update, add, in one transaction. The updates run in the
order they are sent, so a later one can be placed next to an entry an earlier one moved.
Leftovers are never on a day before their meal (the same day is fine), and this is checked once,
against the days as they are after the whole call: a meal and its leftovers can be moved forward
together in one call, which two single moves cannot do. An entry is named at most once per call.
Any refusal rolls the whole call back: nothing of it is written. The error's message starts with
the row (`add[1]: ...`), and an error with more fields carries it as `row`, for example
`{"code": "bad_request", "reason": "before_meal", "row": "add[1]", "day": "2026-12-24",
"entry": "..."}`. The reasons of the leftovers rule are those of the web API: `not_a_meal`,
`before_meal` and `after_leftovers`; those of the shelf are `shelf_full` (40 on the shelf),
`meal_on_shelf` (leftovers of a meal without a day) and `has_leftovers`.

It answers

```
{ change, added: [entry + ref], updated: [entry], removed: [id], removed_leftovers: [id] }
```

with the entries in the form of `meal_plan_get`, as they are after the call. `removed_leftovers`
are the leftovers removed because their meal went to the shelf. `change` is the
plan's change counter, raised once by the call. With `idempotency_key`, a retry answers the first
result, its ids included, with `replayed: true`, and plans nothing twice; the same key with another
request is `idempotency_key_reused`. A call that only removes entries that are removed already
changes nothing.

An example: plan a soup for Monday that is eaten again on Tuesday.

```json
→ meal_plan_set {"add": [{"day": "2026-12-21", "recipe": "leek-soup", "servings": 4, "ref": "soup"},
                         {"day": "2026-12-22", "leftover_of": "soup"}],
                 "idempotency_key": "4f1c2a9e-plan"}
← {"change": 57, "removed": [], "updated": [],
   "added": [{"id": "6a0f…", "ref": "soup", "day": "2026-12-21", "kind": "recipe", "title": "Leek soup",
              "servings": 4.0, "factor": 1.0, "leftover_of": null, "revision": 1, …},
             {"id": "c2d8…", "ref": null, "day": "2026-12-22", "kind": "leftover", "title": "Leek soup",
              "leftover_of": "6a0f…", "leftover_of_day": "2026-12-21", "revision": 1, …}]}
```

Moving both to Thursday and Friday later is one call:
`{"update": [{"id": "6a0f…", "day": "2026-12-24"}, {"id": "c2d8…", "day": "2026-12-25"}]}`.

**`meal_plan_shift`** is "we did not cook tonight": it moves the meals that were not cooked one
day later. It takes `from` (a date: that day and every later one) or `entry` (an entry id: it, the
entries after it on its day and every later day). Ticked entries, notes and the shelf stay; a meal
stays when leftovers of it stay on its day. When a day ahead has no meal to move, the first call
moves nothing and answers `choice_needed` (409):

```
{ "error": { "code": "choice_needed", "reason": "free_day", "message": "...",
             "free_day": "2026-12-26", "before": 3, "after": 2 } }
```

`before` and `after` count the meals that would move before and after that free day. The
assistant asks the person and calls again with `reach`: `free_day` stops there, `all` moves the
meals after it too. It answers

```
{ change, moved: [{ id, day, from_day, revision }],
  stayed: [{ id, day, title, why: "leftovers" }],
  up_to, free_day, undo: [{ id, day, position, revision }] }
```

`up_to` is the latest day a meal moved to; `free_day` is the free day it stopped at (with `reach:
"free_day"`), or null; `undo` is what
the page sends back to `POST /api/meal-plan/shift` to undo the move (over MCP, move the entries
back with `meal_plan_set`). An entry that is ticked, a note or on the shelf cannot start a shift
(`bad_request`); so is a meal on the last day, 9999-12-31 (`reason: "last_day"`), and a day that
would go over 40 entries (`reason: "day_full"`). Nothing moves then.

**Who.** A new entry is attributed to the MCP caller in `added_by` (`bearer` over `/mcp` with the
shared token, the stdio actor over `simmer mcp-stdio`). The `[access]` groups `meal_plan_read` and
`meal_plan_write` govern the web API only; over MCP the token decides.

**The switch and the modes.** While `[meal_plan] enabled` is false the three tools are not listed
and a call answers `feature_off` with `feature: "meal_plan"`, in every mode; `/mcp` reads the switch
on every `tools/list` and every call, as for the shopping lists. The plan does not need shopping
lists, and the shopping tools do not need the plan. In `read-only` mode only `meal_plan_get` is
listed.

## Conditional reads: ETag and 304

The read-only index endpoints `GET /api/tags`, `GET /api/categories`, `GET /api/facets`,
`GET /api/recipes` and `GET /api/recipes/{id}` (also `GET /api/recipes/draft`) send a weak
validator, `ETag: W/"<32 hex digits>"`, with every `200`. A request whose `If-None-Match` matches
it gets `304 Not Modified` with no body, and the server reads nothing but the validator for it
(no recipe query, no JSON). MCP tools are not affected; `GET /api/version` and every other
endpoint send no validator.

- **What it covers.** The validator changes with every write of the index (a recipe saved
  through the API, a sync that indexes a commit, a forced reindex of the same commit, a change of
  the definitions file or the tag groups), with the index format, with the build of the server
  (an upgrade over an unchanged repository answers anew) and with the request: the endpoint, its
  query parameters as parsed (their order and unknown parameters do not count; `limit` and
  `offset` do not count for `/api/facets`, which ignores them) and the recipe reference as sent.
  These answers do not depend on who asks, so two users get the same body and the same
  validator. Its value is opaque: compare it, do not parse it.
- **Weak only.** The answer may be compressed (`Content-Encoding`), and the compressed and plain
  bodies share the validator; `If-None-Match` is compared weakly (RFC 9110 section 13.1.2), so
  `W/"x"` and `"x"` match. A list of tags matches when one of them does; `*` matches whenever
  the answer would be `200`. A missing recipe stays `404` whatever `If-None-Match` says, and
  errors carry no validator.
- **Access first.** The access check runs before `If-None-Match` is looked at: a caller who may
  not read (not logged in on a private server, a revoked or expired session) gets the same
  `401` / `403` as without the header, never a `304`.
- **Cache headers** (on the `200` and the `304`). When `access.read` is `anyone`:
  `Cache-Control: no-cache` and `Vary: Accept-Encoding`. The answer is the same for everyone and
  needs no login, so a shared cache may keep it, but it must ask again before every use (the
  index can change at any moment, and so can the access settings). Otherwise
  `Cache-Control: private, no-cache` and `Vary: Cookie, Accept-Encoding`: only the browser keeps
  a copy, and it revalidates it with its session cookie each time. Browsers do this by
  themselves for `fetch()`.
- **A reindex during a request** can give a body newer than its validator; the next
  revalidation then gets one full answer. An older body under a newer validator cannot happen.

## All error codes

Every error is `{"error": {"code", "message", ...}}` over HTTP and the same object in an MCP tool error.

| Status | `code` | When |
|---|---|---|
| 400 | `bad_request` | Invalid input, including NUL bytes or text over `SIMMER_MAX_RECIPE_BYTES` (default 1 MiB) in a preview, create, update or import file, a tag or category in a `cook` text that the naming rule refuses (no `,` `/` or newline, at most 80 characters; a value the file already carries is accepted on update), an explicit segment or section name that would not read back unchanged (Cooklang markup in it), a symlinked path, a `preview_token` that belongs to another request, an invalid idempotency key, `expected_revision` and `If-Match` that disagree, Ask limits, an ambiguous scale anchor. Nothing was saved. |
| 401 | `unauthorized` | Missing or wrong bearer token or session (`WWW-Authenticate: Bearer`; on `/mcp` with sign-in on, the header also names `resource_metadata` and `scope`, see [What clients see](#what-clients-see)). |
| 403 | `forbidden` | Missing or wrong CSRF token, `Origin` not `SIMMER_PUBLIC_ORIGIN`, login refused by `SIMMER_REQUIRE_HTTPS_LOGIN` or a foreign origin, account not allowed by the group/allow-list, admin required. |
| 403 | `feature_off` | An AI feature that is switched off (`[ai] enabled`, `[ai.features]`), with `feature`: `ask`, `smart_scale` (also for `lookup: true` of `recipes_scale`), `drafts`, `picture_gen` or `plan_suggest` (the meal plan's suggestions, a web route only). Nothing was sent to the AI endpoint. Also the shopping lists while `[shopping] enabled` is false, with `feature: "shopping"` (every shopping endpoint and tool). Also the meal plan while `[meal_plan] enabled` is false, with `feature: "meal_plan"` (every endpoint under `/api/meal-plan` but the calendar feed's file, which answers 404, and the meal plan tools). See [Feature switches](#feature-switches-mcp-mode-origin-check-ai-features). |
| 403 | `mcp_off` | A request to `/mcp` (with a valid token) while `[mcp] mode` is `off`. |
| 403 | `mcp_read_only` | MCP tool error only: a tool that is not read-only, called while `[mcp] mode` is `read-only`. Nothing was run. |
| 403 | `origin_not_allowed` | A request to `/mcp` whose `Origin` is neither this server's address nor in `[mcp] allowed_origins`. |
| 404 | `not_found` | Unknown recipe; nothing matches a multi-file operation's source names; update or delete without a revision of a file that does not exist. A picture job (`/api/images/generate/{job}`) that is unknown, another user's, cancelled, expired or lost in a restart. (`GET /api/operations/{id}` for an unknown id is not a 404: it answers `status: "not_saved"`.) |
| 409 | `conflict` | `reason` is `revision_mismatch`, `deleted`, `already_exists`, `path_taken` (restoring a deleted recipe whose path holds a file; send `new_path`), `remote_busy`, `id_conflict`, `target_set_changed`, `preview_stale`, `taxonomy_migration_required` or `definitions_invalid`; see above. Nothing was saved. `reason: "ambiguous_slug"` with `paths` (the candidates; a read lists at most 21): a read (`recipes_get`, `.cook`, scale, ask) or a write (update, delete, tag/category assignment) by a slug that several files share; use one of the paths. |
| 413 | `payload_too_large` | A request body over the route's limit: anonymous `POST /api/recipes/preview` over `SIMMER_PREVIEW_MAX_BYTES` (default 256 KiB; log in for larger), login/logout/linear scale over 64 KiB, `POST /api/recipes/draft` over its own limit (sized for `SIMMER_DRAFT_MAX_IMAGES` pictures of `SIMMER_DRAFT_MAX_IMAGE_BYTES`, about 32 MiB by default), `POST /api/images` over its own limit (the picture and thumbnail limits in base64), anything else over 25 MiB. A picture over `SIMMER_IMAGE_MAX_BYTES` or a thumbnail over `SIMMER_IMAGE_THUMB_MAX_BYTES`. A draft's text over `SIMMER_DRAFT_MAX_TEXT_CHARS`, a picture over `SIMMER_DRAFT_MAX_IMAGE_BYTES` or more than `SIMMER_DRAFT_MAX_IMAGES` pictures. |
| 422 | `no_recipe_found` | A recipe draft found no recognisable recipe in the page, text or picture (also: a page without schema.org Recipe data while no AI model is configured). |
| 422 | `url_not_allowed` | A draft URL whose scheme is not http/https, or whose host resolves to a private, loopback, link-local or otherwise non-public address (also on a redirect), unless `SIMMER_DRAFT_URL_ALLOW_PRIVATE=true`. |
| 422 | `idempotency_key_reused` | The key was used for a different request or by a different caller. |
| 422 | `missing_pictures` | A restore whose old version (or deleted recipe) references pictures that exist neither in the repository nor in that version's commit (the commit before the deletion), with `pictures` (their paths). Nothing was saved; repeat with `drop_missing_pictures: true` to restore without them. See [History and restore](#history-and-restore) and [Recently deleted recipes](#recently-deleted-recipes). |
| 422 | `no_recipe_text` | `POST /api/images/generate` / `images_generate`: too little to describe (no title). |
| 422 | `unprocessable` | The content the operation needs cannot be used as it is; nothing was saved. `reason: "invalid_utf8"` with `path`: the recipe file is not UTF-8 text (tag assignment and structured updates need its text; a whole-text update with the current revision replaces it, and delete works). `reason: "metadata_not_editable"` with `path`: the front matter cannot be edited safely by a single-recipe tag or category assignment. |
| 428 | `revision_required` | An update, delete or multi-file execution without a revision or preview token while `SIMMER_REQUIRE_REVISION=true`. |
| 429 | `busy` | Login rate limit (also when the limiter's table is full of live entries), a second AI request while one runs, more than `SIMMER_PREVIEW_MAX_CONCURRENT` anonymous previews at once, a second uncached operation lookup while one runs, or more than `SIMMER_IMAGE_GEN_MAX_CONCURRENT` (default 1) pictures made by AI at once. Carries `Retry-After`. |
| 502 | `picture_key_refused` | A picture made by AI: the picture service answered 401 or 403, so it does not accept the key, or wants one and none is set (`ai.picture_gen.api_key`; at the address of `ai.base_url` the text key is used when no picture key is set). Trying again does not help until the key is put right. Over HTTP this comes as the picture job's `error`, like `bad_gateway`. |
| 502 | `outcome_unknown` | The push may have landed; resolve with the operation id. |
| 502 | `not_saved` | The remote was unreachable before the write or refused it; retry with the same key. |
| 502 | `git_error` | Any other Git failure (a git command timed out or could not run, or a fetch failed during a read or sync). |
| 502 | `bad_gateway` | The model endpoint answered with something unusable (for a draft: an answer that is still not a valid recipe after one retry). For a picture made by AI: the picture service failed, timed out (`SIMMER_IMAGE_GEN_TIMEOUT_SECS`) or returned something that is not a picture (plain message; the detail is only in the server log). Over HTTP this comes as the picture job's `error` (`GET /api/images/generate/{job}`, [IMAGES.md](IMAGES.md#request-and-answer)), not as the answer's status. |
| 502 | `fetch_failed` | A draft page could not be fetched: DNS, connection, timeout (`SIMMER_DRAFT_FETCH_TIMEOUT_SECS`), HTTP error, more than 5 redirects, not HTML, larger than `SIMMER_DRAFT_FETCH_MAX_BYTES`. |
| 503 | `unavailable` | The model endpoint is unreachable or failing; a text draft while no model is configured, or a picture draft while `SIMMER_LLM_VISION_MODEL` is not set; a session could not be verified because LDAP or Postgres is down (on a route that needs login; open routes answer as anonymous); `POST /api/logout` when the sessions could not be ended (the cookie is still cleared in that answer, but copies of it stay valid until they expire); a picture upload or a picture made by AI while the pending area is at `SIMMER_IMAGES_PENDING_MAX_BYTES`; `POST /api/images/generate` while no picture-making AI model is set up (`SIMMER_IMAGE_GEN_BASE_URL` unset: "No picture-making AI model is set up on this server"). |
| 500 | `database_error`, `internal_error` | Unexpected failures. |

With [sign-in](#sign-in-with-an-oidc-provider) on, `/mcp` has three more answers: 403
`insufficient_scope` (with `WWW-Authenticate: ... error="insufficient_scope"`) for a valid
sign-in token that the rules give no rights; 403 `forbidden`, with a message that names HTTPS,
for a sign-in token on plain HTTP while `mcp.oidc.require_https` is on behind a trusted proxy;
and 503 `oidc_unavailable` with `Retry-After` while the server cannot fetch the provider's keys
([What clients see](#what-clients-see)). A tool that changes something, called with a sign-in
token that may only read, answers `mcp_read_only` as in read-only mode; its message says that
the sign-in is the limit, not the server's setting.

For `database_error`, `internal_error`, `git_error`, `not_saved` and `outcome_unknown` the message is a fixed text plus an
`error_id` field (also in the message); the underlying error (database, Git or model endpoint text, paths, URLs) is only in the
server log under that id. Index diagnostics of a file the database refused carry the same kind of message.

## Other contract rules

| case | answer | notes |
|---|---|---|
| Login rate limit (`POST /api/login`, HTTP only) | `429 busy` (was 403) | 8 attempts per 5 minutes per address and username, 30 per address; see docs/HTTPS_ROLLOUT.md |
| Preview parse issues (`issues` / `errors` of a preview) | at most 100, then one summary entry | "N more issues not shown"; the summary sits at the first omitted issue's line and column |
| File name of a new recipe without `slug` | transliterated title | `Crème Brûlée` → `creme-brulee.cook` (was `cr-me-br-l-e.cook`); a title without Latin letters → `recipe-<8 hex of the title's SHA-256>.cook` (was `recipe.cook` for all of them); the same title again is `409 already_exists` |
| Cross-origin browser requests (CORS) | no CORS headers | was `Access-Control-Allow-Origin: *` on every route; `SIMMER_CORS_ALLOWED_ORIGINS` lists origins allowed to call from a browser (never with cookies) |
| `POST /api/recipes/{id}/ask` and `POST /api/ask` history with a role other than `user` / `assistant` (no MCP tool) | `400 bad_request` | was silently coerced |
| the same, history over `SIMMER_LLM_MAX_HISTORY_TURNS` (8) turns or `SIMMER_LLM_MAX_HISTORY_CHARS` (16,000) characters | `400 bad_request` | was silently trimmed; send at most the last 8 turns |
| the same, question over `SIMMER_LLM_MAX_QUESTION_CHARS` (2,000) | `400 bad_request` | |
| `recipes_scale` anchor named by an ingredient used more than once, without `occurrence` | `400 bad_request` listing the candidate occurrences | was: the first occurrence. Send `occurrence` (the ingredient's recipe-wide `index` from `recipes_get`) |
| `recipes_scale` result `notes` | keyed by occurrence id (`"0"`, `"4"`), not by ingredient name | `fallbacks` has one entry per occurrence, so a name can repeat; each scaled row also carries its own `note` |
| `recipes_scale` targets | `factor` (0.05 to 20) or `servings` (needs numeric servings) instead of an ingredient amount; exactly one target, else `400 bad_request` | the result adds `target`, `servings` and `scaled_servings`; `anchor`, `anchor_occurrence` and `have` are null for the `factor` and `servings` targets. Requests with an ingredient answer as before |
| `recipes_scale` by weight | optional `weights` (`off`, `dry`, `all`) and `lookup` | `off` is the default and changes nothing: no `weight` on the rows, `weights` null. With `dry` or `all`, a converted row's `scaled_quantity` and `scaled_unit` hold the grams (or ml) and `weight.from_quantity` the scaled amount it replaced; with `weights` and no target, `cook_as_written` is the stored file with only the converted ingredients changed, the text to save; see [Weights](#weights) |
| `recipes_scale` in AI mode | optional `constraints` (notes from the cook, at most 500 characters; AI mode only, else `400 bad_request`) | an amount of a recipe ingredient in it can lower the factor (`constraints_applied`, `effective_factor`); the result adds advice as text: `step_notes`, `practical`, `yield_text` (empty or null in linear mode) |
| Concurrent edit race | `409 conflict` | was 200 (merged file) or 502 |

## Notes

`POST /api/recipes/{id}/notes` / `recipes_add_note` (the recipe as `id`) adds a remark to a recipe without rewriting it: the web UI's "Add a note" under the method of a recipe, for a logged-in user.

- **Body**: `{"text": "..."}`, plus an optional `date` (`YYYY-MM-DD`, the writer's local date) and `expected_revision`. Unknown keys are refused.
- **What is written**: one Cooklang note line at the end of the file, in a section named `Notes`. The section heading (`== Notes ==`) is added when the last section of the file is not already called Notes (any case). The line is `> 2026-12-07, alex: Halved the sugar.` for a web user and `> 2026-12-07: Halved the sugar.` for the API token and MCP, which belong to no user. Nothing else in the file changes.
- **The text** is plain: line breaks and tabs become spaces, and the result must be 1 to 500 characters (`400` otherwise). Ingredient, cookware or timer markup in a note is shown as written, like in every `>` line.
- **The date** sent is used when it is within one day of the server's UTC date (so every time zone gets its own calendar day); otherwise the server's date is written.
- **No revision is needed.** The note goes onto the file as it is in Git at that moment, so two people adding notes at the same time both succeed. A revision that is sent is checked (`409 revision_mismatch`).
- **One commit per note** (`Add note to recipe: <title>`, operation type `note_add`), with the usual [write contract](#writes-revisions-idempotency-outcomes): `Idempotency-Key`, replay, `not_saved` / `outcome_unknown`, and a `MutationResult` carrying the new `revision` and the indexed `recipe`.
- **`422 unprocessable`, reason `note_not_appendable`**: the file ends in a way a note cannot follow (in practice a `[-` comment that is never closed). Nothing is saved; fix the file in the editor first.
- **Changing or removing a note** is an ordinary recipe edit (`recipes_update`, the web editor): the notes are lines of the recipe text. Adding a note changes the recipe's revision like any edit, so an editor opened before the note was added gets a `409` on save.

## Parity: UI action → API endpoint → MCP tool

Generated from the router table (`simmer parity-table`) and verified by `cargo test` (`tests/parity.rs`): the test fails if a
row's tool does not exist, if a tool has no endpoint, if a row is not actually routed, or if this table is stale.
The "Access" column is the endpoint's access group, whose level the `[access]` settings give ([ACCESS.md](ACCESS.md)):
`always` is reachable whatever the settings, `a login` needs a session in every setting, `signature` is checked by the handler.
The bearer token is for `/mcp` only and does not authenticate these endpoints.
The webhook and the HTML page are intentionally not tools; `POST /api/import/upload` (multipart) is the UI form variant of `recipes_import`.

<!-- PARITY:START -->
| UI action | HTTP endpoint | Access | MCP tool | Notes |
|---|---|---|---|---|
| Open the web UI | `GET /` | always | — | static HTML page, no data of its own; gzip or Brotli by Accept-Encoding; one ETag per encoding, Cache-Control: no-cache, 304 on If-None-Match |
| The web UI's service worker | `GET /sw.js` | always | — | with shopping.offline on: the worker that keeps the page and its scripts and styles for use without a connection (generated by build.rs from static/sw.js); off: a worker that unregisters itself and deletes what was kept; gzip or Brotli by Accept-Encoding; ETag, Cache-Control: no-cache, 304 on If-None-Match |
| Web UI scripts and styles | `GET /assets/{*path}` | always | — | files embedded from static/assets (plus css/app.css, the page's stylesheets in one file); text files gzip or Brotli by Accept-Encoding (Vary); one ETag per encoding, 304 on If-None-Match; Cache-Control: no-cache, or immutable at v/<version>/<file> for this build's version (another version is 404); 404 otherwise |
| Show a recipe picture | `GET /images/{hh}/{file}` | `read` | — | images/<hh>/<sha256>[.thumb].<jpg, png or webp> from the repository at the indexed commit, else from the pending uploads; nosniff, CSP default-src 'none', Cache-Control (immutable for full pictures and for a thumbnail whose ?v= names its blob, as thumb_url gives it; no-cache for other thumbnails; private unless read is open to anyone), ETag / 304; 404 otherwise; docs/IMAGES.md |
| Health check | `GET /health` | always | — | always open; not an MCP tool (server_version answers whenever the server is up) |
| Readiness check | `GET /ready` | always | — | always open; 503 until the database, clone and index are usable |
| Sign-in details for MCP clients | `GET /.well-known/oauth-protected-resource/mcp` | always | — | RFC 9728 protected resource metadata of /mcp (resource, authorization_servers, scopes_supported) while sign-in for MCP (mcp.oidc) is on, also while mcp.mode is off; 404 while sign-in is off; open, no login or token; Cache-Control: no-store; not an MCP tool |
| Sign-in details for MCP clients (root form) | `GET /.well-known/oauth-protected-resource` | always | — | the same document as /.well-known/oauth-protected-resource/mcp, for clients that look here; not an MCP tool |
| Show version (footer) | `GET /api/version` | always | `server_version` |  |
| Log in (a local account, else LDAP) | `POST /api/login` | always | — | body {"uid", "password"}; a name with a local account is checked against it only, any other name against LDAP; sets a signed HttpOnly session cookie; answers uid, csrf, admin, local; docs/LOGIN.md; not exposed over MCP |
| Log out | `POST /api/logout` | always | — | clears the session cookie and ends that user's sessions on all devices; 503 (cookie still cleared) when the sessions cannot be ended |
| Show the current web session | `GET /api/me` | always | — | returns uid, CSRF token and admin flag when logged in; always `drafts` (which draft sources are available, and their limits) and `images` (picture limits and types; `generate`: whether a picture-making AI model is set up); for an administrator `ytdlp_update`, the newer yt-dlp release the last check found, or null |
| Revoke one user's sessions | `POST /api/sessions/revoke` | `admin` | — | access group admin; body {"uid": "..."}; not exposed over MCP |
| Revoke all sessions | `POST /api/sessions/revoke-all` | `admin` | — | access group admin; logs every web user out; not exposed over MCP |
| Show how to connect an MCP client (menu, "Connect an AI assistant") | `GET /api/mcp/connection` | `admin` | — | access group admin; {"url": the Streamable HTTP address of `/mcp` (from SIMMER_PUBLIC_ORIGIN, else this request's Host), "mode": off, read-only or read-write, "token": the MCP bearer token, null when there is none or the caller is not an administrator, "token_fixed": true when the token is set in the settings (mcp.token_file / SIMMER_MCP_TOKEN) and so cannot be replaced here, "token_admin": true when the caller may see and replace the token}; the token is a credential for every recipe, so it is only shown to administrators; Cache-Control: no-store; not exposed over MCP |
| Generate the MCP token (the dialog's "Generate a token") | `POST /api/mcp/token` | `admin` | — | administrators only, whatever the level of group admin; makes a random token (32 bytes from the system's random source, URL-safe text), stores it in `<data directory>/secrets/mcp-token` (mode 600) and uses it at once; answers like `GET /api/mcp/connection`; 409 when a token exists already (replace it instead) or when the token is set in the settings; does not change `mcp.mode`; not exposed over MCP |
| Replace the MCP token (the dialog's "Replace token") | `POST /api/mcp/token/replace` | `admin` | — | administrators only, whatever the level of group admin; makes a new token as `POST /api/mcp/token` does; the token before it stops working at once, without a restart; 409 when the token is set in the settings; not exposed over MCP |
| List the local accounts | `GET /api/accounts` | `admin` | — | answers {"accounts": [{name, role, created_at, updated_at}]}, never a password or a hash; access group admin, and the caller must be an administrator whatever access.admin says; 403 local_accounts_off when auth.local.enabled is false; not exposed over MCP |
| Add a local account | `POST /api/accounts` | `admin` | — | body {"name", "password" (at least 8 characters), "role": user or admin}; 201 with the account; 409 when the name is taken (names compare without case); access group admin, and the caller must be an administrator whatever access.admin says; 403 local_accounts_off when auth.local.enabled is false; not exposed over MCP |
| Change a local account's role | `PUT /api/accounts/{name}/role` | `admin` | — | body {"role": user or admin}; ends the account's sessions; 409 for the last administrator and for the account named admin; access group admin, and the caller must be an administrator whatever access.admin says; 403 local_accounts_off when auth.local.enabled is false; not exposed over MCP |
| Set a local account's password | `PUT /api/accounts/{name}/password` | `admin` | — | body {"password"}; ends the account's sessions; access group admin, and the caller must be an administrator whatever access.admin says; 403 local_accounts_off when auth.local.enabled is false; not exposed over MCP |
| Remove a local account | `DELETE /api/accounts/{name}` | `admin` | — | ends the account's sessions; 409 for the last administrator and for the account named admin; access group admin, and the caller must be an administrator whatever access.admin says; 403 local_accounts_off when auth.local.enabled is false; not exposed over MCP |
| Change my password (local accounts) | `PUT /api/me/password` | a login | — | web session + X-CSRF-Token; body {"old_password", "new_password" (at least 8 characters)}; 403 when the old password is wrong (counted by the login rate limit, 429 busy); 409 for an LDAP user, whose password is kept in the directory; ends the account's other sessions and answers with a new session cookie and {"ok", "csrf"}; not exposed over MCP |
| Does this server need setup | `GET /api/setup/state` | always | — | {"setup_required": false} on a running server; the rest of the setup API works only in setup mode, where every other route answers 503 setup_required; docs/SETUP_API.md |
| Setup: finished | `POST /api/setup/finish` | always | — | 410 setup_finished on a running server, for everyone and whatever is sent: the setup API works in setup mode only; not exposed over MCP; docs/SETUP_API.md |
| Setup: finished | `POST /api/setup/test/database` | always | — | 410 setup_finished on a running server, for everyone and whatever is sent: the setup API works in setup mode only; not exposed over MCP; docs/SETUP_API.md |
| Setup: finished | `POST /api/setup/test/store` | always | — | 410 setup_finished on a running server, for everyone and whatever is sent: the setup API works in setup mode only; not exposed over MCP; docs/SETUP_API.md |
| Setup: finished | `POST /api/setup/test/ai` | always | — | 410 setup_finished on a running server, for everyone and whatever is sent: the setup API works in setup mode only; not exposed over MCP; docs/SETUP_API.md |
| Setup: finished | `POST /api/setup/test/ldap` | always | — | 410 setup_finished on a running server, for everyone and whatever is sent: the setup API works in setup mode only; not exposed over MCP; docs/SETUP_API.md |
| Settings page: show the settings | `GET /api/settings` | a login | — | a logged-in administrator (403 for another user), whatever the admin level; not exposed over MCP; docs/SETUP_API.md |
| Settings page: change settings | `PUT /api/settings` | a login | — | body {"set", "unset", "secrets"}; checked as a whole, written to the config file, applied without a restart; 409 for a setting a variable gives; a logged-in administrator; not exposed over MCP; docs/SETUP_API.md |
| Settings: test the database | `POST /api/settings/test/database` | a login | — | tries the database with values that are not saved; 200 with ok, summary and checks; never echoes a secret; a logged-in administrator; not exposed over MCP; docs/SETUP_API.md |
| Settings: test the recipe store | `POST /api/settings/test/store` | a login | — | tries the recipe store with values that are not saved; 200 with ok, summary and checks; never echoes a secret; a logged-in administrator; not exposed over MCP; docs/SETUP_API.md |
| Settings: test the AI endpoint | `POST /api/settings/test/ai` | a login | — | tries the AI endpoint with values that are not saved; 200 with ok, summary and checks; never echoes a secret; a logged-in administrator; not exposed over MCP; docs/SETUP_API.md |
| Settings: test the LDAP settings | `POST /api/settings/test/ldap` | a login | — | tries the LDAP settings with values that are not saved; 200 with ok, summary and checks; never echoes a secret; a logged-in administrator; not exposed over MCP; docs/SETUP_API.md |
| Settings: test the OIDC sign-in for /mcp | `POST /api/settings/test/oidc` | a login | — | body {"set", "unset", "secrets"} as for PUT /api/settings, or {} for the settings in use; tries the provider of [mcp.oidc] with the settings the change would lead to, also while the sign-in is off; nothing is written or applied; a change the PUT would refuse gets the same error; 200 with ok, summary and checks; at most one try every 10 seconds; a logged-in administrator; not exposed over MCP; docs/MCP.md "Sign in with an OIDC provider" |
| Settings: the last sign-ins at /mcp | `GET /api/mcp/oidc/recent` | a login | — | {enabled, events: [{at, outcome (accepted, refused or no_grant), reason, principal, name, client, scopes, groups, grant}]}: the last 8 sign-in tokens /mcp checked, newest first, one event per token, with the reason of a refusal; kept in memory, emptied by a change of [mcp.oidc]; never the token; a logged-in administrator; not exposed over MCP; docs/SETUP_API.md |
| Settings, Video import tools: show yt-dlp | `GET /api/settings/yt-dlp` | a login | — | {enabled, mode (managed or external), active {source: bundled or managed, version, path}, bundled {path, version, error}, previous, problem, note, last_check {at, latest, error, by: admin or schedule}, latest {version, published_at, notes, url}, update_available, last_action, job {state: idle or running, action, step, version, bytes, total}, can_update, can_restore, deno {path, version}, managed_dir, limits, schedule {every: off, daily or weekly, scheduler, next_at}}; runs the configured program's --version (remembered until the file changes); contacts nobody; a logged-in administrator; not exposed over MCP; docs/VIDEO_TOOLS.md |
| Settings, Video import tools: check for a new yt-dlp | `POST /api/settings/yt-dlp/check` | a login | — | asks the GitHub API for the latest stable release of yt-dlp/yt-dlp (HTTPS, size cap, time limit, redirects to GitHub's hosts only) and records it, also in managed = external; answers like GET; 502 bad_gateway when GitHub cannot be asked (recorded as last_check.error); a logged-in administrator with the CSRF token; not exposed over MCP; docs/VIDEO_TOOLS.md |
| Settings, Video import tools: update yt-dlp | `POST /api/settings/yt-dlp/update` | a login | — | 202 with the answer of GET while the latest release is downloaded in the background into <data directory>/tools/yt-dlp, checked against SHA2-256SUMS after its OpenPGP signature verifies with yt-dlp's release key (or drafts.video_ytdlp_extra_key), run once with --version and only then made the active copy; follow job and last_action with GET; no body; 409 conflict while an update or restore runs, when drafts.video_ytdlp_updates = external, and when drafts.video_ytdlp is unset; a logged-in administrator with the CSRF token; not exposed over MCP; docs/VIDEO_TOOLS.md |
| Settings, Video import tools: restore the previous yt-dlp | `POST /api/settings/yt-dlp/restore` | a login | — | makes the previous copy (an earlier managed version, or the bundled program) the active one again, after checking its hash; the copy it replaces becomes the previous one; answers like GET; 409 conflict when there is none, when it is missing or changed, while an update runs, and in managed = external; a logged-in administrator with the CSRF token; not exposed over MCP; docs/VIDEO_TOOLS.md |
| Settings, Logs: show the server's recent log lines | `GET /api/settings/logs` | a login | — | the last log lines this process wrote (at most 2000 and about 1 MiB, in memory only, lost at a restart; the journal keeps them all); ?after=<seq> (only newer lines), ?level=error|warn|info|debug|trace (that level and more severe), ?limit=1..2000 (default 1000; the newest when more match); 400 for a bad value; {entries [{seq, at, level, target, message, fields}], first_seq, last_seq, started_at, capacity {lines, bytes}, capturing}; Cache-Control: no-store; a logged-in administrator; not exposed over MCP; docs/OPERATIONS.md |
| Shopping lists: list them | `GET /api/shopping/lists` | `shopping_read` | `shopping_lists_list` | ?archived=true adds archived lists; {lists: [ListSummary], default_id}; makes the first store, its aisles, the default list and the default staples on first use; docs/SHOPPING_API.md |
| Shopping lists: create a list | `POST /api/shopping/lists` | `shopping_write` | `shopping_lists_create` | body {name}; 201 ListSummary; Idempotency-Key |
| Shopping lists: read a list | `GET /api/shopping/lists/{list}` | `shopping_read` | `shopping_lists_get` | {list} is an id or `default`; ListDetail (the list, its store's aisles, open and ticked lines, the recipes on it, the skipped staples) |
| Shopping lists: rename, make default, archive or change the store of a list | `PATCH /api/shopping/lists/{list}` | `shopping_write` | `shopping_lists_update` | any of {name, is_default: true, archived, store_id}; optional expected_revision (the list's; 409 conflict with id and revision); the default list cannot be archived; ListSummary; Idempotency-Key; the tool takes name, is_default and archived, not store_id |
| Shopping lists: delete a list | `DELETE /api/shopping/lists/{list}` | `shopping_write` | `shopping_lists_delete` | {deleted: id, change}; 400 for the default list; Idempotency-Key |
| Shopping lists: has the list changed | `GET /api/shopping/lists/{list}/changes` | `shopping_read` | — | ?since=N; {change, changed}: whether the list has an outbox row newer than N; one query, for polling every few seconds |
| Shopping lists: a list as text (copy, print) | `GET /api/shopping/lists/{list}/text` | `shopping_read` | `shopping_lists_text` | {text}: the open lines by aisle as Markdown tasks |
| Shopping lists: add items as text | `POST /api/shopping/lists/{list}/items` | `shopping_write` | `shopping_lists_add_items` | {text} (one item per line, a pasted list) or {lines: []}; an amount and a food joins the line of that food, other text is kept as typed; {added: [Item], change}; Idempotency-Key |
| Shopping lists: change an item (note, aisle, name, amount) | `PATCH /api/shopping/items/{item}` | `shopping_write` | `shopping_lists_update_item` | any of {name, amount, note, aisle_id, reset_override: true}; optional expected_revision (the item's; 409 conflict with id and revision); name or amount set override_text; aisle_id also sets the food's aisle; {item: Item, change}; Idempotency-Key |
| Shopping lists: answer an item's question | `POST /api/shopping/items/{item}/answer` | `shopping_write` | `shopping_lists_answer_item` | {use: suggestion | apart | text, text}; optional expected_revision; a suggestion stores what it confirms; apart is remembered; {item: Item, change}; Idempotency-Key |
| Shopping lists: remove an item | `DELETE /api/shopping/items/{item}` | `shopping_write` | `shopping_lists_delete_item` | marks the line removed (nothing recreates it but a person adding the food again); {removed: id, change}; Idempotency-Key |
| Shopping lists: tick or untick items | `POST /api/shopping/lists/{list}/check` | `shopping_write` | `shopping_lists_check` | {items: [{id, checked}]} or {names: [], checked}; sets a state, takes no revision; unticking joins a line with its extra line; {applied: [Item], ambiguous, not_found, change}; Idempotency-Key |
| Shopping lists: clear the cart | `POST /api/shopping/lists/{list}/clear-checked` | `shopping_write` | `shopping_lists_clear_checked` | deletes the ticked lines with their sources; {removed: n, change}; Idempotency-Key |
| Shopping lists: restore a removed item | `POST /api/shopping/items/{item}/restore` | `shopping_write` | `shopping_lists_restore_item` | brings a removed line back with its sources; an unticked one joins the open line of the same food when there is one; 404 unless the line is removed; {item: Item, change}; Idempotency-Key |
| Shopping lists: preview adding recipes | `POST /api/shopping/lists/{list}/preview` | `shopping_write` | `shopping_lists_preview_add` | AddRequest {recipes: [{recipe, servings | factor, if_present, expand}], skip_staples} or {plan: {from, to, restore, shelf}, skip_staples}; writes nothing; Preview with preview_token (15 minutes), each line's aisle and effect (new, merge, extra, removed), questions, skipped staples and what the AI proposed (learned), with plan also what the build does with each entry; needs shopping_write, with plan also meal_plan_read |
| Shopping lists: add recipes (commit a preview) | `POST /api/shopping/lists/{list}/recipes` | `shopping_write` | `shopping_lists_add_recipes` | the AddRequest of the preview plus preview_token, answers, exclude, include, learned; {detail: ListDetail, added, raised, skipped, change}, with plan also removed and rescaled; 409 preview_expired with a fresh preview; Idempotency-Key; with plan also meal_plan_read |
| Shopping lists: rescale a recipe on a list | `PATCH /api/shopping/lists/{list}/recipes/{list_recipe}` | `shopping_write` | `shopping_lists_rescale_recipe` | {servings} or {factor}; optional expected_revision (the list's); its sub-recipes follow by the same ratio; ticked lines stay, extra demand goes on an extra line; {detail, rescaled, change}; Idempotency-Key |
| Shopping lists: remove a recipe from a list | `DELETE /api/shopping/lists/{list}/recipes/{list_recipe}` | `shopping_write` | `shopping_lists_remove_recipe` | ?expected_revision=N (the list's); its sub-recipes and their shares go; a line left without sources goes unless changed by hand or ticked; {detail, removed, change}; Idempotency-Key |
| Shopping lists: refresh a recipe on a list from the recipe | `POST /api/shopping/lists/{list}/recipes/{list_recipe}/refresh` | `shopping_write` | `shopping_lists_refresh_recipe` | optional {expected_revision} (the list's); the entry's lines are read again from the recipe as it is now, at the same servings; {detail, skipped, change}; Idempotency-Key |
| Shopping lists: staples and suggestions | `GET /api/shopping/staples` | `shopping_read` | `staples_list` | {skip_staples, staples: [{food_key, name, synonyms, running_low}], suggestions: [{food_key, name, recipes}]} |
| Shopping lists: make or change a staple | `PUT /api/shopping/staples/{name}` | `shopping_write` | `staples_update` | name = a food (URL-encoded); body {synonyms, running_low} (both optional); the staple; Idempotency-Key; the tool with action set |
| Shopping lists: remove a staple | `DELETE /api/shopping/staples/{name}` | `shopping_write` | `staples_update` | {deleted: food_key}; 404 when it is not a staple; a default staple does not come back; Idempotency-Key; the tool with action remove |
| Shopping lists: dismiss a staple suggestion | `POST /api/shopping/staples/dismiss` | `shopping_write` | `staples_update` | {name}; {dismissed: food_key}: not suggested again; Idempotency-Key; the tool with action dismiss |
| Shopping lists: household settings (skip staples) | `PUT /api/shopping/settings` | `shopping_write` | `staples_update` | {skip_staples: bool}; Idempotency-Key; the tool with action skip_staples |
| Shopping lists: stores and aisles | `GET /api/shopping/aisles` | `shopping_read` | `aisles_list` | {stores: [{id, name}], aisles: [{id, store_id, name, position}]}; the first store and its aisles are made on first use |
| Shopping lists: order, add, rename and remove aisles | `PUT /api/shopping/aisles` | `shopping_write` | `aisles_update` | {store_id, aisles: [{id, name}]}: the store's aisles in their new order; no id: new; left out: removed, its lines go to Other; Other cannot be removed or renamed; answers as GET; Idempotency-Key; the tool with aisles (store_id may be left out while there is one store) |
| Shopping lists: rename a store | `PATCH /api/shopping/stores/{store}` | `shopping_write` | — | {name}; another store with that name is 400; answers as GET /api/shopping/aisles; Idempotency-Key |
| Shopping lists: remove a store | `DELETE /api/shopping/stores/{store}` | `shopping_write` | — | the store and its aisles go; 400 while a list is sorted by it (a list without a store is sorted by the first) and for the last store; answers as GET /api/shopping/aisles; Idempotency-Key |
| Shopping lists: foods with a learned aisle | `GET /api/shopping/foods` | `shopping_read` | `aisles_list` | {foods: [{food_key, name, aisle, source}]}: every food with a learned aisle (source user, rule or ai), by name; the tool answers them as `foods` with the aisles |
| Shopping lists: set a food's aisle | `PUT /api/shopping/foods/{name}/aisle` | `shopping_write` | `aisles_update` | name = a food (URL-encoded); {aisle: name}; {food_key, aisle, source: user}; the food's open lines move; Idempotency-Key; the tool with food and aisle |
| Shopping lists: the destination and the sync status of each mapped list | `GET /api/shopping/destination` | `admin` | — | access group admin; {type, title, configured, problem, capabilities, direction, secret: {set, fixed}, status, types, lists: [{list_id, name, remote_list, remote_name, status, last_push_at, last_pull_at, last_error, retry_at}]}; never the secret; docs/SHOPPING_API.md |
| Shopping lists: test the destination | `POST /api/shopping/destination/test` | `admin` | — | access group admin; body: any of {type, url, user, secret, tls_ca} to test before saving (the saved secret is used only for the saved type, address and user); {ok, product, version, found, capabilities} or {ok: false, error, kind} |
| Shopping lists: the destination's lists | `GET /api/shopping/destination/lists` | `admin` | — | access group admin; {lists: [{id, name, writable, mapped_to}], capabilities}; empty for a webhook (it is switched on per list instead) |
| Shopping lists: keep a list in step with a list in the destination | `PUT /api/shopping/lists/{list}/destination` | `admin` | — | access group admin; {remote_list} or {create: true, name}: map the list (a webhook: switch it on; the body may be {}); answers the list's destination object; 409 when either side is mapped already |
| Shopping lists: stop keeping a list in step with the destination | `DELETE /api/shopping/lists/{list}/destination` | `admin` | — | access group admin; the links are dropped, the items there stay; {unmapped, list_id, links_dropped} |
| Shopping lists: sync a list with its destination now | `POST /api/shopping/lists/{list}/sync` | `shopping_write` | — | ?wait=N seconds (0 to 20, default 10): asks the server's dispatcher to push and pull the list now, without waiting for a retry, and waits up to N seconds for it; {done, destination}; 400 when the list has no destination |
| Meal plan: read a range of days | `GET /api/meal-plan` | `meal_plan_read` | `meal_plan_get` | ?from=&to= (YYYY-MM-DD, 1900-01-01 to 9999-12-31; at most 92 days; default: the server's today and the 6 days after); {from, to, change, entries, shelf}: the entries by day and position, and the shelf (the recipes without a day) in its order; each with its recipe's current title and picture while it exists (recipe_deleted when not), done_at (the tick), and for leftovers leftover_of_day (the meal's day, also outside the range; null when the meal is gone); docs/MEAL_PLAN.md |
| Meal plan: has the plan changed | `GET /api/meal-plan/changes` | `meal_plan_read` | — | ?since=N; {change, changed}: whether the plan's change counter is above N; one query, for polling every few seconds |
| Meal plan: recipes planned recently | `GET /api/meal-plan/recent` | `meal_plan_read` | — | ?limit=N (default 12, at most 50); {recipes: [{recipe, title, image, day}]}: the recipes planned most recently on a day that still exist, each once, newest day first (the shelf does not count); for the picker |
| Meal plan: add an entry | `POST /api/meal-plan/entries` | `meal_plan_write` | `meal_plan_set` | {day, recipe, servings or factor}, {day, leftover_of} or {day, note}; day null puts a recipe on the shelf; at the end of the day; at most 40 on one day (400 bad_request, reason day_full) and on the shelf (shelf_full); leftovers are never before their meal nor of a meal on the shelf (400 bad_request with reason, day, entry); 201 {entry, change}; Idempotency-Key |
| Meal plan: change or move an entry | `PATCH /api/meal-plan/entries/{id}` | `meal_plan_write` | `meal_plan_set` | any of {day, before or after, servings, factor, note, done, restore_leftovers}; day: not sent keeps the day, null moves a recipe to the shelf (its leftovers are removed and answered as removed_leftovers, its tick is taken off), a date moves the entry there; before/after name an entry of the day or the shelf (409 conflict with day and entries when it is not there); done true/false sets or clears the tick (only with a day); restore_leftovers brings back the leftovers of a move to the shelf (its Undo); optional expected_revision (409 conflict with id and revision); a meal never after its leftovers, leftovers never before their meal (400 bad_request); {entry, change, removed_leftovers}, with done true also on_lists: [{list, name, recipe, revision, open_lines}], the lists on which the recipe built from the entry still has lines to buy (empty with shopping off or without shopping_write); Idempotency-Key |
| Meal plan: change several entries at once | `POST /api/meal-plan/batch` | `meal_plan_write` | `meal_plan_set` | {add, update, remove} as meal_plan_set takes them (at most 100 rows; day null for the shelf, done for the tick), in one transaction, all or nothing; {change, added, updated, removed, removed_leftovers}; Idempotency-Key |
| Meal plan: shift uncooked meals a day | `POST /api/meal-plan/shift` | `meal_plan_write` | `meal_plan_shift` | exactly one of {from} (a day), {entry} (an id) and {undo} (the undo list of an earlier answer); reach free_day or all when the shift meets a free day (without it: 409 choice_needed with free_day, before, after; nothing moves); 400 bad_request with reason last_day or day_full, nothing moves; {change, moved: [{id, day, from_day, revision}], stayed: [{id, day, title, why}], up_to, free_day, undo: [{id, day, position, revision}]}; Undo: {change, restored}, 409 conflict when an entry changed since; Idempotency-Key |
| Meal plan: suggest meals for free days | `POST /api/meal-plan/suggest` | `meal_plan_read` and `meal_plan_write` and `read` and `ai` | — | needs meal_plan_read, meal_plan_write, read and the access group ai, and the switch ai.features.plan_suggest (403 feature_off; 503 without a text model); {from, to (the days on screen), days (the free days to fill, between from and to), shelf (also for the shelf), shared, skip_recent (the 28 days before from), note, use_up, exclude (recipe ids already offered)}; 202 {job, state: running, elapsed_secs}: an AI model picks recipes of the collection in a background job of the caller's (follow it with GET /api/meal-plan/suggest/{job}); new_dishes: true lets the model add dishes that are not in the collection, kept as drafts, only_new_dishes: true asks for such dishes only (no recipe of the collection is offered), exclude_dishes names dishes already offered; both need the access groups add and modify and the switch ai.features.drafts too; one job per person and the model's one slot (429 busy); writes nothing to the plan; not an MCP tool (an assistant that plans suggests itself); docs/MEAL_PLAN.md 14.6 |
| Meal plan: follow a suggestion job | `GET /api/meal-plan/suggest/{job}` | `meal_plan_read` and `meal_plan_write` and `read` and `ai` | — | ?wait=N (seconds, at most 20): waits for the end; {job, state (running, done or failed), elapsed_secs}; done adds {days: [{day, ideas}], shelf: [ideas], not_free, message?}, each idea {recipe, shelf_entry?, title, image, reason, servings, base_servings, shares: [{ingredient, entry, title}], uses_up} or, with new_dishes, {dish: {title, description}, title, image: null, reason, servings, base_servings: null} for a dish that is not in the collection, up to five a day, ranked; failed adds error {status, code, message}; 404 for a job that is unknown, another person's, cancelled, expired (10 minutes after its end) or lost in a restart |
| Meal plan: cancel a suggestion job | `DELETE /api/meal-plan/suggest/{job}` | `meal_plan_read` and `meal_plan_write` and `read` and `ai` | — | stops a running job, forgets a finished one; 204; 404 as for the GET |
| Meal plan: remove an entry | `DELETE /api/meal-plan/entries/{id}` | `meal_plan_write` | `meal_plan_set` | marks the entry removed (kept a day for Undo, then deleted); {removed: id, change}; Idempotency-Key |
| Meal plan: undo removing an entry | `POST /api/meal-plan/entries/{id}/restore` | `meal_plan_write` | — | brings back a removed entry with its id while it is kept; {entry, change}; Idempotency-Key |
| Meal plan: the calendar feed | `GET /api/meal-plan/feed/{file}` | the token in the address | — | file is <token>.ics: the plan as an iCalendar file for a calendar app to subscribe to (docs/MEAL_PLAN.md 14.7); no login and no access group, the token is the credential; 404 for a wrong token, the feed off (meal_plan.feed_enabled) or the plan off, never 403; one all-day event per entry with a day, from meal_plan.feed_past_days days back (and one day more); weak ETag, 304 on If-None-Match; Content-Type: text/calendar; charset=utf-8; Cache-Control: private, no-cache; not an MCP tool |
| Meal plan: the calendar feed's address | `GET /api/meal-plan/feed` | `meal_plan_read` | — | {enabled, token}: whether the feed is on, and its token (made now when there is none; null while the feed is off); the page puts the address together; not an MCP tool |
| Meal plan: replace the calendar feed's address | `POST /api/meal-plan/feed/replace` | an administrator | — | the administrator role; a new token, the old address stops at once for every calendar; {enabled, token}; not an MCP tool |
| List and search recipes (search box, tag/category filters) | `GET /api/recipes` | `read` | `recipes_search` | q (at most 256 characters, 32 terms, 8 alternatives; more answers 400), tag, tags (comma-separated: all of them), category, ingredient, variation (true: only variations, false: none), adapted_from (the variations of this recipe: id, path or slug), limit, offset; each summary says variation: true|false; weak ETag; If-None-Match answers 304 (after the access check); Cache-Control: no-cache, private unless read is open to anyone |
| Create a recipe | `POST /api/recipes` | `add` | `recipes_create` | structured JSON or a raw .cook text; optional Idempotency-Key header; commits to Forgejo |
| Upload a recipe picture (main, gallery or step picture) | `POST /api/images` | `modify` | `images_upload` | JSON {media_type, data (base64), thumb?}; 201 pending (committed with the next recipe save that references it) or 200 already in the repository; SIMMER_IMAGE_MAX_BYTES / SIMMER_IMAGE_THUMB_MAX_BYTES (413); docs/IMAGES.md |
| Create a picture with AI (main picture of a recipe or of the editor's draft) | `POST /api/images/generate` | `modify` and `ai` | `images_generate` | JSON {recipe: id/slug/path} or {draft: {title, description?, body?, tags?, categories?}}, plus hint? (how the picture should look, at most 300 characters, else 400; folded into the prompt as data, not stored); 202 {job, state: running, elapsed_secs}: the picture is made in the background (follow it with GET /api/images/generate/{job}); 503 unless SIMMER_IMAGE_GEN_BASE_URL is set; SIMMER_IMAGE_GEN_MAX_CONCURRENT at a time (429 busy); MCP images_generate waits and answers the picture (201 body: pending picture like an upload, with generated, model, prompt); docs/IMAGES.md |
| Follow a picture being made with AI | `GET /api/images/generate/{job}` | `modify` and `ai` | — | ?wait=N (seconds, at most 20) answers as soon as the job ends; {job, state: running | done | failed, elapsed_secs}, done with picture (the pending picture with generated, model, prompt), failed with error {status, code, message} (502 bad_gateway when the picture service fails, 502 picture_key_refused when it refuses the key); a finished job is kept 10 minutes; 404 for a job that is unknown, another user's, cancelled, expired or lost in a restart; Cache-Control: no-store; not exposed over MCP (images_generate waits); docs/IMAGES.md |
| Cancel a picture being made with AI | `DELETE /api/images/generate/{job}` | `modify` and `ai` | — | 204; stops a running job (the generation slot is free at once) or forgets a finished one; 404 as for GET; not exposed over MCP; docs/IMAGES.md |
| Live-preview a recipe without saving | `POST /api/recipes/preview` | `read` | `recipes_preview` | does not write or commit; reports parse issues with line numbers and slug collisions; anonymous: SIMMER_PREVIEW_MAX_BYTES body, SIMMER_PREVIEW_MAX_CONCURRENT at a time (429 busy) |
| Draft a recipe from a web address, pasted text or pictures (fills the New recipe form) | `POST /api/recipes/draft` | `add` | `recipes_draft, recipes_draft_variation` | does not write or commit; answers kind=draft, or kind=choose (choices: 2-12 recipes) when choices=true and the material holds several; send one back as pick to draft it; combine=true drafts everything as one recipe; source=url uses the page's schema.org data, else the AI; a draft that needs the AI also needs the access group ai (a page with schema.org data does not); a video link (YouTube, Facebook, Instagram, TikTok, Vimeo, Dailymotion) is read as a video when SIMMER_DRAFT_VIDEO_YTDLP is set (else 503); text and image need the AI (image: SIMMER_LLM_VISION_MODEL); a draft from pictures keeps them (re-encoded, without metadata) as pending uploads in draft.source_images; source=variation rewrites a saved recipe (recipe, instruction, optional context, optional copy_image to keep the original's main picture) as a new draft with adapted_from, and needs the Ask feature too; source=dish writes a new recipe for a dish that is not in the collection (dish: {title, description, servings, wishes}, as a meal plan suggestion names it); body limit sized for SIMMER_DRAFT_MAX_IMAGES pictures; one AI request at a time (429 busy); docs/DRAFTS.md |
| View a recipe whose slug is `draft` | `GET /api/recipes/draft` | `read` | `recipes_get` | the same answer as GET /api/recipes/{id} |
| View a recipe | `GET /api/recipes/{id}` | `read` | `recipes_get` | id is a uuid, slug or repo path; weak ETag; If-None-Match answers 304 (after the access check); Cache-Control: no-cache, private unless read is open to anyone |
| Scale a recipe by a factor, to servings or to an ingredient amount (view only) | `POST /api/recipes/{id}/scale` | `read` | `recipes_scale` | linear scaling and weights (weights = dry or all, from the built-in table and the cache) are part of reading; mode=ai and lookup=true (ask the model about unknown ingredients) also need the access group ai; does not commit |
| Ask a question about a recipe | `POST /api/recipes/{id}/ask` | `read` and `ai` | — | needs the access group ai; does not commit; not an MCP tool (the MCP client is the assistant) |
| Ask a cooking question or one about the app (no recipe) | `POST /api/ask` | `ai` | — | needs the access group ai; the model sees no recipe and not the collection, only a guide to the web UI (src/app_help.md, the sections for the features that are on); with the meal plan on and the access group meal_plan_read, every question also carries the plan to the AI provider: the shelf and the days from the day before today to two weeks after it, with servings, ticks and the text of notes (docs/MEAL_PLAN.md 14.6); today is the asker's day, sent as today (YYYY-MM-DD; without it no plan is sent); reads the plan, changes nothing; same question and history limits as POST /api/recipes/{id}/ask; not an MCP tool (the MCP client is the assistant); does not commit |
| Edit a recipe | `PUT /api/recipes/{id}` | `modify` | `recipes_update` | replaces the .cook file; needs expected_revision (body) or If-Match; optional variation_instruction (the text replaces the recipe with an AI variation; commit subject Replace recipe with a variation); optional converted_to_weights (true: the amounts were converted to weights; commit subject Convert recipe amounts to weights; not with variation_instruction); optional Idempotency-Key; commits to Forgejo |
| Delete a recipe | `DELETE /api/recipes/{id}` | `remove` | `recipes_delete` | removes the .cook file; needs ?expected_revision= or If-Match; optional Idempotency-Key; commits to Forgejo |
| Remove several recipes (Home: Select, then Remove) | `POST /api/remove` | `remove` | `recipes_delete_many` | {recipes: [id, slug or path, ...]}; removes the .cook files and, in the same commit, the picture files no remaining recipe uses; preview (detail: recipes with status remove or error, pictures, warnings), then preview_token; 409 target_set_changed; Idempotency-Key |
| Download the .cook file | `GET /api/recipes/{id}/cook` | `read` | — | ?normalize=true regenerates the file from the parsed model; not an MCP tool (recipes_get carries the stored text) |
| Add a note to a recipe (no editor) | `POST /api/recipes/{id}/notes` | `note` | `recipes_add_note` | appends one `>` line with the date and, for a web user, their name to a `== Notes ==` section at the end of the file; body {"text", optional "date" (the writer's local YYYY-MM-DD)}; edits the current file in Git; optional expected_revision / If-Match; Idempotency-Key; notes are removed by editing the recipe |
| Recipe history: list its versions | `GET /api/recipes/{id}/history` | `read` | `recipes_history` | the commits that changed the file, newest first, following renames: {recipe, versions[{commit, time, subject, created_by, op_type, revision, path}], has_more}; ?limit= (default 50, at most 200), ?before=<commit> for the next page; read from Git at the indexed commit |
| Recipe history: show one version (and what it changed) | `GET /api/recipes/{id}/history/{commit}` | `read` | `recipes_history_get` | the recipe as of that commit in the shape of GET /api/recipes/{id}, plus version and revision; pictures carry available (false: no longer in the repository); ?diff=true answers {commit, path, old_path, diff} instead (unified diff of the file made by that commit); commit is full or abbreviated hex, an ancestor of the indexed commit that changed the file, else 404 |
| Recipe history: restore a version | `POST /api/recipes/{id}/restore` | `modify` | `recipes_restore` | body {"commit", "expected_revision", optional "drop_missing_pictures"}; writes the file as of that commit as a new commit (op type restore; history is never rewritten), keeping the recipe's current id; pictures it references that are gone are restored from that commit in the same commit, a picture found nowhere is 422 missing_pictures unless drop_missing_pictures; identical content: unchanged: true, no commit; needs expected_revision or If-Match; Idempotency-Key |
| Give a recipe a persistent id (normalise) | `POST /api/recipes/{id}/normalize-id` | `modify` | — | writes the recipe's current path-derived id into its front matter (a random id if another recipe holds it); optional expected_revision / If-Match, convert_meta_lines; Idempotency-Key |
| Give a recipe a new random id (repair a duplicate id) | `POST /api/recipes/{id}/new-id` | `modify` | — | address the file by its path when its id is shared; optional expected_revision / If-Match, convert_meta_lines; Idempotency-Key |
| Give every recipe a persistent id (one-time migration) | `POST /api/admin/assign-ids` | `admin` | — | access group admin; {"dry_run": true} lists every change without writing; one commit; Idempotency-Key; CLI: simmer assign-ids |
| Recently deleted recipes: list them | `GET /api/admin/deleted` | `admin` | `recipes_deleted` | access group admin; the recipe files commits deleted that are still deleted, newest first, from Git's log at the indexed commit (renames are not deletions; a recipe whose persistent id a recipe carries again is left out, a file without an id when its path is in use again; of several deletions of one recipe only the newest): {recipes[{title, path, id, deleted_at, deleted_by, op_type, commit, subject, tags, picture_count, cursor}], has_more, next_before}; ?limit= (default 50, at most 200), ?before=<next_before> for the next page |
| Recently deleted recipes: show one | `GET /api/admin/deleted/preview` | `admin` | `recipes_deleted` | access group admin; ?commit=&path= (an entry of the list); the recipe as it was just before that commit, in the shape of a history version, plus revision and deleted (the list entry); pictures carry available; 404 unless the commit is in the history and deleted that .cook file; over MCP recipes_deleted with commit and path |
| Recently deleted recipes: restore one | `POST /api/admin/deleted/restore` | `admin` | `recipes_undelete` | access group admin; body {"commit", "path", optional "new_path", optional "drop_missing_pictures"}; writes the file as it was before that commit as a new commit (op type undelete; history is never rewritten); 409 path_taken when the path holds a file (send new_path); keeps the old persistent id unless a recipe carries it (id_kept); pictures as recipes_restore (422 missing_pictures); Idempotency-Key |
| Weight conversion: list the density cache | `GET /api/admin/densities` | `admin` | — | access group admin; {entries[{name, verdict (density, same_as or not_weighed), density, same_as, liquid, source (ai or admin), model, updated_at}], table[{key, density, g_per_cup, liquid, aliases}]}: what lookups and administrators stored for ingredients the built-in table does not know, and that table; not exposed over MCP |
| Weight conversion: set a density | `PUT /api/admin/densities/{name}` | `admin` | — | access group admin; name = the ingredient name (URL-encoded; stored normalised); body exactly one of {"same_as": "<table key>"}, {"density": 0.1 to 1.6 g/ml, "liquid": bool} or {"not_weighed": true}, else 400; 400 for a name the built-in table knows (the table always wins); replaces the name's entry (source admin); {created, entry}; not exposed over MCP |
| Weight conversion: remove a density | `DELETE /api/admin/densities/{name}` | `admin` | — | access group admin; removes the cache entry of that name (ai or admin); 404 when there is none; the next lookup may ask the model again; not exposed over MCP |
| Import .cook files (JSON body) | `POST /api/import` | `add` | `recipes_import` | files[{name, content}]; one commit; per-file results; preview, then preview_token; Idempotency-Key |
| Upload .cook files (multipart form) | `POST /api/import/upload` | `add` | `recipes_import` | same operation as /api/import with multipart/form-data; ?preview=true / ?preview_token= |
| Import a directory on the server | `POST /api/import/dir` | an administrator; `add` not off | — | path must be inside SIMMER_IMPORT_ROOTS; the administrator role whatever access.admin says (a folder on the server's disk); preview, then preview_token; CLI: simmer import-dir |
| Export all recipes | `GET /api/export` | `read` | `recipes_export` | ?format=zip (default) or ?format=json; at most 4 exports at once (2 without a login), else 503 with Retry-After; docs/BACKUP.md |
| Export backup (recipes, pictures, tag definitions) | `GET /api/backup/export` | `read` | — | a zip: simmer-backup.json, recipes/<the repository's files>; streamed; at most 4 exports at once (2 without a login), else 503 with Retry-After; docs/BACKUP.md; CLI: simmer export-backup; not exposed over MCP |
| Export chosen recipes (Home: Select, then Export) | `POST /api/backup/export` | `read` | — | JSON {recipes: [id, slug or path, ...]} (at most 500); the same archive with only those recipes and the pictures they use, no tag definitions, never accounts; goes back in through Import; an unknown reference is a 404; docs/BACKUP.md; the MCP tool recipes_export takes the same optional recipes list (as JSON, not an archive) |
| Export backup with accounts | `GET /api/backup/export/full` | an administrator; `read`, `admin` not off | — | the same archive plus accounts/user-state.json (password hashes, never passwords; no settings, tokens or keys); the export limits as above; the administrator role whatever access.admin says; CLI: simmer export-backup --with-accounts; not exposed over MCP |
| Import: upload and preview | `POST /api/backup/import` | `add` | — | multipart/form-data: a backup archive, a zip of .cook files, .cook files, or the export of another recipe app (Paprika, Mealie, Tandoor, Nextcloud Cookbook, schema.org Recipe JSON; converted to Cooklang); changes nothing; answers the report with upload.id and preview_token; the upload waits on the server (SIMMER_IMPORT_STAGING_TTL_SECS); room for the declared length, or IMPORT_UPLOAD_MAX_BYTES without one, is reserved before it is read (503 when there is none); not exposed over MCP |
| Import: from a git repository or a folder on the server | `POST /api/backup/import/source` | `add` | — | {git: {url, ref, subdir, username, password}} or {path, subdir}; an https or http address for add; an ssh address (the server's own key), a file:// address, a path or {path} needs the administrator role whatever access.admin says; https/http/ssh addresses must be public unless SIMMER_IMPORT_GIT_ALLOW_PRIVATE; file:// and paths inside SIMMER_IMPORT_ROOTS; changes nothing; answers like the upload, with upload.origin; a git address: one import per user and 3 on the server at once (429 busy), room for IMPORT_UNPACKED_MAX_BYTES reserved (503), the clone stopped once it grows past that (413); CLI: simmer import --git; not exposed over MCP |
| Import: from web addresses | `POST /api/backup/import/urls` | `add` | — | {urls: ["https://...", ...]} (1 to SIMMER_IMPORT_URLS_MAX, duplicates read once); 202 with upload.id and progress; the addresses are read in the background, a few side by side (at most 2 per site, one AI request at a time) (schema.org data without AI, else the AI model, which needs the ai group: without it such an address is a failed item) and staged; poll the progress, then preview and apply as for an upload; CLI: simmer import --urls; not exposed over MCP |
| Import: progress of reading web addresses | `GET /api/backup/import/{id}/progress` | `add` | — | state (reading, ready, failed, cancelled), done, total, current, items [{url, status, title, method, reason}]; not exposed over MCP |
| Import: apply with choices | `POST /api/backup/import/{id}` | `add` | — | {preview_token, choices: {"<index>": keep_mine | use_imported | keep_both}, on_certain, on_probable, accounts, preview}; one commit; use_imported also needs modify, accounts needs the administrator role whatever access.admin says, and admin not off; Idempotency-Key; CLI: simmer import; not exposed over MCP |
| Import: add the sample recipes | `POST /api/import/samples` | `add` | — | the twelve sample recipes built into the server, with their tag definitions and pictures, through the same import; ?preview=true changes nothing; recipes the collection has already are kept, so a second run adds nothing; definitions need modify; not exposed over MCP |
| Import: discard an upload | `DELETE /api/backup/import/{id}` | `add` | — | removes the waiting upload; not exposed over MCP |
| Import: read an uploaded recipe | `GET /api/backup/import/{id}/recipes/{index}` | `add` | — | the uploaded text of one recipe (text/plain), to show next to the collection's; not exposed over MCP |
| List tags (filter chips in the UI) | `GET /api/tags` | `read` | `labels_list` | weak ETag; If-None-Match answers 304 (after the access check); Cache-Control: no-cache, private unless read is open to anyone |
| Create tag | `POST /api/tags` | `modify` | `labels_create` | defines it in recipe-taxonomy.json (one commit); preview / preview_token, or expected_revision of the definitions file when no recipes are given; Idempotency-Key |
| Rename tag | `PUT /api/tags/{name}` | `modify` | `labels_rename` | recipes and definitions in one commit; preview, then preview_token; Idempotency-Key |
| Delete tag | `DELETE /api/tags/{name}` | `modify` | `labels_delete` | ?preview=true, then ?preview_token=; Idempotency-Key |
| Merge tags | `POST /api/tags/merge` | `modify` | `labels_merge` | preview, then preview_token; Idempotency-Key |
| Add tag to a recipe | `POST /api/recipes/{id}/tags` | `modify` | `labels_assign` | edits the current file in Git; optional expected_revision / If-Match; Idempotency-Key |
| Remove tag from a recipe | `DELETE /api/recipes/{id}/tags/{name}` | `modify` | `labels_unassign` | edits the current file in Git; optional ?expected_revision= / If-Match; Idempotency-Key |
| List categories (filter chips in the UI) | `GET /api/categories` | `read` | `labels_list` | weak ETag; If-None-Match answers 304 (after the access check); Cache-Control: no-cache, private unless read is open to anyone |
| Create category | `POST /api/categories` | `modify` | `labels_create` | defines it in recipe-taxonomy.json (one commit); preview / preview_token, or expected_revision of the definitions file when no recipes are given; Idempotency-Key |
| Rename category | `PUT /api/categories/{name}` | `modify` | `labels_rename` | recipes and definitions in one commit; preview, then preview_token; Idempotency-Key |
| Delete category | `DELETE /api/categories/{name}` | `modify` | `labels_delete` | ?preview=true, then ?preview_token=; Idempotency-Key |
| Merge categories | `POST /api/categories/merge` | `modify` | `labels_merge` | preview, then preview_token; Idempotency-Key |
| Add category to a recipe | `POST /api/recipes/{id}/categories` | `modify` | `labels_assign` | edits the current file in Git; optional expected_revision / If-Match; Idempotency-Key |
| Remove category from a recipe | `DELETE /api/recipes/{id}/categories/{name}` | `modify` | `labels_unassign` | edits the current file in Git; optional ?expected_revision= / If-Match; Idempotency-Key |
| List ingredients with usage counts | `GET /api/ingredients` | `read` | `ingredients_list` | q, limit, offset |
| Find recipes using an ingredient | `GET /api/ingredients/{name}/recipes` | `read` | — | limit, offset; over MCP: recipes_search with ingredient |
| Rename an ingredient everywhere | `POST /api/ingredients/rename` | `modify` | `ingredients_rename` | rewrites the .cook files; one commit; preview, then preview_token |
| Merge ingredients everywhere | `POST /api/ingredients/merge` | `modify` | `ingredients_merge` | rewrites the .cook files; one commit; preview, then preview_token |
| Count the options of the filter menus (Home) | `GET /api/facets` | `read` | — | q, tag, tags, category, ingredient, variation, adapted_from as for the recipe list; recipes per category and per grouped tag, each menu counted without its own selection; weak ETag; If-None-Match answers 304 (after the access check); Cache-Control: no-cache, private unless read is open to anyone |
| Set the tag groups (the Home filter menus) | `PUT /api/tag-groups` | `modify` | `tag_groups_set` | replaces the whole group list in recipe-taxonomy.json (one commit); expected_revision of the definitions file, or preview / preview_token; Idempotency-Key |
| Move database-only tag/category definitions into the repository | `POST /api/taxonomy/export` | `modify` | — | one commit to recipe-taxonomy.json; preview (dry run) first; compares the rebuilt taxonomy |
| Sync / reindex from the repo | `POST /api/sync` | `modify` | `repo_sync` | body {"full": true} re-parses every file and needs the administrator role whatever access.admin says (MCP: the shared token or stdio, not a sign-in); one full sync at a time, 409 while one runs; CLI: simmer sync [--full] |
| Show sync status (footer) | `GET /api/sync/status` | `read` | `repo_sync_status` |  |
| Estimate the wait for an AI request | `GET /api/ai/status` | `read` | — | task = draft_text, draft_picture, ask, scale, weights, picture_gen or plan_suggest; median and 90th percentile of recent successful calls, cold or warm, busy; null estimates with fewer than three calls; not exposed over MCP |
| Resolve a write's outcome (pending or unknown) | `GET /api/operations/{id}` | `add` or `modify` or `remove` or `note` | `operations_get` | for whoever may change recipes (any of add, modify, remove, note); id is the operation_id / Idempotency-Key; answers from the cache, else from Git (one lookup at a time; 429 busy with Retry-After meanwhile): saved, not_saved or unknown |
| Forgejo push webhook | `POST /api/webhooks/forgejo` | signature | — | called by Forgejo (HMAC signature), not a user action; 401 before the body is read when no webhook secret is set; body at most 1 MiB (413); deliveries coalesce: while a webhook sync runs a delivery is answered at once as queued and at most one more run follows |
| MCP transport (Streamable HTTP) | `POST /mcp` | bearer | all tools | JSON-RPC 2.0 |
<!-- PARITY:END -->
