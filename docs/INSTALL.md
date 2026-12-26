# Installing, running and upgrading Simmer

Three ways of running it are supported. All three are the same program with the same settings.

| Way | For | Section |
|---|---|---|
| Containers with compose | a desktop, a small server; with PostgreSQL; behind an HTTPS proxy. Start here. | [1](#1-compose) |
| One container with `docker run` | a NAS screen, or a machine without compose | [2](#2-one-container) |
| The program itself after a git clone | a Linux machine without containers | [3](#3-bare-metal-after-a-git-clone-linux) |

These instructions belong to release **0.1.0-rc.10**. The image is `ghcr.io/kopper42/simmer:0.1.0-rc.10`
and the files below are downloaded from the tag `v0.1.0-rc.10`, so the instructions, the compose
files and the image always match. [The releases page](https://github.com/kopper42/simmer/releases)
lists newer ones; each has its own copy of this file.

One rule holds for all of them: **the server starts with nothing configured and keeps everything
it writes in one directory, the data directory** (`/data` in a container). With nothing set it
keeps a SQLite database and a git repository for the recipes there. Every setting is optional
and can be given as a variable `SIMMER_<NAME>` or in `<data directory>/config.toml`
([SETTINGS.md](SETTINGS.md) lists them; `simmer check-config` prints what the server understood).

## Limits

- **The data directory must be on a local disk.** Never put it on a network share (NFS, SMB/CIFS),
  and that includes a NAS folder that is itself mounted from another machine. SQLite and git
  rely on file locking that such shares do not provide reliably; the result is a damaged
  database or repository. A folder on the NAS's own disks is fine.
- **Bare metal means Linux.** The program reads `/proc` and uses Unix signals and file
  ownership. On Windows and macOS, run the container (Docker Desktop, Podman).
- **The published image is for amd64 (x86-64) only.** The `Dockerfile` also builds for arm64,
  but no arm64 image is published and none has been tested.
- **NAS systems are covered by the standard image and the compose files, not tested one by
  one.** The image is tested with Docker and with rootless Podman, on amd64; anything that
  runs standard container images that way should work. What a NAS screen needs is in
  [section 2](#on-a-nas).
- **The server does not speak HTTPS itself.** At home plain HTTP is fine. For a server reached
  over the internet, put a proxy in front ([section 1](#1-compose)).
- **Nothing is updated automatically and the server never asks the internet whether a newer
  version exists.** The only connections it opens are the ones you configure: a git server,
  an AI endpoint, a directory (LDAP), and the web pages and videos you ask it to read. You
  upgrade by running a newer image or program ([section 5](#5-upgrading)).

## 1. Compose

Each example is one directory under [`deploy/compose/`](../deploy/compose/) with a commented
`compose.yaml`:

| Directory | What it is |
|---|---|
| [`single/`](../deploy/compose/single/compose.yaml) | One container and a named volume. Reachable from this computer only until you say otherwise. Start here. |
| [`postgres/`](../deploy/compose/postgres/compose.yaml) | The same with PostgreSQL in a second container. The database password is a file secret, never a variable. |
| [`https-proxy/`](../deploy/compose/https-proxy/compose.yaml) | Behind Caddy, which obtains certificates by itself. The four settings a proxy needs are set; the file's first comment says what to do if you already run a proxy. Anyone who reaches the name can read the recipes and the export unless `access.preset` is `private` (the file says how). |

You need Docker with its compose plugin (`docker compose version` answers), or Podman with
`podman compose`. No clone and no build: make a directory, download the example into it,
start it.

```bash
mkdir simmer && cd simmer
curl -fsSLO https://raw.githubusercontent.com/kopper42/simmer/v0.1.0-rc.10/deploy/compose/single/compose.yaml
docker compose up -d
docker compose logs simmer | grep 'setup code'
```

Then open <http://localhost:8080> and finish the setup screen (below). For the other two
examples, download `postgres/compose.yaml` or `https-proxy/compose.yaml` the same way and read
the comment at its top before the first start: `postgres/` needs two secret files that you
make, `https-proxy/` also needs `Caddyfile` and `.env.example` from its directory.

**A PostgreSQL server on another computer.** The database address can point at any
PostgreSQL server (`postgres://user:password@host/database`). Add `sslmode` to it: an address
without it means `prefer`, which **never guarantees encryption** (it falls back to a plain
connection when the server offers no TLS, and sends the password in clear text then). Use
`?sslmode=require` (always encrypted, the server's certificate not checked) or, better,
`?sslmode=verify-full&sslrootcert=/path/to/ca.crt` (encrypted, and the certificate and the
host name are checked; `sslrootcert` can be left out when the system already trusts the
authority that signed it). Between the two containers of `postgres/` the connection stays
on their own network and is not encrypted. More in
[OPERATIONS.md](OPERATIONS.md#encrypted-connections-to-postgresql).

**Run every later command from this directory, with plain `docker compose`.** Compose names
the installation after the directory (`simmer` above): the containers are `simmer-simmer-1`
and so on, and the volume is **`simmer_simmer-data`**. The same compose file started from
another directory, or with `-p` or `COMPOSE_PROJECT_NAME`, is another installation with an
empty volume of its own. If you use `-p NAME`, give it to every command below.

**Your changes go into `.env`, not into `compose.yaml`**, so that an upgrade can replace
`compose.yaml` with the next release's copy ([section 5](#5-upgrading)). Compose reads `.env`
from the same directory:

```bash
# .env
SIMMER_PORT=9000                # another port on this computer (default 8080)
SIMMER_LISTEN_ADDRESS=0.0.0.0   # reachable from the home network (default 127.0.0.1: this computer only)
```

With `SIMMER_LISTEN_ADDRESS=0.0.0.0` others use `http://<this computer>:8080`; passwords then
travel unencrypted on that network, which is fine at home and not on the internet (for that,
use `https-proxy/`). For a change `.env` cannot make (another `user:`, more variables for the
server), put a `compose.override.yaml` beside `compose.yaml`: compose reads both, and an
upgrade does not touch it. For example:

```yaml
# compose.override.yaml
services:
  simmer:
    environment:
      SIMMER_GIT_AUTHOR_NAME: "Our kitchen"
      TZ: Europe/Berlin
```

**Behind a proxy you already run:** the server needs to know its public address and which
address the proxy comes from: `SIMMER_PUBLIC_ORIGIN=https://<name>`, `SIMMER_COOKIE_SECURE=true`,
`SIMMER_TRUSTED_PROXIES=<the proxy's address as the server sees it>`,
`SIMMER_REQUIRE_HTTPS_LOGIN=true`. [HTTPS_ROLLOUT.md](HTTPS_ROLLOUT.md) explains each. What the
proxy should add against slow or too many requests (a header timeout, a limit per address, a long
enough read timeout for AI drafts and imports) is in
[OPERATIONS.md, section 22](OPERATIONS.md#22-limits-and-overload).

### The setup screen

A new server shows the setup screen. It asks for the setup code first: the server printed it
when it started (`docker compose logs simmer`; `docker logs simmer` for section 2; bare
metal: the terminal the server runs in, or `journalctl --user -u simmer`). Then one page asks
what a new server must be told: the administrator's password, the database and where the
recipes are kept. The defaults (SQLite, recipes kept on this server, AI and AI assistants off)
need no typing except the password. "More options" opens everything else as a menu of steps (who may
do what, AI, AI assistants, a directory); all of that can also be changed in Settings later. A
tick box adds twelve sample recipes to explore the app with (ticked for a new repository;
they are tagged `sample`, and the Import page can add them later too). "Finish setup" saves
the settings and starts the server with them, without a restart. A restart before that makes
a new code. On plain HTTP the password you type travels unencrypted, so do the setup on a
network you trust or through your HTTPS proxy.

**Configured by variables.** What a variable sets is not asked. A server that gets both its
database (`SIMMER_DATABASE_URL` or `SIMMER_DATABASE_URL_FILE`) and its recipe store
(`SIMMER_REPO_URL`) from variables still shows the setup screen on its first start, with one
question on it: the administrator's password. Once there is an administrator it starts
without the screen.

**With no screen at all.** Put the administrator's first password into a file and name it with
`SIMMER_ADMIN_PASSWORD_FILE` (in the config file: `admin_password_file` under `[auth.local]`).
The server then makes the account `admin` at its first start and never touches it again, so
the password can be changed in the web UI afterwards. There is no variable that holds the
password itself. Or set `SIMMER_SETUP=skip` and make the account by hand with
`simmer set-admin-password` (below). [SETUP_API.md](SETUP_API.md#1-when-a-server-needs-setup)
has the exact rules. The `postgres/` example shows the file route.

### Commands against a running installation

```bash
docker compose exec simmer simmer check-config
docker compose exec simmer simmer set-admin-password       # asks for the new password twice
docker compose exec -T simmer simmer set-admin-password < password-file
docker compose ps                                           # "healthy" once it is ready
```

## 2. One container

```bash
docker run -d --name simmer --restart unless-stopped -p 127.0.0.1:8080:8080 \
  -v simmer-data:/data ghcr.io/kopper42/simmer:0.1.0-rc.10
docker logs simmer | grep 'setup code'
```

Then open <http://localhost:8080> and finish [the setup screen](#the-setup-screen).
`podman run` takes the same arguments.

- `-v simmer-data:/data` is the volume that holds everything. Its name is `simmer-data` here;
  with compose it is a different one (section 1). Without a volume your recipes are gone when
  the container is removed.
- `-p 127.0.0.1:8080:8080` makes it reachable from this computer only. `-p 8080:8080` opens it
  to your network.

What the image is:

| | |
|---|---|
| Processor type | amd64 (the `Dockerfile` can also build arm64; not published, not tested) |
| User | number 10001 (not root); any other number works with `--user`, see below |
| Port | 8080 |
| Data | `/data` (`SIMMER_DATA_DIR`), declared as a volume |
| Writes outside `/data` | only `/tmp` (temporary files and the caches of the video reader) |
| Stopping | `docker stop` (SIGTERM): the server finishes requests in flight and exits with status 0 within a few seconds |
| Health | `simmer healthcheck` asks the server for `/ready`; `docker ps` shows `healthy` |
| Inside | the server with its web UI built in, `git`, `ssh`, `yt-dlp` with its JavaScript runtime `deno` (for video links), and `tini` as process 1 |
| Size | about 435 MB unpacked (about 165 MB to download): Debian 87, git with ssh and Python 179, yt-dlp with deno 99, the server 67 |

Other commands run as `docker run --rm IMAGE <command>`, for example `check-config` or
`--version`. Against a running container, use `docker exec`:

```bash
docker exec simmer simmer check-config
docker exec -it simmer simmer set-admin-password     # asks for the new password twice
docker exec -i simmer simmer set-admin-password      # reads the new password from standard input
```

**Another user id.** `--user 1000:1000` (any numbers) works. Nothing in the image depends on
the user's name. The data directory must belong to that user: the server refuses to start in a
directory owned by someone else, so that it cannot leave files behind that the real owner
cannot use. In practice:

- A folder of the machine: `-v /srv/simmer:/data --user "$(id -u):$(id -g)"` with a folder that
  belongs to you.
- A named volume belongs to the image's own user, 10001, because the container engine copies
  the owner from the image into a new volume. Use a named volume without `--user`, or a
  folder with it.
- A recipe repository reached over **ssh** needs a user that has a name, because `ssh` looks
  the user up: use the image's own user (put the key and `known_hosts` in `/data/.ssh`), or
  mount a passwd file that has a line for your number. Repositories reached over `https://`
  and the local repository work under any number. A private repository reached over
  `https://` takes its password or access token from `storage.https_token_file`
  ([SETTINGS.md](SETTINGS.md)).

**Read-only root file system, no capabilities.** `--read-only --tmpfs /tmp --cap-drop ALL
--security-opt no-new-privileges` works: the server writes to `/data` and `/tmp` and nowhere
else, and needs no Linux capability. The compose examples set all of these (`read_only`,
`tmpfs`, `cap_drop`, `security_opt`), and on the Postgres and Caddy containers what those can
run with. A `compose.override.yaml` that needs to undo one sets it back there, for example
`read_only: false`.

**Podman.** The image uses nothing that only Docker has. Rootless Podman works. One
difference: Podman reads an image's health check only when the image is stored in Docker's
format, not in OCI format. The compose examples therefore state the check themselves; with
`podman run`, add `--health-cmd 'simmer healthcheck' --health-interval 15s` if you want it.
When you build the image with Podman, use `scripts/build-image.sh` (it passes
`--format docker`, which keeps the check).

**Building the image yourself.** From a clone: `scripts/build-image.sh -t simmer:local`, then
use `simmer:local` in place of the published image (with compose: `SIMMER_IMAGE=simmer:local`
in `.env`). A self-built image is upgraded by building again, not by `pull`.

### On a NAS

A NAS screen asks for the same things: the image (`ghcr.io/kopper42/simmer:0.1.0-rc.10`); a folder
mapping from a folder **on the NAS's own disks** to `/data`; a port mapping to 8080;
optionally variables (`SIMMER_...`) and a user. If the screen sets the user to the owner of the
folder, that is all. If it does not and the folder does not belong to user 10001, either set
the user to the folder's owner or change the folder's owner to 10001.

### The video reader (yt-dlp)

Drafting a recipe from a video link uses `yt-dlp`, which must keep up with the video sites
(YouTube, Facebook, Instagram, TikTok, Vimeo, Dailymotion). Each image carries a pinned version; a newer image brings a newer one. To use a
newer `yt-dlp` without waiting for an image, an administrator opens **Settings, Video import
tools** and presses "Check for updates", then "Update now". The release is downloaded from
GitHub into `/data/tools/yt-dlp`, checked against its published checksum and tried before it
is used, and "Restore previous version" goes back. The copy in the image is never changed, and
the deno beside it is not updated this way ([VIDEO_TOOLS.md](VIDEO_TOOLS.md)). Video links also
need the AI features to be set up; the image alone switches nothing on.

Simmer contacts GitHub only when an administrator presses one of those buttons, unless the
automatic check is switched on in the same section (`drafts.video_ytdlp_check = "daily"` or
`"weekly"`, off by default): then the server asks `api.github.com` for the latest release once
a day or once a week while video links are on, and installs nothing
([VIDEO_TOOLS.md](VIDEO_TOOLS.md#the-automatic-check-draftsvideo_ytdlp_check)).

## 3. Bare metal after a git clone (Linux)

No root is needed, neither to build nor to run.

**Build.** You need Rust 1.100 or newer (<https://rustup.rs>; the image is built with 1.100.1, and an older cargo refuses to build), a C compiler, `pkg-config`, the
OpenSSL headers and `git`. On Debian or Ubuntu: `sudo apt install build-essential pkg-config
libssl-dev git` (the only step that needs root, and only if they are missing).

```bash
git clone --branch v0.1.0-rc.10 https://github.com/kopper42/simmer.git simmer && cd simmer
cargo build --release          # a few minutes; the result is target/release/simmer
```

The web UI is inside that one file. At run time it needs `git` on the `PATH` (2.37 or newer
recommended: an older git works for everything but the import from an https:// or http://
git address, which it refuses, because only from 2.37 on can git be told which checked address
to connect to; the server logs the version at start), the system's
OpenSSL 3 and CA certificates, `ssh` only for a recipe repository reached over ssh, and
`yt-dlp` with `deno` only for video links.

**Run.**

```bash
SIMMER_BIND=127.0.0.1:8080 target/release/simmer   # the same as `simmer serve`; stop it with Ctrl-C
```

It listens on the address and port in `SIMMER_BIND` (<http://localhost:8080> above). Without
`SIMMER_BIND` it listens on `0.0.0.0:8080`, every address of the machine, so the home network
can reach it; the container examples default to this computer only.

**Where the data goes.** Into your own data folder: `$XDG_DATA_HOME/simmer` if that variable
is set, else `~/.local/share/simmer`. Another place: `--data-dir /some/dir` or
`SIMMER_DATA_DIR`. Nothing is written to `/etc` or `/var`. In that directory:

| | |
|---|---|
| `simmer.db` (with `-wal` and `-shm` beside it) | the SQLite database: the search index, the accounts, the shopping lists and their staples, stores and aisles |
| `recipes.git/` | your recipes and their history (with a local repository) |
| `repo/`, `repo.lock` | the server's working copy of the recipes |
| `config.toml` | the settings file, if you make one (`deploy/config.example.toml`) or the setup screen writes one |
| `secrets/` | the key that signs login cookies, made on the first start, and the secrets the setup screen and Settings store (an AI key, the MCP token) |
| `backups/` | copies of the database made before an upgrade changed it ([section 5](#5-upgrading)) |
| `tools/` | a newer `yt-dlp`, if an administrator installed one |
| `pending-images/`, `import/` | pictures being uploaded; a folder for importing files |

### As a service

[`deploy/simmer.service`](../deploy/simmer.service) is an example systemd unit; its first
comment has the five commands that install it as a system service with its own user and
`/var/lib/simmer` as the data directory. That is the one place where root is used, and it is
optional: a user unit does the same without root.

```bash
mkdir -p ~/.config/systemd/user
cat > ~/.config/systemd/user/simmer.service <<EOF
[Unit]
Description=Simmer: recipe server

[Service]
ExecStart=$PWD/target/release/simmer serve
Environment=SIMMER_BIND=127.0.0.1:8080
Restart=on-failure
RestartSec=3
TimeoutStopSec=20

[Install]
WantedBy=default.target
EOF
systemctl --user daemon-reload && systemctl --user enable --now simmer
loginctl enable-linger "$USER"     # keep it running when you are logged out
```

A user unit needs none of the system unit's lines: the data goes to your own data folder as
above, and the sandbox settings of the system unit mostly need root to set up.

The unit carries no site's values. A site's own hosts, paths and service user go into
`/etc/simmer/env` or a drop-in; [`deploy/site-example/10-site.conf`](../deploy/site-example/10-site.conf)
is an example of one, with placeholder hosts. The release scripts in `scripts/` (tarball
releases with install and rollback, [OPERATIONS.md](OPERATIONS.md)) are one way of deploying
to a host with systemd and are not needed for any of the above.

## 4. Backing up and restoring

### What there is to keep

| What | Where | Rebuilt if lost? |
|---|---|---|
| Recipes, pictures, tag and category definitions | the recipe repository: `recipes.git` in the data directory, or a git server | no |
| The recipes' history (every earlier version) | the same repository | no |
| Accounts and their password hashes | the database | no |
| Shopping lists, their lines, staples, stores, aisles, what was learned about foods | the database | no |
| Settings | `config.toml` in the data directory, and variables wherever you set them (`.env`, `compose.override.yaml`, a unit file) | no |
| Secrets: the AI key, the MCP token, the session key, a deploy key | `secrets/` and `.ssh/` in the data directory, and files you named in settings (the `secrets/` directory of the `postgres/` example) | partly: a new session key logs everyone out; the others must be made again |
| The search index | the database | yes, from the recipes, by itself |
| Copies made before upgrades | `backups/` in the data directory | not needed for a restore |

The recipe repository matters most, but it is not the only thing that no other copy can
stand in for: the accounts and the shopping lists exist only in the database.

### Three ways to back up

1. **A recipe export.** In the web UI, "Export backup" (or `simmer export-backup FILE`) writes
   one archive with every recipe as it is now, its pictures, the tag and category definitions,
   and the shopping lists ([BACKUP.md](BACKUP.md)). Without history, settings, secrets or
   accounts. It is made while the server runs and restored with Import on any server, of any
   database type. Good for moving and for an extra copy; not a full recovery.
2. **The same with the accounts.** An administrator has "Export with accounts" beside it (or
   runs `simmer export-backup --with-accounts FILE`): the archive then holds the accounts with their
   password hashes too, so keep it private. `simmer export-user-state` prints the accounts and
   the shopping lists alone as JSON ([OPERATIONS.md](OPERATIONS.md#accounts-and-shopping-lists-schema-user_state)).
3. **A full backup** of everything above: the whole data directory, the database if it is
   PostgreSQL, and the settings and secrets kept outside the data directory. This is what
   restores a lost machine exactly, history included. It holds every secret of the
   installation: store it encrypted or where only you can read it.

### A full backup with compose

Stop the server, write the volume to a file, start it again. Run it in the installation's
directory (section 1). A minute without the server; nothing else is needed.

```bash
docker compose stop simmer
docker compose run --rm --no-deps -T --entrypoint tar simmer czf - -C /data . > simmer-data-$(date +%F).tar.gz
docker compose start simmer
```

`compose run` uses the installation's own volume. If it prints `Volume <name> Created`, it
was run in the wrong directory or with the wrong `-p`: it has just made a new, empty volume,
and the file holds nothing. Remove that volume (`docker volume rm <the name it printed>`) and
run the backup from the right place. `tar tzf simmer-data-*.tar.gz | head` lists what the file holds.

**With PostgreSQL** (`postgres/`) also dump the database. A dump is consistent while the
server runs; take it together with the volume:

```bash
docker compose exec -T db pg_dump -U simmer -Fc simmer > simmer-db-$(date +%F).dump
```

and keep a copy of the `secrets/` directory beside `compose.yaml` (it holds the database
password). **Behind the HTTPS proxy** (`https-proxy/`) keep `.env`; Caddy's certificates in the
volume `<directory>_caddy-data` are made again if lost, within Let's Encrypt's weekly limit.
In every case keep `.env` and `compose.override.yaml` if you made them.

For `docker run` (section 2) the same with the container's own volume:

```bash
docker stop simmer
docker run --rm --volumes-from simmer --entrypoint tar ghcr.io/kopper42/simmer:0.1.0-rc.10 czf - -C /data . > simmer-data-$(date +%F).tar.gz
docker start simmer
```

For bare metal: stop the server and copy the data directory (`tar czf ... -C ~/.local/share/simmer .`),
then start it. With PostgreSQL, `pg_dump -Fc "$DATABASE_URL"` too. A host run with the release
scripts and a git server keeps its parts in other places: [OPERATIONS.md](OPERATIONS.md#10-backups-and-what-recovery-needs).

With a git server as the recipe store, the repository and its history live on the git server.
Back that up there, for example with
[`scripts/backup-recipes-repo.sh`](OPERATIONS.md#the-recipes-repository-authoritative).

### Restoring a full backup

Restore into a **new** installation before its first start, so that the server never makes
a database of its own in between:

```bash
mkdir simmer && cd simmer
curl -fsSLO https://raw.githubusercontent.com/kopper42/simmer/v0.1.0-rc.10/deploy/compose/single/compose.yaml
# put back .env and compose.override.yaml, if you had them
docker compose run --rm --no-deps -T --entrypoint tar simmer xzf - -C /data < simmer-data-<date>.tar.gz
docker compose up -d
```

Use the release the backup was made with, or a newer one (a newer one upgrades the database
as usual). The server starts without the setup screen, with its accounts, settings, recipes,
history and shopping lists.

**With PostgreSQL**, after downloading the example and putting back `secrets/`: start the
database alone, load the dump, then restore the volume and start the rest.

```bash
docker compose up -d db                                     # wait until `docker compose ps` shows db healthy
docker compose exec -T db pg_restore -U simmer -d simmer --no-owner < simmer-db-<date>.dump
docker compose run --rm --no-deps -T --entrypoint tar simmer xzf - -C /data < simmer-data-<date>.tar.gz
docker compose up -d
```

For `docker run`: `docker volume create simmer-data`, then
`docker run --rm -i -v simmer-data:/data --entrypoint tar ghcr.io/kopper42/simmer:0.1.0-rc.10 xzf - -C /data < simmer-data-<date>.tar.gz`,
then the `docker run -d ...` of section 2.

Restoring from a recipe export instead: install, finish the setup screen, Import the archive
([BACKUP.md](BACKUP.md)). The recipes, pictures and shopping lists come back (the accounts too
if the archive has them); the history, settings and secrets do not.

## 5. Upgrading

Read the "Upgrading" note of each release you pass in [CHANGELOG.md](../CHANGELOG.md) first.
With PostgreSQL, take a dump first (below). An upgrade runs the newer image or program on the
same data; nothing has to be removed.

**Compose.** In the installation's directory, replace `compose.yaml` with the new release's
copy (it names the new image), then pull and restart. Your `.env` and `compose.override.yaml`
stay as they are.

```bash
curl -fsSLO https://raw.githubusercontent.com/kopper42/simmer/v<new version>/deploy/compose/single/compose.yaml
docker compose pull
docker compose up -d
```

(Use the directory of your example in the address: `postgres/`, `https-proxy/`.) With a
self-built image, build the new release instead of `pull`, as in section 2.

**`docker run`.** Pull the new image and make the container again with the same arguments;
the volume stays:

```bash
docker pull ghcr.io/kopper42/simmer:<new version>
docker stop simmer && docker rm simmer
docker run -d --name simmer ... ghcr.io/kopper42/simmer:<new version>    # the arguments of section 2
```

**Bare metal.** `git fetch --tags && git checkout v<new version> && cargo build --release`, then
restart the server (`systemctl --user restart simmer`).

**What happens at the start of a newer version.** Database changes apply themselves.

- **SQLite:** before a change is applied, the server copies the whole database into
  `<data directory>/backups/`, as `simmer-<time, UTC>-schema-<N>.db`, where `N` is the last
  change the old version had applied; for example `simmer-20270131T184502Z-schema-2.db`. The
  copy is made by SQLite itself, so it is complete and consistent even though the database
  was in use a moment before, and it is one file. The newest **5** copies are kept and older
  ones removed. No copy is made when nothing changes or the database is new. **If the copy
  cannot be made** (no room, a directory that cannot be written), the change is not applied,
  the server stops, and the message says why; nothing has been altered. (For a database
  file that a setting places outside the data directory, `backups/` is beside that file.)
- **PostgreSQL:** nothing is copied for you. **Take a dump before you upgrade:**
  `pg_dump -Fc "$DATABASE_URL" > simmer-before-upgrade.dump` (in the compose example:
  `docker compose exec -T db pg_dump -U simmer -Fc simmer > simmer-before-upgrade.dump`).
- The recipes themselves are not touched by an upgrade: they are files in git.

### Going back a version

1. Stop the server and start the **older** version on the same data (compose: put the older
   `compose.yaml` back and `docker compose up -d`). If it starts, you are done: the releases
   between them did not change the database.
2. If it stops with "the database schema is newer than this simmer binary understands", put
   the copy from before the upgrade back.

   **SQLite.** Open a shell on the installation's data with the server stopped:

   | Installed with | Stop it, then open the shell |
   |---|---|
   | compose (section 1) | `docker compose stop simmer`, then `docker compose run --rm --no-deps --entrypoint sh simmer` |
   | `docker run` (section 2) | `docker stop simmer`, then `docker run --rm -it --volumes-from simmer --entrypoint sh <the older image>` (add `--user` if the container had one) |
   | bare metal | stop the server; `cd` to the data directory instead of `/data` |

   Then:

   ```bash
   cd /data
   [ -f simmer.db ] || echo "STOP: no simmer.db here. This is not the installation's data."
   ls backups/                                # pick the copy made by the upgrade you are undoing
   mv simmer.db simmer.db.newer
   rm -f simmer.db-wal simmer.db-shm          # they belong to the file just moved away
   cp backups/simmer-<time>-schema-<N>.db simmer.db
   exit
   ```

   If the check says STOP, leave the shell: the command was run in the wrong directory or with
   the wrong `-p`, and compose has made a new, empty volume (remove it with
   `docker volume rm`). The installation's data is untouched.

   **PostgreSQL:** put the dump back into an **empty** database, with the server stopped. In the
   compose example:

   ```bash
   docker compose stop simmer
   docker compose exec -T db dropdb -U simmer simmer
   docker compose exec -T db createdb -U simmer simmer
   docker compose exec -T db pg_restore -U simmer -d simmer --no-owner < simmer-before-upgrade.dump
   ```

   Elsewhere: drop the database and create it again with the same owner (`dropdb`,
   `createdb -O <role>`), then `pg_restore --no-owner -d "$DATABASE_URL" simmer-before-upgrade.dump`.
   `pg_restore --clean` is not enough: it cannot remove the tables a newer release added, so
   it reports errors and leaves them behind.
3. Start the older version. It brings the search index up to date with the recipes by itself.

**What going back loses** is everything only the database holds that changed after the
upgrade:

- accounts created or deleted and passwords changed;
- shopping lists: lines added, ticked or removed, lists made, staples, stores and aisles
  changed, and what was learned about foods (aisles, conversions, weights);
- the link of a shopping list to another list app, if it was made after the upgrade.

Recipes and pictures saved after the upgrade are in git and stay; so do the settings and the
secrets, which are files. With no copy at all, the older version also starts on an empty
database (move `simmer.db` away): it rebuilds the index from the recipes, and the accounts and
shopping lists are then gone unless you exported them (`simmer export-backup --with-accounts`
or `simmer export-user-state`, [section 4](#4-backing-up-and-restoring)).

### The settings file's `version` line

`config.toml` starts with `version = 1`, the number of the file's format. It is not the
program's version and does not change from release to release.

- Today there is only format 1. A program that finds a number it does not know refuses to
  start and says so ("version = 2 is not a config file version this build of Simmer reads").
  That is what you see if you go back to an older program after a newer one changed the file:
  put the older file back.
- If a later release changes the format, it will raise the number, it will still read a
  version 1 file, and its "Upgrading" note in the change log will say what changed and what
  it does with your file. No such release exists, and nothing in the program rewrites the
  file today.

Settings given as variables have no format number.

## 6. Uninstalling

Stopping and removing the server keeps the data; deleting the data is a separate step, and
there is no way back from it without a backup.

- Compose: `docker compose down` removes the containers and keeps the volume. Later
  `docker compose up -d` in the same directory continues where it stopped. `docker compose
  down -v` deletes the volumes too: the recipes, the database and everything else.
- `docker run`: `docker rm -f simmer` keeps the volume `simmer-data`; `docker volume rm
  simmer-data` deletes it.
- Bare metal: `systemctl --user disable --now simmer` and remove the unit file; the data
  directory stays until you remove it.
