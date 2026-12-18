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
  `simmer check-config` hides them.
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
- **Programs the server starts inherit its environment.** Git, ssh and the other helper
  programs (yt-dlp excepted) see every environment variable of the server, secrets given as
  `SIMMER_*` variables included. Keep secrets in the files the settings name, not in
  environment variables, where a hook or an ssh configuration could read them.
- **Names from the repository reach the log unescaped.** A file or folder name with a line
  break in it can add a line of its own to the server's log, which administrators read in
  Settings, Logs. Only someone with push access to the recipes repository can do this.
- **Release files and images are not signed.** `SHA256SUMS` and the image digest show that a
  download is complete and unchanged, not who made it: they are only as trustworthy as the
  GitHub repository and the image registry they come from.
- **The web pages send no `Content-Security-Policy` or frame protection** yet (pictures do).
  Session cookies are `SameSite=Strict` and every change needs a CSRF token.
- **File names with quotes, semicolons or line breaks** in the recipes repository are indexed;
  downloads quote them safely. Only someone with push access can create them.
