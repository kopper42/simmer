# Login: local accounts and LDAP

Who a person is when they log in. What a logged-in person may do is in
[docs/ACCESS.md](ACCESS.md). The settings named here are in [docs/SETTINGS.md](SETTINGS.md).

There are two ways to log in, and either can be on without the other:

- **Local accounts** (`[auth.local] enabled`, on by default): names and passwords kept by this
  server.
- **LDAP** (`[auth.ldap]`): names and passwords kept by a directory, in a simple or an advanced
  form.

Login is possible when at least one of them is on and the server has a session secret
(section 5). `simmer check-config` shows what is on (section 6).

## 1. Local accounts

An account has a name, a password and a role (`user` or `admin`).

- **Names** follow the rules of an LDAP uid: 1 to 64 letters, digits, dots, underscores or
  hyphens. They compare without case: `Uma` and `uma` are one account.
- **Passwords** are at least 8 characters (and at most 1024 bytes). The server stores an
  Argon2id hash in the standard PHC string form, never the password:
  `$argon2id$v=19$m=19456,t=2,p=1$<salt>$<hash>` (19 MiB of memory, 2 passes, 1 lane, a
  random 16-byte salt for every password, a 32-byte hash). A password is checked with the
  settings inside its own hash, in constant time, off the server's request threads, at most
  four at a time. Neither a password nor a hash is ever written to the log or sent to a
  client.
- **Where they are kept**: in the database, with the users' colour themes: table
  `user_state.accounts` on PostgreSQL, `user_state_accounts` on SQLite. They are not part of
  the index: a rebuild of the index (`DROP SCHEMA public`, `scripts/rebuild-index.sh`) leaves
  them alone. They are not in the recipes repository either, so back them up:
  `simmer export-user-state` (section 7).

### The administrator named `admin`

The account named `admin` is the fallback administrator.

- The name is reserved. A directory user called `admin` can never log in, whether or not the
  local account exists and whether or not local accounts are on.
- It is always an administrator and cannot be removed. Its password can be changed.
- The setup screen makes it, with the password typed there. Without the screen, a password
  file makes it: with `SIMMER_ADMIN_PASSWORD_FILE` (or `admin_password_file` under
  `[auth.local]`) naming a file that holds the password on one line, the server creates the
  account at its start when it does not exist, and leaves an existing account alone
  ([SETTINGS.md](SETTINGS.md)).
- `simmer set-admin-password` creates it, or gives it a new password:

  ```
  simmer set-admin-password            # asks twice, without showing what is typed
  echo 'the new password' | simmer set-admin-password    # reads one line when not on a terminal
  ```

  The command needs only the database (the same settings as the server: `--data-dir`,
  `--config`, the variables). It works while the server runs and when nobody can log in. Run it
  as the user the server runs as. It ends the account's open sessions.

  The command has to find the server's settings, so how it is started depends on the
  installation:

  | Installation | Command |
  |---|---|
  | A systemd service (a release installed with `simmer-install-release`) | `sudo simmer-admin set-admin-password` |
  | A container | `docker exec -it <container> simmer set-admin-password` |
  | Started by hand | `simmer set-admin-password`, with the same flags and variables as the server |

  `simmer-admin` loads the service's settings and switches to the service's user
  ([OPERATIONS.md](OPERATIONS.md), section 8). A plain `simmer set-admin-password` on such a
  host has none of those settings; when it finds no data in the default place it stops and
  says so, before it asks for anything.

### Rules

- The last administrator among the local accounts cannot be removed or made a user. Make
  another account an administrator first.
- Changing an account's password or role, and removing it, ends that account's sessions on
  every device. Creating an account ends the sessions of a directory user of the same name
  (section 3).
- When a user changes their own password, their other sessions end and the browser they used
  gets a new one.

### Endpoints

