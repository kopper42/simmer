# Security

## Reporting a problem

Please report a security problem privately, not in a public issue:

- through GitHub's private reporting: the **"Report a vulnerability"** button on the
  [Security tab](https://github.com/kopper42/simmer/security) of the repository, or
- by email to **simmer@koppertoolworks.com**, if you cannot use GitHub or the button is not
  there.

Say which version you run (`simmer --version`), how it is installed (compose, `docker run`,
from source), how the server is reached (directly, or behind a proxy), and how to reproduce
the problem. Do not include real passwords or tokens.
Simmer is maintained by one person, and only the newest release gets fixes.

## The security model in short

- **Who may do what** is set by access groups and levels, with three presets. Every endpoint
  names its group, and one gate checks it. The administration features can never be opened to
  people who are not logged in. [docs/ACCESS.md](docs/ACCESS.md).
- **Login** is by local accounts (passwords stored as Argon2id hashes) or an LDAP directory.
  Sessions are signed cookies (`HttpOnly`, `SameSite=Strict`); requests that change something
  need a CSRF token; login attempts are rate limited; sessions can be ended.
  [docs/LOGIN.md](docs/LOGIN.md).
- **Plain HTTP is the default**, which suits a home network. Passwords then travel
  unencrypted. For anything reached over the internet, put an HTTPS proxy in front and switch
  on the settings that tie the server to it. [docs/HTTPS_ROLLOUT.md](docs/HTTPS_ROLLOUT.md).
- **A new server is closed until it is set up.** It serves only the setup screen, which needs
  a one-time code from the server's log. [docs/SETUP_API.md](docs/SETUP_API.md).
- **The MCP endpoint is off by default.** When on, it needs an access token, which works on
  `/mcp` only and gives full access to the collection within the chosen mode (read-only or
  read-write). All MCP clients that use it share that one token. Optionally, people can sign
  in with an OIDC provider of your own as well, each with their own rights.
  [docs/MCP.md](docs/MCP.md#sign-in-with-an-oidc-provider).
- **Secrets** are never written into the config file; it names files that hold them.
  `simmer check-config` hides them. A session secret, MCP token or webhook secret of fewer
  than 32 characters stops the start (`openssl rand -hex 32` makes a good one). Wrong tokens
  at `/mcp` are limited per client address (429 after 10 a minute); the right token always
  gets in.
- **Browser protection.** The page runs under a strict `Content-Security-Policy` (scripts and
  styles from the server only, no inline code, no plugins) and cannot be framed, unless an
  administrator names the sites that may (`server.frame_origins`: then those sites alone may
  frame the page); every answer sends `X-Content-Type-Options: nosniff` and
  `Referrer-Policy: same-origin`, every answer but such a page `X-Frame-Options: DENY`, and the answers that carry the MCP token or the settings are never
  stored. Session cookies are `SameSite=Strict` and every change needs a CSRF token.
  [docs/HTTPS_ROLLOUT.md](docs/HTTPS_ROLLOUT.md#1-what-the-server-does).
- **Load.** Requests in flight are limited (256, of which 64 without a session), so a flood
  of anonymous requests cannot lock out people who are logged in; ordinary requests have a
  30-second timeout, a request head must arrive within 10 seconds, and open connections are
  capped. Numbers and what a proxy should add:
  [docs/OPERATIONS.md](docs/OPERATIONS.md#22-limits-and-overload). The limits are per server,
  not per client address: a server reachable from the internet needs a proxy that limits each
  address.
- **Fetching web pages for drafts** refuses private, loopback and link-local addresses unless
  a setting allows them. [docs/DRAFTS.md](docs/DRAFTS.md#safety-rules-for-fetching-pages).
- **Trust boundary of the repository.** Anyone with push access to the recipes repository can
  change recipes and can write commits the server accepts as its own records.
  [docs/MCP.md](docs/MCP.md#writes-revisions-idempotency-outcomes).

The server opens no connections except the ones you configure: a git server, an AI endpoint, a
directory, and the pages and videos you ask it to read.

## Known limitations

These are known and not fixed yet. None needs more than the access it names.

- **Without `PUBLIC_ORIGIN`, any `Host` is accepted.** The check that stops DNS rebinding is
  active only when `PUBLIC_ORIGIN` is set; set it whenever a proxy or a fixed address is in
  front of the server.
- **A stranger can keep a login name refused for new places.** Login attempts are limited per
  address and per name ([docs/LOGIN.md](docs/LOGIN.md#too-many-attempts)). Whoever keeps
  sending wrong passwords for a name keeps that name refused from every place it has not
  logged in from before, until 15 minutes after they stop; places it has logged in from are
  not affected. Changing the password (`simmer set-admin-password` for `admin`) does not lift
  this; log in from a known place or wait.
- **The login limit has room for 10,000 counts.** An IPv6 address counts as its /64, but
  someone with a /48 has 65,536 /64 networks, more than the table holds. A count at its limit
  is never dropped to make room, so they cannot lift their own refusal this way. But when the
  table is full of counts at their limit, a login from an address not yet in the table is
  refused until the first count ends: at most 15 minutes after the sender stops. Places that
  are already counted are not affected.
- **Programs the server starts inherit its environment.** Git, ssh and the other helper
  programs (yt-dlp excepted) see every environment variable of the server, secrets given as
  `SIMMER_*` variables included. Keep secrets in the files the settings name, not in
  environment variables, where a hook could read them. ssh is started with `-F /dev/null`,
  so no ssh configuration file applies, and every git command ignores the service account's
  git configuration (`~/.gitconfig`); the system's (`/etc/gitconfig`) is still read.
- **Names from the repository reach the log unescaped.** A file or folder name with a line
  break in it can add a line of its own to the server's log, which administrators read in
  Settings, Logs. Only someone with push access to the recipes repository can do this.
- **Release files and images are not signed.** `SHA256SUMS` and the image digest show that a
  download is complete and unchanged, not who made it: they are only as trustworthy as the
  GitHub repository and the image registry they come from.
- **File names with quotes, semicolons or line breaks** in the recipes repository are indexed;
  downloads quote them safely. Only someone with push access can create them.
- **A directory user's session can outlast their directory account.** With the simple LDAP
  method (and with the advanced one when no group is set) an open session is not checked
  against the directory again, so someone removed there keeps access until the session
  expires, up to 7 days after the login. End their sessions in Simmer as well
  ([docs/LOGIN.md](docs/LOGIN.md#when-a-directory-user-loses-access)).
- **Two routes answer everyone, also with `access.preset = "private"`.** `GET /api/version`
  and `GET /api/me` tell a visitor without a login the release and commit, the recipe
  repository's name and branch, the access levels, the login methods and the MCP mode, and
  which features are on. Keep the server away from people who should not know this
  ([docs/ACCESS.md](docs/ACCESS.md#what-anyone-can-read)).
