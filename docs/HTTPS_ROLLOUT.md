# Running Simmer behind an HTTPS proxy

Simmer does not speak HTTPS itself. On a home network plain HTTP is fine and nothing here is
needed. For a server reached over the internet, or wherever passwords should not travel
unencrypted, put a reverse proxy in front that terminates HTTPS, and tell Simmer about it with
four settings. With none of them set the server behaves as a plain-HTTP server.

Two ready-made starting points:

- [`deploy/compose/https-proxy/`](../deploy/compose/https-proxy/compose.yaml): Simmer and Caddy
  in containers, with the four settings filled in.
- [`deploy/Caddyfile.example`](../deploy/Caddyfile.example): a Caddy configuration for a proxy
  on the same host as a Simmer that runs as a service.

The setup screen's first step ("How this server is reached") sets the same four settings
when it is opened through the proxy.

## 1. What the server does

| Area | Behaviour |
|---|---|
| Client address | Socket peer address. `X-Forwarded-For` is used only when the peer is in `SIMMER_TRUSTED_PROXIES`, taking the right-most address that is not itself a trusted proxy. |
| Login rate limit | 8 attempts / 5 min per client address + username, 30 / 5 min per client address (an IPv6 address counts as its /64), and 20 / 15 min per username from places it has not logged in from before. Over the limit: `429` with `Retry-After`. Policy details (shared addresses, known places, invalid usernames, memory bound, startup warning) in [section 1a](#1a-login-rate-limit-policy) and [LOGIN.md](LOGIN.md#too-many-attempts). |
| HTTPS-only login | `SIMMER_REQUIRE_HTTPS_LOGIN=true`: `POST /api/login` is refused with `403` unless it came from a trusted proxy with `X-Forwarded-Proto: https`. The refusal happens before the body is read, so the password is never checked. |
| Session cookie | `simmer_session`, HttpOnly, SameSite=Strict, Path=/, 7 days, `Secure` when `SIMMER_COOKIE_SECURE=true`. |
| CSRF | Cookie-authenticated writes need `X-CSRF-Token`. With `SIMMER_PUBLIC_ORIGIN` set they also need `Origin` equal to it (or, without `Origin`, a `Referer` on it). A request with neither header is refused. The bearer token is for `/mcp` only; it does not authenticate the web API (docs/ACCESS.md). |
| Who may log in | Local accounts, and with LDAP everyone the directory accepts; with the advanced LDAP form, `SIMMER_LDAP_ALLOWED_GROUP` and/or `SIMMER_LDAP_ALLOWED_USERS` limit it to members of the group or the list (either is enough). [LOGIN.md](LOGIN.md). |
| Administrators | A local account with the role `admin`; with the advanced LDAP form also members of `SIMMER_LDAP_ADMIN_GROUP` and the names in `SIMMER_ADMIN_USERS`. `GET /api/me` shows the flag. What needs an administrator is the access group `admin` and the account and settings pages ([ACCESS.md](ACCESS.md)). The bearer token does not pass them: it is for `/mcp` only. |
| Revocation | Per-user and global session epochs in the `session_epochs` table. `POST /api/sessions/revoke {"uid": "…"}` and `POST /api/sessions/revoke-all` (an administrator's session). Logout ends the user's sessions **on every device**, because a per-user epoch cannot single out one cookie. |
| Membership re-check | Every `SIMMER_AUTHZ_RECHECK_SECS` (default 900 s) per user, cached in memory. Removal from the group or allow-list ends access at the next check. If LDAP is unreachable, a recent positive result is kept for one more interval, then writes get `503`. |
| Bearer token | Compared in constant time (both sides hashed with SHA-256, then compared byte-wise without early exit). |
| Browser security headers | Every answer: `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin` (a link out of the page carries no address of this server; requests to the server itself keep `Referer`, which the CSRF check reads when there is no `Origin`), `X-Frame-Options: DENY`. The page (`/`, in setup mode too) and the service worker `/sw.js`: `Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'`, also on their `304`. Pictures: `default-src 'none'`. Every other answer: `default-src 'none'; frame-ancestors 'none'`. With `server.frame_origins` set (sites that may show Simmer in a frame, [HOME_ASSISTANT.md](HOME_ASSISTANT.md#simmer-in-a-dashboard-panel)), the page alone (`/`, its `304`, every coding; never in setup mode) ends in `frame-ancestors 'self' <the listed origins>` instead and carries no `X-Frame-Options`; every other answer, the service worker included, stays as described. `GET /api/settings`, `GET /api/mcp/connection` and the two answers that make an MCP token: `Cache-Control: no-store`. A header a route sets itself is never replaced. Do not set these headers in the proxy as well: a second `Content-Security-Policy` is applied on top of the first, and two copies of the others can disagree. HSTS is the proxy's (section 2, step 5). |
| Compression | Simmer compresses its own answers ([section 1b](#1b-compression)), with or without a proxy. A proxy's `encode` leaves them alone and compresses only what Simmer sent as it is. |

### 1a. Login rate limit policy

Implemented in `auth::login_rate_hit`, called by `AppService::check_login_rate` before the password is checked.

- **Counted:** every login attempt, right or wrong, in fixed windows. Three buckets, checked in this order: client address
  alone (30 per 5 minutes), client address + username (8 per 5 minutes), and username across all addresses (20 per 15
  minutes). The first one over its limit answers `429 busy` with `Retry-After` (the seconds until that window ends), and the
  attempt is not counted in the buckets after it.
- **Address:** an IPv4 address as it is (an IPv4-mapped IPv6 address counts as its IPv4 address); an IPv6 address as its /64
  network, so fresh addresses from one home line are one client.
- **Known places:** the username bucket does not apply to, and does not count, an attempt from an address (IPv4 or IPv6 /64)
  the name has logged in from successfully before: the 32 most recent, each for 180 days, kept in the database
  (`user_state.login_known_address`). A stranger can keep a name refused for new places while they keep sending, and for at
  most 15 minutes after they stop; the owner still gets in from home. See [LOGIN.md](LOGIN.md#too-many-attempts).
- **Shared addresses:** when the client address is loopback (`127.0.0.1`, `::1`, or an IPv4-mapped loopback) or `unknown`, the
  per-address bucket is **not** applied. Such an address is a same-host reverse proxy that is not in `SIMMER_TRUSTED_PROXIES`, or a user
  on the host itself, and many people share it; counting them together would let one person (or a typo loop) lock everyone out.
  The per-username bucket still applies, so password guessing against one account stays limited to 8 tries per 5 minutes from
  that address, but it is then shared by everyone behind the proxy.
- **Invalid usernames:** a username that is not a valid uid (empty, too long, characters outside the uid alphabet) is counted
  under one shared key, `<invalid>`, per address. Arbitrary strings therefore cannot create new entries.
- **Memory bound:** at most 10,000 keys, each an address key (capped at 64 characters), a valid uid, or both. At the cap, expired
  windows are dropped first, then the oldest window that is still below its limit; a window at its limit is never
  dropped, and when every window is at its limit a new key is refused with `429`. The map stays well below a few MiB whatever the clients send.
- **Startup warning:** `simmer serve` logs `CONFIGURATION WARNING` at error level when `SIMMER_TRUSTED_PROXIES` is empty
  and either `SIMMER_BIND` is a loopback address (only a same-host proxy can reach it) or `SIMMER_PUBLIC_ORIGIN` is set (it is presumably
  behind a proxy). In that state every client has the proxy's address, `X-Forwarded-For` is ignored, the limiter can only
  count per username, and logs show the proxy. Fix: set `SIMMER_TRUSTED_PROXIES` to the proxy's address (`127.0.0.1,::1` for a
  proxy on the same host).
- **Policy for a same-host proxy:** list it in `SIMMER_TRUSTED_PROXIES`. The client address then comes from `X-Forwarded-For`
  (right-most untrusted entry), and both buckets work per real client. Without it, the server still works and cannot lock
  everyone out, but the limits are weaker as described above.

### 1b. Compression

Simmer compresses what it sends, so a deployment without a proxy (the `single` and `postgres`
compose examples, `simmer serve` on a home network) gets the savings too: the 40 KB answer of
`GET /api/recipes?limit=50` goes out as about 5 KB.

- **The web UI's page and files** (`/` and `/assets/*`): text files of 1 KiB or more are built
  into the program three times, as they are, gzip-compressed and Brotli-compressed, when the
  program is compiled. Simmer sends the copy the browser's `Accept-Encoding` prefers (Brotli,
  then gzip) with `Content-Encoding` and `Vary: Accept-Encoding`; no CPU is spent per request.
  Each copy has its own `ETag` (`"<hash>"`, `"<hash>-gz"`, `"<hash>-br"`), so revalidation (`304`)
  works for each of them. The page (`/`) is sent with `Cache-Control: no-cache`, so the browser
  asks again on every load and gets a `304` when nothing changed. It links its scripts and styles
  at `/assets/v/<version>/...`, where `<version>` changes with every build that changes a file;
  those answers carry `Cache-Control: public, max-age=31536000, immutable`, so a repeat visit
  loads them from the browser's cache without a request. Another version is answered `404` (an
  old build's files are not kept): a page left open across an upgrade says so when it needs a
  part it had not loaded yet, and offers to reload. The plain addresses (`/assets/<file>`) keep
  `Cache-Control: no-cache`. A proxy in front must pass these headers through unchanged.
  `GET /sw.js`, the service worker of the lists without a connection
  ([SHOPPING_LISTS.md](SHOPPING_LISTS.md) section 8a), is sent the same way, with
  `Cache-Control: no-cache`: a proxy must not cache it, or a new build's worker is found late.
  A browser registers it only over https with a certificate it trusts.
- **API, `/mcp` and other dynamic answers** of 1 KiB or more: compressed on the fly with zstd,
  Brotli or gzip (the client's preference; zstd first when it ties) at the fastest level, which
  costs well under 0.1 ms for a 40 KB answer. The choice and the measurements are in
  `src/routes/compression.rs`.
  The JSON index endpoints send weak validators (`ETag: W/"…"`), which the plain and the
  compressed body share, and `304` answers are never encoded ([MCP.md](MCP.md#conditional-reads-etag-and-304)).
- **Not compressed:** recipe pictures (`/images/*`), downloads (the export and backup zips, and
  anything sent with `Content-Disposition: attachment`), other already-compressed types,
  Server-Sent Events, answers under 1 KiB, and anything that carries `Content-Encoding` already.
- A request that refuses every coding including the uncompressed one (`Accept-Encoding:
  identity;q=0` alone) is answered `406`.

**With a proxy in front.** The shipped Caddyfiles keep `encode zstd gzip`. Caddy does not
encode an answer that already has `Content-Encoding`, so Simmer's compressed answers pass
through unchanged, `ETag` included. What Simmer sends uncompressed (small answers, pictures,
an asset for a client that accepts only zstd) Caddy may still compress by its own rules; it
then marks the `ETag` (`"<hash>-zstd"`) and removes the mark from `If-None-Match` again, so
`304`s keep working. Another proxy (nginx `gzip on`, Traefik `compress`) also leaves encoded
answers alone. Turning compression off in the proxy is fine too.

The Caddyfiles also set `transport http { compression off }` on `reverse_proxy`. Without
it, Caddy asks Simmer for gzip whenever a client sends no `Accept-Encoding`, unpacks the
answer and passes the plain body on, still labelled with the gzip copy's `ETag`. That works
but is wrong and costs CPU in the proxy. With the line, Caddy passes the client's own
`Accept-Encoding` to Simmer. All of this was checked against `caddy:2` with the shipped settings.

Revocation endpoints are not MCP tools: they act on human web sessions, and MCP clients all
share the one bearer token. Giving an LLM agent a tool that logs people out adds risk without
a use case; an administrator calls the HTTP endpoint from a logged-in session.

### The `session_epochs` table is operational state

Unlike the recipe tables it cannot be rebuilt from Git. **Rebuilding or recreating the
database logs everyone out.** That is deliberate: the global epoch is set to a random value
by the migration (and re-created randomly if the row ever goes missing), so cookies issued
against an older database never match. The alternative, treating a missing global row as 0,
would make a database rebuild silently forget every per-user revocation and accept revoked
cookies again. A missing per-user row means epoch 0, which is safe because the random global

## 2. Steps

Do these before anyone types a password that matters into the login form.

1. **Choose the name** people will type (`recipes.example.org` below) and decide how the proxy
   gets its certificate. A public name with ports 80 and 443 reachable gets one from Let's
   Encrypt without further work in Caddy. A name that must stay private can get a publicly
   trusted certificate through the ACME DNS-01 challenge, which needs no public address
   record (`deploy/Caddyfile.example` is written that way), or a certificate of the proxy's own
   authority (`tls internal` in Caddy), which each device must be told to trust.
2. **Install the proxy** and point it at Simmer's port. The proxy must set `X-Forwarded-For`
   and `X-Forwarded-Proto` and must not pass on such headers sent by a client. Check that it
   obtained a certificate.
3. **Tell Simmer**, in the place its settings live (`/etc/simmer/env` under the systemd unit,
   the `environment:` of a compose file, or the same keys in `config.toml`; an administrator
   can also change them on the settings page):

   ```
   SIMMER_BIND=127.0.0.1:8080
   SIMMER_PUBLIC_ORIGIN=https://recipes.example.org
   SIMMER_COOKIE_SECURE=true
   SIMMER_TRUSTED_PROXIES=127.0.0.1,::1
   SIMMER_REQUIRE_HTTPS_LOGIN=true
   ```

   - `SIMMER_BIND=127.0.0.1:8080` is for a proxy on the same host: Simmer then listens on
     loopback only, and port 8080 is no longer reachable from other machines. In containers,
     publish no port for Simmer instead and leave the listen address alone.
   - `SIMMER_TRUSTED_PROXIES` is the address Simmer sees the proxy coming from: loopback for a
     proxy on the same host, the proxy's address on the container network otherwise.
   - Under the systemd unit do not edit `simmer.service` (the release scripts replace it);
     values in the env file override the unit's `Environment=` lines.

   The server refuses to start if these do not fit together (`SIMMER_COOKIE_SECURE=true`
   without an `https://` `SIMMER_PUBLIC_ORIGIN`; `SIMMER_REQUIRE_HTTPS_LOGIN=true` without
   `SIMMER_TRUSTED_PROXIES` or with an `http://` `SIMMER_PUBLIC_ORIGIN`). Restart and read the
   start-up log for lines that begin `CONFIGURATION WARNING`. `simmer check-config` shows what
   the server understood.
4. **Update bookmarks and MCP clients** to the `https://` address.
5. **Only after the checks below**, consider switching on HSTS in the proxy. Browsers remember
   it and will then refuse plain HTTP for that name.

## 3. Checks afterwards

- `https://recipes.example.org/health` answers `{"status":"ok",…}` without a certificate warning.
- With `deploy/Caddyfile.example`: `curl -s -o /dev/null -w '%{http_code}' -X POST http://recipes.example.org/api/login`
  prints `403` (the proxy refuses API calls on port 80 and redirects pages to HTTPS).
- With a proxy on the same host: from another machine, `curl -s --max-time 3 http://<server address>:8080/health`
  fails to connect, and on the server `ss -ltnp | grep 8080` shows `127.0.0.1:8080` only.
- Log in through the `https://` address; the browser shows the cookie `simmer_session` with
  `Secure`, `HttpOnly` and `SameSite=Strict`. Create or edit a test recipe.
- On the server, a direct login is refused:
  `curl -s -X POST http://127.0.0.1:8080/api/login -H 'content-type: application/json' -d '{"uid":"x","password":"x"}'`
  answers `403`.
- Rate limit: nine wrong logins for one name from one device answer `429`; another device is
  not blocked, which shows that the forwarded address is used.

## 4. Going back to plain HTTP

1. Remove `SIMMER_PUBLIC_ORIGIN`, `SIMMER_COOKIE_SECURE`, `SIMMER_TRUSTED_PROXIES` and
   `SIMMER_REQUIRE_HTTPS_LOGIN`, and set `SIMMER_BIND=0.0.0.0:8080` (or remove it). Restart.
2. Stop the proxy or leave it running; the server no longer depends on it.
3. Users log in once more over `http://`: a `Secure` cookie is not sent over HTTP.
4. If HSTS was switched on, browsers keep insisting on HTTPS for that name until `max-age`
   runs out; the plain-HTTP site must then be reached by address or under another name.

## 5. Limits

- Only `X-Forwarded-For` and `X-Forwarded-Proto` are read; the RFC 7239 `Forwarded` header and
  `X-Real-IP` are ignored.
- The compose example with Caddy is part of the image test only as far as the image goes; a
  certificate from a public authority has not been obtained with these files by this project.