| Endpoint | Who | What |
|---|---|---|
| `GET /api/accounts` | administrator | `{"accounts": [{"name", "role", "created_at", "updated_at"}]}`; never a hash |
| `POST /api/accounts` | administrator | body `{"name", "password", "role"}`; 201 with the account; 409 when the name is taken |
| `PUT /api/accounts/{name}/role` | administrator | body `{"role"}`; 409 for the last administrator and for `admin` |
| `PUT /api/accounts/{name}/password` | administrator | body `{"password"}` |
| `DELETE /api/accounts/{name}` | administrator | 409 for the last administrator and for `admin` |
| `PUT /api/me/password` | any logged-in local user | body `{"old_password", "new_password"}`; 403 when the old password is wrong; 409 for an LDAP user; answers `{"ok", "csrf"}` with a new session cookie |

The five administration endpoints are in the access group `admin` (docs/ACCESS.md) and also
ask for an administrator themselves: with `access.admin = "user"` an ordinary user still
cannot manage accounts, because a user who could give out roles could make themselves an
administrator. An administrator from LDAP may manage the local accounts too. With
`[auth.local] enabled = false` they answer 403 `local_accounts_off`.

Wrong passwords at `POST /api/login` and at `PUT /api/me/password` are counted by the same
limit, described in the next section.

### Too many attempts

Every login attempt counts, right or wrong, before the password is checked. The same rules
hold for local accounts and directory users; the name is counted in lowercase. The address
is the client's address as the server sees it (behind a proxy listed in
`SIMMER_TRUSTED_PROXIES`, the forwarded one). An IPv4 address counts on its own. An IPv6
address counts as its /64 network, because one home line has a whole /64 and could send every
attempt from a new address.

| Limit | Attempts | Window |
|---|---|---|
| One address | 30 | 5 minutes. Not for loopback or an unknown address, which many people may share |
| One address and one name | 8 | 5 minutes. Two people behind one address each have their own |
| One name, from every address together | 20 | 15 minutes. Not for a place the name has logged in from before (below) |

Over a limit the answer is `429 busy` at once, with `Retry-After`: the seconds until the window
of that limit ends, never more than the window. The message is the same for every limit and
does not say whether the name exists. An attempt one limit refuses is not counted in the
limits after it, so an address that is refused does not use up the name for other places.
A window starts with its first attempt and ends exactly its length later.

The server remembers at most 10,000 of these counts. When the table is full, ended windows are
dropped first, then the oldest count still below its limit. A count at its limit is never
dropped, since that would lift a refusal. If every count in the table is at its limit, an
attempt that needs a new count is refused until the first one ends: at most 15 minutes after
the sender stops.

**Places a name has logged in from.** After a successful login the server remembers the
address (the IPv4 address, or the IPv6 /64) for that name: the 32 most recent ones, each for
180 days after its last login. An attempt from such a place is not under the limit per name
and is not counted in it. So a stranger who keeps sending wrong passwords can keep a name
refused for new places, but the owner still logs in from home. When the stranger stops, the
name is free again at the latest 15 minutes later. The limit per name allows at most 1,920
guesses a day against one name (20 in each of 96 windows).

From a new place during such an attack, the name stays refused there. What helps:

- Log in from a place the name has used before: at home, or through a VPN into the home
  network.
- Wait until 15 minutes after the attempts stop.
- `simmer set-admin-password` on the server gives `admin` a new password and ends its
  sessions, but it does not lift the limit on new places: use it when the password may be
  known to the stranger, together with one of the two above.

A loopback or unknown address is remembered like any other. Every client of a same-host proxy
that is not in `SIMMER_TRUSTED_PROXIES` has that address; an attempt from it is still under
the limit of 8 per address and name. Set `SIMMER_TRUSTED_PROXIES` (the server warns at start
when it is missing).

The remembered places are addresses of people. They are kept in the database
(`user_state.login_known_address`; on SQLite `user_state_login_known_address`), survive a
restart and a rebuild of the index, and go with an account when it is removed. No API shows
them, and no backup or export of the accounts (`simmer export-user-state`, the backup archive)
holds them. The counts themselves are in memory and start again at a restart.

## 2. LDAP

StartTLS is always used. `auth.ldap.tls_ca` names the CA certificate; without it the system's
trusted certificates are used.

**The CA file is read when the settings are loaded**, not at each login: when the server starts,
and when a settings change touches the directory settings (`url`, `bind_dn`, `bind_password`,
`tls_ca`, `user_base`, `user_filter`). After replacing the CA file at the same path (a rotated
CA), restart the server, or point `tls_ca` at the new file with a settings change; until then
the server keeps the CA it read. A CA file that is missing or is not a PEM certificate does not
stop the server from starting: it is logged when the settings are loaded, and every LDAP login
and membership re-check fails as "cannot reach the login directory right now" until the file is
fixed and the settings are loaded again.

**Connections.** A login with the advanced method opens two connections: one bound as the
service account for the user search and the group checks, and one to bind as the user with the
password typed. The user's bind never happens on the service account's connection, and no
connection is kept after the login or shared between two logins. A membership re-check opens one
(the service account's). The simple method opens one per login.

**Time limits.** Each step (the connection with its StartTLS or TLS handshake, each bind, each
search) may take at most 10 seconds. A directory that does not answer in time, or that closes
the connection halfway, is treated as unreachable: the login answers "cannot reach the login
directory right now" (or "cannot check Simmer access right now" for the group checks), never
"invalid username or password" and never a login, and an open session's re-check keeps a recent
positive answer for one more `auth.recheck_secs` before it fails.

### Simple: the address and a name pattern

```toml
[auth.ldap]
url = "ldap://ldap.example.org:389"
name_pattern = "uid={name},ou=users,dc=example,dc=org"   # or "{name}@example.org" (Active Directory)
```

The server puts the name typed at login into the pattern and binds as that, with the password
typed. There is no service account and no search.

- Everyone the directory accepts is a `user`.
- Nobody from the directory is an administrator. The administrator is a local account.
- An open session is not checked against the directory again: there is no service account
  to ask with. Someone removed from the directory, or whose password was changed there, keeps
  their session until it expires, up to 7 days after the login
  ([When a directory user loses access](#when-a-directory-user-loses-access)).
- The name must pass the uid rules (section 1) before anything is sent. In a pattern that is a
  distinguished name the name is also escaped as a DN attribute value (RFC 4514), so it can
  never add or leave a component. The name of the session is the typed name in lowercase.
- `allowed_group`, `allowed_users`, `admin_group` and `auth.admin_users` are not used; they
  need the service account. `check-config` names the ones that are set and ignored.

### Advanced: a service account

```toml
[auth.ldap]
url = "ldap://ldap.example.org:389"
bind_dn = "uid=simmer,ou=services,dc=example,dc=org"
bind_password_file = "/data/secrets/ldap-bind-password"
user_base = "ou=users,dc=example,dc=org"
user_filter = "(&(objectClass=posixAccount)(uid=%s))"     # the query a user must match
allowed_group = "cn=recipes,ou=groups,dc=example,dc=org"  # optional
admin_group = "cn=recipe-admins,ou=groups,dc=example,dc=org"  # optional
```

This is what the server did before the simple form existed, and every setting means what it
meant: the server binds as the service account, searches `user_base` with `user_filter` for
exactly one entry, then binds as that entry with the password typed. `allowed_group` and
`allowed_users` say who may log in (everyone the search finds, when neither is set);
`admin_group` and `auth.admin_users` say who is an administrator. An open session's access is
decided again every `auth.recheck_secs`; the directory itself is asked again only when
`allowed_group` or `admin_group` is set (see below).

The service account's password switches this form on. When it and `name_pattern` are both set,
the advanced form is used, the pattern is ignored, and `check-config` says so.

### When a directory user loses access

A session is a signed cookie that lasts 7 days from the login; it is not made longer by use.
The password is checked at the login only. What the server checks again while a directory
user's session is open depends on the method:

| Method and settings | Checked again during the session |
|---|---|
| Simple (`name_pattern`) | nothing: the session lasts until it expires or is ended |
| Advanced, no `allowed_group`, `allowed_users`, `admin_group` or `auth.admin_users` | nothing: everyone the search found at the login keeps the session |
| Advanced with `allowed_users` and/or `auth.admin_users` only | the names on those lists, every `auth.recheck_secs` (default 900); the directory is not asked, so a user removed from the directory but still on `allowed_users` keeps the session |
| Advanced with `allowed_group` or `admin_group` | the directory, every `auth.recheck_secs`: a user it no longer finds, or who left the allowed group, is logged out at the next request after that; a user who left the admin group loses the administrator role |

A password changed or an account locked in the directory does not end an open session in any
of these cases. Where nothing is checked again, a user removed from the directory keeps
access for up to 7 days. These end the sessions earlier:

- an administrator ends the user's sessions (Library, or `POST /api/sessions/revoke` with
  `{"uid": "..."}`), or everyone's (`POST /api/sessions/revoke-all`);
- the user logs out (that ends their sessions on every device);
- a local account of the same name is created (section 3);
- LDAP login is switched off;
- a new session secret (section 5) logs everybody out, and so does rebuilding the database
  ([OPERATIONS.md](OPERATIONS.md#6-rollback-and-the-database)).

So when someone leaves, remove them from the directory **and** end their sessions in Simmer.

## 3. A name that exists in both

A local account wins. A name that has a local account is checked against that account only:
a wrong password is a refusal, and the name is never sent to the directory. This keeps the
fallback administrator, and every other local account, from being shadowed by a directory
entry of the same name.

- Creating a local account ends the sessions of the directory user of that name.
- Removing the local account gives the name back to the directory.
- With local accounts on, every login attempt costs one password hash, also for a name without
  an account (it is checked against a dummy hash). The time an attempt takes does not tell
  which names have a local account.
- When the accounts cannot be read (the database is down) a login fails with 503. It is not
  passed on to the directory.

A session records whether it belongs to a local account or a directory user and is checked
against its own kind only: a local session against the accounts table on every request (so a
role is never older than the table), a directory session against the directory's rules. A
session cookie from before local accounts existed is a directory user's.

## 4. What the web UI is told

`GET /api/me` (docs/ACCESS.md has the rest):

```json
{
  "uid": "uma", "csrf": "...", "admin": false,
  "local": true,
  "login": { "local": true, "ldap": false },
  "access": { "login": true, "...": "..." }
}
```

- `local`: the logged-in account is a local one, so "Change password" (`PUT /api/me/password`)
  applies to it. `false` for an LDAP user and for a visitor.
- `login.local`, `login.ldap`: the login methods that work on this server. `access.login` is
  true when one of them does.

`POST /api/login` answers `{"uid", "csrf", "admin", "local"}`.

## 5. The session secret

Session cookies are signed with a secret. `auth.session_secret_file` (or
`SIMMER_SESSION_SECRET`) names one; it always wins. When none is configured and a login method
is on, `simmer serve` makes one on its first start: `<data directory>/secrets/session-secret`,
32 random bytes as 64 hex digits, readable by the server's user only (mode 600, in a directory
of mode 700). It is made once and read on every later start, so sessions survive a restart.
Deleting the file logs everybody out at the next start. Several servers that share one
database need the same secret: configure it.

## 6. Checking the settings

`simmer check-config` contacts nothing and creates nothing. It prints:

```
What is on:
  login (local accounts)       on
  login (LDAP)                 on
  ...

Login:
  session secret               automatic, kept in /data/secrets/session-secret
  local accounts               on (the fallback administrator is the account named admin: `simmer set-admin-password`)
  LDAP method                  simple (the server binds directly as the user: auth.ldap.name_pattern; everyone the directory accepts is a user)
  login possible               yes
```

Warnings name: both LDAP forms set (the advanced one is used); settings of the advanced form
that the simple form ignores; an LDAP address with neither form; and no login method at all
(the server still starts, and nobody can log in).

## 7. Backup

`simmer export-user-state` writes the accounts:

```json
{ "format": "recipe-server-user-state", "version": 3, "exported_at": "...",
  "accounts": [ { "name": "admin", "password_hash": "$argon2id$...", "role": "admin", "created_at": "...", "updated_at": "..." } ] }
```

The file holds hashes, never passwords; keep it as private as a password file all the same.
`simmer import-user-state FILE` puts them back: an account in the file replaces the stored
account of the same name (its sessions end), other accounts are kept, and a file with an
invalid row changes nothing. Older files still import: a version 1 file (from before the accounts) has none, and the
`user_preferences` of a version 1 or 2 file (colour themes once saved on the server) are
ignored, since the theme is now kept by each browser.
A hash must be Argon2id; other settings than this server's are accepted up to 1 GiB of memory,
16 passes and 16 lanes.
