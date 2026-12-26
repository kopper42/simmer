# Operating Simmer

This document is for whoever runs a Simmer server as a system service on a Linux host: the
release scripts (tarball releases with install and rollback), the database and going back a
version, the stdio wrapper, the systemd unit, backups, the restore drill, and how the server
starts and reports its state. It names paths where secrets live and never their values.

**You do not need any of this to run Simmer.** A container, or the program started by hand,
is covered by [INSTALL.md](INSTALL.md), and upgrading and going back for those is described
there. The release scripts in `scripts/` are one way of deploying to a host with systemd; the
schema check in them, `rebuild-index.sh` and `restore-drill.sh` work with **PostgreSQL only**
(they use `psql`).

Examples use these names: the server is `simmer.example.org`, the git server is
`git.example.org` with the recipes in `alex/recipes`, the service user is `simmer` (the user
of the example unit `deploy/simmer.service`), and a PostgreSQL database is called `simmer`.
Commands that run a `simmer` subcommand with the service's settings use the `rs_cli` helper
(section 8, "Running CLI commands").

Contents:

1. [Principles](#1-principles)
2. [Build identity](#2-build-identity)
3. [Release flow](#3-release-flow)
4. [Build image and runtime packages](#4-build-image-and-runtime-packages)
5. [What install-release.sh does](#5-what-install-releasesh-does)
6. [Rollback and the database](#6-rollback-and-the-database)
7. [First-time migration to the releases layout](#7-first-time-migration-to-the-releases-layout)
8. [Single writer and the stdio wrapper](#8-single-writer-and-the-stdio-wrapper)
9. [systemd unit](#9-systemd-unit)
10. [Backups and what recovery needs](#10-backups-and-what-recovery-needs)
11. [Restore drill](#11-restore-drill)
12. [Pinning the git server's SSH host key](#12-pinning-the-git-servers-ssh-host-key)
13. [Operating the clone only as the service user](#13-operating-the-clone-only-as-the-service-user)
14. [Logs](#14-logs)
15. [Testing the scripts](#15-testing-the-scripts)
16. [Giving existing recipes persistent ids](#16-giving-existing-recipes-persistent-ids)
17. [Startup, readiness and degraded mode](#17-startup-readiness-and-degraded-mode)
18. [Moving an installation from the old name](#18-moving-an-installation-from-the-old-name)
19. [Recipes in a local repository](#19-recipes-in-a-local-repository)
20. [Settings: data directory, config file, variables](#20-settings-data-directory-config-file-variables)
21. [Command line](#21-command-line)
22. [Limits and overload](#22-limits-and-overload)

---

## 1. Principles

- Releases are built **off** the server, as an artifact that names its commit. The server needs no compiler and no source tree.
- The server only receives an artifact, verifies it, installs it next to the previous one, switches, and checks that the running process reports the expected commit.
- The previous release stays installed and rollback is one command. Database compatibility is handled separately (section 6).
- The layout is fixed: data in `/var/lib/simmer`, settings and secrets in `/etc/simmer`, entry points in `/usr/local/bin`.

Layout of an installation made with the release scripts:


```
/opt/simmer/
  releases/<shortsha>/            one directory per release, root-owned, read-only for others
    bin/simmer             the binary (web UI and migrations are embedded)
    deploy/                       simmer.service, simmer-mcp-stdio, examples
    migrations/                   SQL migrations of that release, used to warn about rollbacks
    scripts/                      install-release.sh, rollback.sh, rebuild-index.sh, restore-drill.sh, ...
    MANIFEST  SHA256SUMS  OPERATIONS.md
  current  -> releases/<id>       what systemd runs
  previous -> releases/<id>       what ran before (the rollback target)
/usr/local/bin/simmer            -> /opt/simmer/current/bin/simmer
/usr/local/bin/simmer-mcp-stdio  -> /opt/simmer/current/deploy/simmer-mcp-stdio
/usr/local/bin/simmer-admin      -> the same wrapper, for one-off commands (section 8)
/usr/local/sbin/simmer-install-release, simmer-rollback, simmer-rebuild-index
                                        -> /opt/simmer/current/scripts/...
/etc/systemd/system/simmer.service   copied from the active release
```

## 2. Build identity

`build.rs` embeds the full commit, the short commit (12 characters), a dirty flag and the build time:

| Where | What you see |
|---|---|
| `simmer --version` | `simmer 0.1.0 (commit fa0e7fd35f62, built 2026-12-05T19:33:13Z)` (`, dirty` when built from a modified tree) |
| `GET /api/version`, MCP `server_version` | `commit`, `commit_short`, `dirty`, `build_time` next to `version` |
| `GET /health`, `GET /ready` | `"commit": "<full sha>"` next to `status` / `ready` (the install script checks `/ready`) |
| startup log line | `simmer starting version=… commit=… dirty=… built=…` |

Values come from the environment when set (`SIMMER_GIT_SHA`, `SIMMER_GIT_DIRTY`, `SIMMER_BUILD_TIME`, or `SOURCE_DATE_EPOCH` for the time). That is how the release build passes them, because it builds an exported tree without `.git`. Otherwise `git` is asked, and if neither is available every field reads `unknown`. The build never fails because of this.

`scripts/build-release.sh` refuses a dirty tree. `--allow-dirty` produces a `<sha>-dirty` artifact, and `install-release.sh` refuses that unless it is also given `--allow-dirty`. Use it only for throwaway testing.

**Contract with the health endpoints:** `install-release.sh` (`wait_healthy` in `scripts/lib/release-lib.sh`) requires `READY_URL` (default `http://127.0.0.1:8080/ready`, derived from `HEALTH_URL`) to answer HTTP 200 with `"ready":true` and `"commit":"<full sha>"` as compact JSON. `/health` alone is not enough: it is liveness only and says `ok` while the database is unreachable, and `/ready` then answers 503. If `/ready` has no `commit` field, the commit is taken from `HEALTH_URL` (200, `"status":"ok"`). A release from before `/ready` existed answers 404 there; only then (in practice a rollback target) does `/health` alone decide.


## 3. Release flow

On the machine where you build, in a clean checkout of the commit you want to release:

```bash
git status                            # clean; everything committed
scripts/build-release.sh              # -> dist/simmer-<shortsha>.tar.gz and .sha256
```

The artifact is built from `git archive HEAD`, so it contains exactly that commit. The build runs in a container (docker, or podman with `DOCKER=podman`). Keep the artifacts of releases you installed.

Copy both files to the server and install, as root there:

```bash
scp dist/simmer-<shortsha>.tar.gz dist/simmer-<shortsha>.tar.gz.sha256 root@simmer.example.org:/root/
ssh root@simmer.example.org
simmer-install-release /root/simmer-<shortsha>.tar.gz
```


`simmer-install-release` is the current release's `scripts/install-release.sh`. To run the installer that ships with the new artifact instead, which matters when the installer itself changed, extract it first and run `simmer-<shortsha>/scripts/install-release.sh` from there.

Verify:

```bash
curl -s http://127.0.0.1:8080/ready           # 200, ready true, status "ready", commit = the full sha you built
curl -s http://127.0.0.1:8080/api/version
simmer --version
simmer-install-release --list          # current / previous markers, schema of each release
simmer-install-release --schema-status # database schema; which releases can run on it
journalctl -u simmer -n 50
```

Roll back the binary:

```bash
simmer-rollback                 # current <-> previous, with the same health check
simmer-rollback <release-id>    # any installed release (see --list)
```

`rollback.sh` refuses (exit 1, nothing switched or restarted) when the target release cannot run on the database as it is now, and prints the rebuild commands instead. Read section 6 before rolling back across a release that added a migration.

## 4. Build image and runtime packages

The release build runs in **`rust:1.100.1-trixie`** (rustc 1.100.1 on Debian 13 "trixie"). Override it with `BUILD_IMAGE=...`.

The binary links glibc and, through `native-tls`, `libssl.so.3` and `libcrypto.so.3` dynamically. A dynamically linked binary needs at run time at least the glibc symbol versions it was built against, so **build on the same distribution release as the server runs, or an older one**. A binary built in the default image does not run on Debian 12 (glibc 2.36). The `rust:1.100.1-bookworm` image that `dev/cargo.sh` uses for tests is Debian 12 and is fine for tests, but its binaries are not what the release scripts ship.

What the binary needs (`ldd`):

```
NEEDED: libssl.so.3 libcrypto.so.3 libgcc_s.so.1 libm.so.6 libc.so.6 ld-linux-x86-64.so.2
(transitively, via libcrypto: libz.so.1, libzstd.so.1)
```

Runtime packages on a Debian 13 server:


| Package | Why |
|---|---|
| `libc6`, `libgcc-s1` | base system |
| `libssl3t64` (pulls `zlib1g`, `libzstd1`) | TLS for LDAP StartTLS and HTTPS clients (`native-tls`) |
| `ca-certificates` | public CA roots for `native-tls`, for any HTTPS endpoint (the LDAP CA itself is pinned via `/etc/simmer/ldap-ca.crt`) |
| `git`, `openssh-client` | the server runs `git` over SSH against the git server for the recipes clone, when the recipes are kept on one |
| `postgresql-client` | `psql`, used by `rebuild-index.sh` and `restore-drill.sh` (already present with Postgres) |
| `curl` | health check in `install-release.sh` |

## 5. What install-release.sh does

1. Refuses to run if `/opt/simmer` is still a git checkout, or if `/usr/local/bin/simmer` is a plain file and no release has been adopted yet (section 7).
2. Compares the tarball's sha256 with `ARTIFACT.sha256`, checks that every entry lies under one `simmer-<id>/` directory, and extracts into `releases/.incoming-*`.
3. Checks the `MANIFEST` (format, release id, full commit, `dirty=false`), runs `sha256sum -c SHA256SUMS`, rejects files that are not listed there, compares the binary with `binary_sha256`, and runs `bin/simmer --version`. That last step proves the binary runs on this OS and reports the manifest's commit.
4. Moves the release to `releases/<id>`. If that directory already holds an identical binary it is reused. If the binary differs, the script refuses.
5. Warns if the new release adds migrations the running release does not have (see section 6). Each release's `MANIFEST` records `schema=<highest migration number>` (written by `build-release.sh`; for an adopted legacy release, taken from `--legacy-source`'s `migrations/`).
6. Points `current` at the new release (atomic rename), refreshes the `/usr/local/bin` and `/usr/local/sbin` symlinks, installs the release's unit file if it changed, then runs `daemon-reload`, `reset-failed` and `restart`.
7. Polls `READY_URL` (`/ready`) every `HEALTH_INTERVAL` seconds (default 2). It needs HTTP 200, `"ready":true` and the release's full commit (see the contract in section 2). It tells three situations apart:
   - **process up, not ready yet** (`/ready` answers 503 with `status` `indexing` or a startup `state` such as `fetching` or `retrying`): it keeps waiting up to `HEALTH_TIMEOUT` seconds in total (default **600**, enough for the first full reindex after a schema change) and logs each change, e.g. `process is up, not ready yet after 14s: status=indexing startup=indexing`;
   - **process not answering**: it gives up after `DOWN_TIMEOUT` seconds without any answer (default 60);
   - **process failed** (`systemctl is-active` says `failed`): it gives up at once.
   Ready but `"degraded":true` (the git server unreachable; section 17) counts as ready and is logged as `DEGRADED` with the reason.
8. On success, points `previous` at the release that was running and deletes releases beyond the newest `KEEP` (default 5). It never deletes `current` or `previous`.
9. On failure, prints `systemctl status` and the journal and then **checks whether the release that was running can start on the database as it is now**: it reads the highest applied migration from `_sqlx_migrations` (with `psql`, using `DATABASE_URL` from `ENV_FILE`, default `/etc/simmer/env`, passed to `psql` through `PG*` variables and never printed) and compares it with that release's `schema=`.
   - The old release can run on it: `current` is switched back, its unit restored, it is restarted and checked. Exit code 1 means the old release is healthy again. Exit code 3 means it is not; the script then prints the database recovery commands.
   - The database is newer than the old release understands (the new release already migrated it), or the schema cannot be read and the new release adds migrations: **it does not switch back**, because the old binary would refuse to start. The new release stays current and keeps running (it may still become ready: a long reindex, the git server coming back). Exit code 3, and it prints what to look at and the exact commands to go back properly (stop, `rebuild-index.sh` with the old binary, `rollback.sh <old>`). Every command it prints names a script that exists: the newest installed release's `scripts/`, never the legacy release (which has none).

`--no-restart` installs and verifies without switching. `--list` lists releases with their schema. `--schema-status` prints the database schema and which installed releases can run on it (read-only). Every path and external command can be overridden from the environment (`PREFIX`, `BASE`, `BIN_DIR`, `SBIN_DIR`, `UNIT_DIR`, `SERVICE`, `SYSTEMCTL`, `JOURNALCTL`, `CURL`, `SLEEP`, `HEALTH_URL`, `READY_URL`, `HEALTH_TIMEOUT`, `DOWN_TIMEOUT`, `HEALTH_INTERVAL`, `KEEP`, `CHECKSUM_FILE`, `ENV_FILE`, `PSQL`, `DB_SCHEMA_CMD`). That is how the tests run end to end in a temp directory. A lock (`/opt/simmer/.lock`, via `flock`) prevents two installs or rollbacks from running at once.

## 6. Rollback and the database

This section is about PostgreSQL. For a SQLite database, going back a version is described in [INSTALL.md](INSTALL.md#going-back-a-version).

**Restoring an older binary is not enough when the database schema changed.** Each release applies its embedded migrations when it starts (sqlx). An older binary started against a database that has a migration it does not know refuses to start: sqlx reports a previously applied migration that is missing from the binary. The same happens if an applied migration file was edited. So:

- `rollback.sh` and the automatic switch-back in `install-release.sh` first compare the database's schema (`_sqlx_migrations`) with the target release's `schema=` (section 5). When the target can run on it they switch.
- When it cannot, `rollback.sh` refuses (exit 1; `--force` switches anyway, for when you know better) and `install-release.sh` leaves the new release in place (exit 3). Both print the commands below with the real paths filled in. `simmer-install-release --schema-status` shows the same comparison at any time.

Because Postgres is only a projection of the recipes repository, the simplest database rollback is to **drop it, run the older binary's migrations, and reindex**. Use the `rebuild-index.sh` of the **newest** installed release (an adopted `legacy-*` release has no `scripts/`; `/usr/local/sbin/simmer-rebuild-index` always points at one that exists):

```bash
systemctl stop simmer
OLD=/opt/simmer/releases/<older-id>
simmer-rebuild-index --env-file /etc/simmer/env --run-as simmer \
    --confirm simmer --binary $OLD/bin/simmer --export-dir /root/index-export-$(date +%F) \
    --reimport-db-only-tags
simmer-rollback <older-id>        # starts the older release and verifies it
```

`rebuild-index.sh` refuses to run without `--confirm <database name>` matching the URL, while the service is active, or as root without `--run-as`. It drops schema `public`, runs `<binary> sync --full` (migrations, then a full index from the clone), and compares recipe counts and taxonomy before and after. The `/usr/local/sbin/simmer-{install-release,rollback,rebuild-index}` links point into the current release's `scripts/` or, when it has none (legacy), into the newest installed release that has them, so they never dangle; any release's scripts work with any release's binary.

What a rebuild of the database costs, and when it is fully safe:


- **Every web user is logged out.** Session revocation epochs live in Postgres (`session_epochs`, migration 0003). The rebuild creates a new random global epoch, so every existing cookie stops working (deliberately: per-user revocations must not be forgotten). Users log in again.
- **Operational state kept in Postgres is reset.** Besides `session_epochs`: the `operations` cache (harmless: replays and `GET /api/operations/{id}` are answered from the commit trailers in Git) and the index marker (rebuilt). The login rate limiter's counts are in memory and reset on every restart anyway; the places each name has logged in from (`user_state.login_known_address`, migration 0021) are kept.
- **The accounts and the shopping lists are kept.** The local accounts and the shopping lists live in their own schema, `user_state` (migrations 0011 and 0017), not in `public`, so the rebuild does not touch them; nothing in it depends on `public`. Because `_sqlx_migrations` is in `public`, the migrations that touch that schema run again after the rebuild against what is there; they are written with `IF NOT EXISTS` and `IF EXISTS` throughout, so that changes nothing. `rebuild-index.sh` counts the accounts, the shopping lists and their lines before and after and exits 1 if they differ. The application's database role must be allowed to create schemas in the database (it owns it in the standard setup, which `rebuild-index.sh` needs anyway).
- **The older binary must be able to read the repository as it is now.** Rebuilding with an old binary indexes today's files. Before rolling back across several releases, run the restore drill (section 11) with the **older** binary against a disposable database and the current repository.

## 7. First-time migration to the releases layout

For a host where `simmer` was installed by hand (`/usr/local/bin/simmer` is a plain file, perhaps built in a checkout at `/opt/simmer`). `install-release.sh` refuses to run there until the running binary has been adopted as a release, so that there is something to roll back to. As root:

1. If `/opt/simmer` is a git checkout, move it aside. The running service is not affected: `mv /opt/simmer /opt/simmer-old-checkout`.
2. Extract the installer from the new artifact:
   ```bash
   mkdir -p /root/simmer-install && tar -xzf /root/simmer-<id>.tar.gz -C /root/simmer-install
   I=/root/simmer-install/simmer-<id>/scripts/install-release.sh
   ```
3. Adopt the running binary as release `legacy-<timestamp>`. This copies `/usr/local/bin/simmer`, the wrapper, the unit and (with `--legacy-source DIR`, a directory that has the old `migrations/`) the migrations, makes `current` point at it, and turns the `/usr/local/bin` entries into symlinks. No restart is needed, because it is the same binary:
   ```bash
   $I --adopt-legacy --legacy-source /opt/simmer-old-checkout
   $I --list
   ```
4. Install the artifact: `$I /root/simmer-<id>.tar.gz`, and verify as in section 3.

`scripts/deploy.sh` is a stub that only prints where to look and exits 1. An adopted `legacy-*` release has no `scripts/` directory; the `/usr/local/sbin/simmer-*` links then point into the newest installed release that has one (section 6).


## 8. Single writer and the stdio wrapper

The service is a **single-writer deployment**. Its in-process mutex coordinates writers inside one process only. Do not add replicas or a second server process without designing cross-process ownership first.

`/usr/local/bin/simmer-mcp-stdio` starts a **second `simmer` process** (`simmer mcp-stdio`, as the service user). It finds that user the way it finds the environment: the unit's `User=` as `systemctl show -p User simmer` reports it (drop-ins count), else the `User=` line of the unit file beside the wrapper; `SIMMER_USER=<name>` overrides both, and with none of them it stops with a message instead of guessing. It opens the same clone (`/var/lib/simmer/repo`) and database directly. It is not a client of the running service. Writers and the sync path in both processes take one cross-process lock (`flock` on `<repo_dir>.lock`, next to the clone), so concurrent writes are serialised. Its commits carry `Recipe-Server-Caller: <SIMMER_MCP_STDIO_ACTOR>` (default `stdio:<unix user>`); CLI subcommands that write (`import-dir`) carry `cli:<unix user>`.

**Stale Git lock files.** A `git` process killed mid-operation (OOM, `kill -9`, power loss) can leave `index.lock`, `HEAD.lock` or a ref `.lock` behind, after which every Git command in the clone fails with "File exists". Because every application Git command runs under the cross-process lock above, no Git process of the application can be running when that lock is acquired. So each time the lock is taken, the server removes leftover lock files with known names (`index.lock`, `HEAD.lock`, `ORIG_HEAD.lock`, `FETCH_HEAD.lock`, `config.lock`, `packed-refs.lock`, `shallow.lock`, and `*.lock` under `.git/refs`) and logs a warning for each one. Nothing else is touched. Read-only commands by hand (`status`, `log`, section 13) are fine. Do not run commands that write in the clone (`commit`, `reset`, `checkout`, `gc`) while the service runs: their lock file could be removed under them.

**Repository lock path.** The lock file is `<canonical clone directory>.lock`: the clone path with symlinks resolved. With the example unit (`/var/lib/simmer/repo`, a real directory) that is `/var/lib/simmer/repo.lock`. Only if `SIMMER_REPO_DIR` is ever a symlink does the lock follow the real directory, so that two processes configured with different spellings of the same clone still share one lock; the real directory's parent must then be writable by the service user (and inside `ReadWritePaths=`).

**The wrapper's environment** is built the way systemd builds the service's, with no list of variables to keep in step by hand: the unit's `Environment=` values (`systemctl show -p Environment simmer`, so drop-ins count; the unit file beside the wrapper if systemd cannot answer), then `RUST_LOG=warn`, then `/etc/simmer/env`, which overrides both. The env file is **parsed** as `KEY=VALUE` lines (comments, blank lines and surrounding quotes as systemd reads them), never sourced, so nothing in it is executed. It then removes what only the HTTP server needs: `SIMMER_MCP_TOKEN`, `SIMMER_WEBHOOK_SECRET`, `SIMMER_SESSION_SECRET` and `SIMMER_LDAP_BIND_PASSWORD` (each also as `..._FILE`, and under its old name without the prefix), and sets `SIMMER_REQUIRE_REVISION=true` (stdio always requires revisions). A config file in the data directory is read by the stdio process itself, as the service reads it; the wrapper does not filter it. Nothing of the caller's environment is passed on, and every value travels in the environment of the exec'd process, so `DATABASE_URL` never appears in `ps` or in shell history. `scripts/tests/stdio.test.sh` checks all of this.

### Running CLI commands

The same wrapper runs any other `simmer` subcommand with the service's environment when given arguments. It is also installed under the name `simmer-admin` for exactly this. As root on the server:

```bash
simmer-admin set-admin-password  # the fallback administrator (LOGIN.md)
simmer-admin check-config        # the settings the service runs with
simmer-admin sync                # prints JSON on stdout
simmer-admin assign-ids --dry-run
```

`simmer-admin` without a command prints its usage; `simmer-mcp-stdio` without one starts an MCP session. With a command the two do the same.

**A plain `simmer <command>` is not the service.** In a shell the binary has none of the unit's settings: it uses the defaults, so it looks for a SQLite database in `~/.local/share/simmer`. When that directory does not exist, a one-off command stops with a message naming `simmer-admin`, and changes nothing. When it does exist (someone once ran `simmer serve` by hand as that user), the command works on that other installation: check with `simmer check-config`.

This is the copy-pasteable way to load the service environment: no secret is typed, echoed, put on a command line (`ps`) or into shell history, and the env file is read exactly as systemd reads it. Do **not** use `env $(cat /etc/simmer/env) ...` or `DATABASE_URL=... simmer ...`: both put the password on a command line. If the wrapper is not available (a legacy release is current: it has the old wrapper, which only runs `mcp-stdio`), call a newer release's copy directly, `/opt/simmer/releases/<id>/deploy/simmer-mcp-stdio sync`; it runs `/usr/local/bin/simmer`, i.e. the current binary. Configuration warnings (for example "SIMMER_REQUIRE_HTTPS_LOGIN is off") are printed only by `serve`, not by CLI subcommands.

## 9. systemd unit

`deploy/simmer.service` is a generic example: it names no site. It runs the server as the user `simmer` with `/var/lib/simmer` as the data directory and sets nothing else, so by itself it gives a server with a SQLite database and a local recipe repository ([INSTALL.md](INSTALL.md), "As a service"). A site's own values (another service user, the git server, LDAP and AI hosts, key paths) go into `/etc/simmer/env` or a systemd drop-in; [`deploy/site-example/10-site.conf`](../deploy/site-example/10-site.conf) is an example of one, with placeholder hosts.

The release scripts replace `simmer.service` on every install and never touch the drop-in directory, so a drop-in survives upgrades:

```bash
install -D -m 644 deploy/site-example/10-site.conf /etc/systemd/system/simmer.service.d/10-site.conf   # after editing it
systemctl daemon-reload
systemctl show simmer -p User -p Environment
```

`simmer-mcp-stdio` asks systemd for the unit's environment, so it sees the drop-in too. Its fallback for a host where systemd cannot answer reads only the unit file and would miss the drop-in; on such a host put the values into `/etc/simmer/env` instead.


The unit keeps the existing hardening (`ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`, `NoNewPrivileges`, `ReadWritePaths=/var/lib/simmer`) and adds:

- `StartLimitIntervalSec=120` and `StartLimitBurst=5`, so a broken release stops restarting instead of looping forever. The install script runs `reset-failed` before each restart.
- `TimeoutStopSec=20`. The server ends on SIGTERM by itself, normally within a second or two (section 20, "A clean stop").
- Hardening that relies on seccomp and capabilities, and therefore works in an unprivileged LXC: an empty `CapabilityBoundingSet=` and `AmbientCapabilities=`, plus `RestrictSUIDSGID`, `LockPersonality`, `RestrictRealtime`, `SystemCallArchitectures=native` and `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK`.

A few more directives are listed in the unit as comments to try one at a time: `PrivateDevices`, `ProtectKernel*`, `ProtectControlGroups`, `ProtectClock` and `RestrictNamespaces`. Some LXC configurations refuse them with `status=226/NAMESPACE`. After a change, check `systemd-analyze security simmer`. A unit that does not start is caught by the install health check, which switches back.

The unit and the drop-in hold non-secret values as `Environment=` lines; **values in `/etc/simmer/env` override them** (systemd's `EnvironmentFile=` wins over `Environment=`; the unit marks the file optional). What differs per host belongs in the env file, in particular **`SIMMER_BIND`**: the drop-in's `Environment=SIMMER_BIND=0.0.0.0:8080` is only a fallback. Behind the HTTPS proxy set `SIMMER_BIND=127.0.0.1:8080` in the env file ([HTTPS_ROLLOUT.md](HTTPS_ROLLOUT.md)); the server logs a CONFIGURATION WARNING at startup when it listens on a non-loopback address while `SIMMER_TRUSTED_PROXIES` or an `https://` `SIMMER_PUBLIC_ORIGIN` says it is behind a proxy. The stdio wrapper reads the same unit values (section 8), so nothing is repeated by hand.

Recipe pictures ([IMAGES.md](IMAGES.md)): uploads wait in `SIMMER_IMAGES_PENDING_DIR=/var/lib/simmer/pending-images` (the default under the data directory, inside `ReadWritePaths`, created 0700 by the service) until a recipe save commits them; the poller deletes expired ones. Committed pictures are ordinary files in the recipes repository, so the repository backup, `rebuild-index.sh` and the restore drill cover them; the pending area needs no backup. `simmer gc-images [--dry-run]` removes picture files no recipe mentions any more (the clean-up after bulk operations, imports and edits made on the git server). `simmer make-thumbnails [--dry-run]` gives every picture file without a thumbnail one, in one commit: run it once after upgrading to a version that makes thumbnails itself, and after pictures were pushed to the git server by hand, so that lists load the small thumbnails instead of the full pictures ([IMAGES.md](IMAGES.md#thumbnails)). `simmer strip-picture-metadata [--dry-run]` removes the hidden data (EXIF with the place a photo was taken, XMP, comments) from the picture files already stored, in one commit, renaming each cleaned picture and changing the recipes that use it: run it once after upgrading to a version that cleans uploads; the originals stay in the repository's history ([IMAGES.md](IMAGES.md#hidden-data)).

`SIMMER_LDAP_BIND_PASSWORD_FILE` and `SIMMER_SESSION_SECRET_FILE` name files the service reads **itself, as the service user** (systemd does not inject them): they must be readable by that user. A named file that is missing, unreadable or empty stops the start with a message that names it.

## 10. Backups and what recovery needs

### The recipes repository (authoritative)

With a git server, the repository there is the source of truth. Back it up **from another machine**, independently of the git server and of the Simmer server, with `scripts/backup-recipes-repo.sh`:

```bash
scripts/backup-recipes-repo.sh \
  --repo-url ssh://git@git.example.org/alex/recipes.git \
  --dest /srv/backup/recipes --keep 30 \
  --ssh-key ~/.ssh/recipes_backup_ro --known-hosts ~/.ssh/known_hosts_git
```


- It keeps a `git clone --mirror` in `DEST/mirror.git`, and on every run where the refs changed it writes a verified, self-contained `git bundle --all` into `DEST/bundles/` with a `.sha256`. It keeps the newest `--keep` bundles. Refs deleted or force-pushed upstream are pruned from the mirror, but older bundles still hold them.
- `DEST/LAST_OK` holds the time of the last successful run. Monitor its age.
- Use a **read-only** deploy key made for the backup (`ssh-keygen -t ed25519 -f ~/.ssh/recipes_backup_ro -C recipes-backup`, then add it to the repository on the git server without write access). Do not use the service's write key.
- Pin the host key in the given known_hosts file (section 12). `StrictHostKeyChecking=yes` is enforced.
- Schedule it, for example with cron on the backup machine: `17 3 * * * /path/to/scripts/backup-recipes-repo.sh … >> ~/recipes-backup.log 2>&1`. Copy `DEST` to offline or offsite storage as you do with other backups.
- Restore: `git clone DEST/bundles/<newest>.bundle recipes`, then `git push --mirror` to a new remote, or use it directly as `--repo-url` for the restore drill.

With a local repository (section 19) the same script backs up `<data directory>/recipes.git`. "Export backup" in the web UI and `simmer export-backup` ([BACKUP.md](BACKUP.md)) write the recipes as they are now, without their history. Snapshots of a virtual machine or container on the same host are quick rollback points, not a backup.

### What else recovery needs (paths only)

With the example unit and an env file. A server set up through the setup screen keeps its secret files in `<data directory>/secrets/` instead ([SETUP_API.md](SETUP_API.md)).

| Item | Where | Back up how | If lost |
|---|---|---|---|
| Release artifacts | `dist/` where you build, `/opt/simmer/releases/` on the server | keep the artifacts of installed releases | rebuild from the commit |
| Settings and secrets | `/etc/simmer/env`, `<data directory>/config.toml`, the secret files they name | protected copy (password manager or encrypted store), never in git or plain backups | set each secret anew (below) |
| MCP access token | the file named by `mcp.token_file` / `SIMMER_MCP_TOKEN_FILE`, or `<data directory>/secrets/mcp-token` | protected copy | make a new one ([MCP.md](MCP.md)); update the MCP clients |
| Webhook secret | the file named by `SIMMER_WEBHOOK_SECRET_FILE` | protected copy | make a new one; update the webhook on the git server |
| Session key | `SIMMER_SESSION_SECRET_FILE`, or `<data directory>/secrets/session-secret` | optional | a new one is made; everyone logs in again |
| LDAP bind password, LDAP CA certificate | the files named by `SIMMER_LDAP_BIND_PASSWORD_FILE` and `SIMMER_LDAP_TLS_CA` | with the directory's own records | copy again from the directory's administrator |
| Token for a recipes repository reached over https | the file named by `SIMMER_GIT_HTTPS_TOKEN_FILE` | protected copy | make a new token on the git server with write access to the one repository; replace the file; restart |
| Deploy key for the recipes (write) | `SIMMER_GIT_SSH_KEY` | not required | generate a new key as the service user, add it with write access, remove the old one |
| Git server host key pin | `SIMMER_GIT_KNOWN_HOSTS` | not required | pin again from a verified fingerprint (section 12) |
| The index | the database's recipe tables (PostgreSQL: schema `public`) | **not** backed up: it is rebuilt from the repository | `rebuild-index.sh`, or start the server on an empty database |
| Accounts | the database (PostgreSQL: schema `user_state`) | `simmer export-user-state` (below), or `simmer export-backup --with-accounts` | accounts are made again |
| Shopping lists (lists, lines, staples, stores, aisles, what was learned) | the database (PostgreSQL: schema `user_state`) | `simmer export-user-state` (below), or `simmer export-backup` (its shopping part) | lists are made again |
| The link of a list to another list app, and its secrets | the database and the settings | **not** backed up: it belongs to one installation | connect the list again |
| Density cache of weight conversion | the database (PostgreSQL: `user_state.density_cache`) | **not** backed up; kept by `rebuild-index.sh`. An administrator's entries are listed by `GET /api/admin/densities` | answers from the AI model come back with the next lookup; set an administrator's entries again ([MCP.md](MCP.md#weights)) |
| Tag and category definitions | `recipe-taxonomy.json` in the recipes repository | with the repository | none |

The index tables (`recipes` and the tables derived with it: `ingredients`, `cookware`, `steps`, `timers`, `tags`, `recipe_tags`, `recipe_images`, `image_files`, `index_diagnostics`, `identity_diagnostics`) are internal: a rebuildable index of the repository, not an interface for direct SQL. Their layout can change in any release; the `steps`, `cookware` and `timers` tables, which the server writes but never reads, may be dropped in a later release. Read recipes through the API, the MCP tools or an export.

### Accounts and shopping lists (schema `user_state`)

What the server keeps beside the recipes is the local accounts ([LOGIN.md](LOGIN.md)) and the shopping lists ([SHOPPING_LISTS.md](SHOPPING_LISTS.md)); the colour theme is kept by each browser. Neither is in the recipes repository, so the repository backup does not cover them, and they survive `rebuild-index.sh` only because that script drops schema `public` alone. Back them up with the CLI, which prints JSON on stdout (it holds password hashes, never passwords; keep it private):

```bash
# on the server, as root (rs_cli runs the binary with the service's settings, section 8)
umask 077; rs_cli export-user-state > /root/simmer-user-state-$(date +%F).json
```

Schedule it next to the other backups, for example a root cron job `23 3 * * * umask 077; f=/var/backups/simmer-user-state.json; /usr/local/bin/simmer-mcp-stdio export-user-state > "$f.new" && mv "$f.new" "$f"` (written to a new file and renamed only on success, so a failed export never empties the last good copy), and copy the file off the server with your usual backups. Restore with `rs_cli import-user-state FILE` (or `-` for stdin): every account in the file replaces the stored account of the same name, and every shopping row (a list, a line, a staple, an aisle, ...) the stored row of the same key; what the file does not have is kept, and a file with any invalid row changes nothing (accounts and lists are written in one transaction). Import runs the migrations first, so it works on a brand-new database. The accounts' format is described in [LOGIN.md](LOGIN.md#7-backup), the shopping lists' and the merge rules in [BACKUP.md](BACKUP.md#the-shopping-part). The file has version 4 since the shopping lists, and version 5 when it holds meal plan data ([BACKUP.md](BACKUP.md#versions)); older files still import and leave the lists and the plan alone. Export and import work while shopping lists are switched off (`[shopping] enabled`): the lists are kept then, and so is their backup. The restore drill exercises it (`--user-state`, section 11). Neither command touches the clone, so they do not need to run as the clone's owner.

Never print secrets into logs, chat, tickets or a repository. When making a new one, write the value straight into the file, for example `umask 077; openssl rand -hex 32 > /etc/simmer/session-secret`, and keep it out of shell history and output.

## 11. Restore drill

Rehearse recovery regularly (and after changes to the indexer, ids or taxonomy) in a **disposable** environment, never against the real server. `scripts/restore-drill.sh` performs the drill and checks the result:

1. **Baseline from the real server (read only).** On the server:
   ```bash
   /opt/simmer/current/scripts/restore-drill.sh --export-baseline /root/drill-baseline \
       --env-file /etc/simmer/env
   ```
   This writes `recipes.tsv` (id, path), `taxonomy.tsv` (kind, name, recipe count) and `indexed_head`. These are not secret. Copy the directory to the drill machine.
2. **Disposable environment.** On the development machine: `dev/pg.sh up && dev/pg.sh createdb drill`, and run the drill in the tools image (`dev/tools.Dockerfile`) on the `recipe-dev` network. Any throwaway Debian 13 VM or container with Postgres works too.
3. **Run the drill** with the release binary under test. Use the newest backup bundle to also test the backup, or the git server with a read-only key and the pinned known_hosts file to also test the host key pin:
   ```bash
   scripts/restore-drill.sh --repo-url /srv/backup/recipes/bundles/<newest>.bundle \
       --database-url postgres://recipes:recipes@recipe-dev-pg/drill --confirm-disposable drill \
       --binary ./simmer --baseline ./drill-baseline --workdir ./drill-work
   # or: --repo-url ssh://git@git.example.org/alex/recipes.git \
   #     --ssh-key ~/.ssh/recipes_backup_ro --known-hosts ~/.ssh/known_hosts_git
   ```
   The drill refuses a database whose name is in `PROTECTED_DBS` (default `recipes`; set it to the name of your real database) and a non-empty database unless `--reset` is given. It clones the repository independently, runs `simmer sync --full` (migrations, clone, full index) against the empty database, then checks:
   - the indexed commit equals the repository head,
   - every `.cook` file is indexed or reported as a parse diagnostic, and no row exists without a file,
   - blob ids equal Git's,
   - **identities**: ids are unique, except duplicates the server itself reports as an `id_conflict` identity diagnostic (a copied file; expected since stable ids), which are a **WARN** listing the paths; a duplicate without such a diagnostic is a FAIL. An un-normalised file's id equals `uuid_v5(path)` and a persistent id equals the file's own `id:` line (`ID_SCHEME=none` skips this check); with `--baseline` every (id, path) pair equals production's,
   - **taxonomy**: tags and categories with recipes, and their counts, equal the real server's. Database-only definitions are listed as the known loss,
   - **diagnostics**: parse errors are listed (with `--strict` they fail the drill),
   - **user state**: with `--user-state FILE` (a backup from `export-user-state`, section 10) the drill runs `simmer import-user-state FILE` and checks that every account of the file is in the database with the same name, role, password hash and times, and that every shopping row of the file is there by its key (a list with its name, a line with its text and whether it was removed or ticked). Accounts in the drill database that the file does not have are a WARN (`--reset` drops only `public`, never `user_state`), and so is a file without shopping lists (written before they existed). Without `--user-state` the drill WARNs that user state was not drilled. Add `--user-state /root/recipe-user-state-<date>.json` (copied from the server) to the command above.
4. **Credentials.** The drill uses a read-only key and touches no secret of the real server. When the drill models a full host loss, reissue secrets as in section 10 instead of copying them, and do not echo them.
5. **Record** the date, the binary's `--version`, the repository head and the `SUMMARY.txt` result. Then drop the database (`dev/pg.sh dropdb drill`).

## 12. Pinning the git server's SSH host key

The server runs git with `StrictHostKeyChecking=yes`, so a changed host key makes sync fail rather than silently trust it. A `known_hosts` file filled by `ssh-keyscan` trusts whatever answered first. Replace that with a key verified out of band:

1. **Get the real fingerprint from the git server itself**, through a channel that does not use the network path being verified (its console): `ssh-keygen -l -E sha256 -f /etc/ssh/ssh_host_ed25519_key.pub` for OpenSSH. A git server with its own built-in SSH server keeps its host key in its data directory; its documentation says where.
2. **Compare with what the Simmer server trusts**, as the service user:
   ```bash
   runuser -u simmer -- ssh-keygen -l -E sha256 -F '[git.example.org]:222' -f /var/lib/simmer/.ssh/known_hosts
   ```
   (`[host]:port` for a port other than 22, plain `host` otherwise.) The fingerprints must be identical.
3. **If they differ or the entry is missing, pin from the verified key**:
   ```bash
   KH=/var/lib/simmer/.ssh/known_hosts
   runuser -u simmer -- ssh-keygen -R '[git.example.org]:222' -f "$KH"
   # PUB = "ssh-ed25519 AAAA…" exactly as printed on the git server in step 1
   printf '[git.example.org]:222 %s\n' "$PUB" | runuser -u simmer -- tee -a "$KH" >/dev/null
   runuser -u simmer -- ssh-keygen -l -E sha256 -F '[git.example.org]:222' -f "$KH"   # equals step 1
   ```
4. Use the same verified line in the backup machine's known_hosts file and in restore drills, and record the fingerprint (it is public) with your recovery notes.

**What git and ssh read.** Every git command of the server ignores the service account's own git configuration (`~/.gitconfig`, `~/.config/git/config`), and ssh reads no configuration file. So nothing written into the account's home can change how git runs. What the server needs has its own setting:

- a private repository over `https://`: `storage.https_token_file` (or the variable `SIMMER_GIT_HTTPS_TOKEN_FILE`) and, when the git server wants the account's name, `storage.https_username`. The token is given only to the server named in `storage.repo_url`. A credential helper in the account's git configuration is no longer used;
- a git server whose certificate is signed by your own certificate authority: add the authority to the system's trusted certificates, or set `GIT_SSL_CAINFO=<file>` in the service's environment. An `http.sslCAInfo` line in the account's git configuration is no longer read;
- the system's git configuration (`/etc/gitconfig`) is still read. It belongs to root, not to the service.

## 13. Operating the clone only as the service user

`/var/lib/simmer/repo` belongs to the service user. Running `git` there as root triggers git's "dubious ownership" protection, and can leave root-owned files that break the service's next write. Do not add a `safe.directory` exception for root. Instead:

```bash
runuser -u simmer -- git -C /var/lib/simmer/repo status
runuser -u simmer -- git -C /var/lib/simmer/repo log --oneline -5
```

Cleanup after git was run there as root:

```bash
find /var/lib/simmer/repo ! -user simmer | head      # should print nothing
chown -R simmer:simmer /var/lib/simmer/repo          # only if it printed something
git config --global --get-all safe.directory                  # as root: remove any entry for the clone
git config --global --unset-all safe.directory '/var/lib/simmer/repo'
```

Operational scripts follow the same rule. `rebuild-index.sh --run-as simmer` runs the binary as the service user, and the stdio wrapper switches to the service user with `runuser`.

## 14. Logs

The server writes plain log lines to standard error (the journal under systemd, `docker logs` in a container). `RUST_LOG` sets the level (`info` in the example unit; `warn` for the stdio wrapper). The first line names the build: `simmer starting version=… commit=… dirty=… built=…`. A server-side failure answers the client with an `error_id` and writes the detail to the log under that id. Lines that start `CONFIGURATION WARNING` at start-up name settings that do not fit together. There is no JSON log format and no single structured line per operation.

`simmer serve` also keeps its last log lines in memory, for **Settings, Logs** (administrators only; `GET /api/settings/logs`, [SETUP_API.md](SETUP_API.md#logs)). It holds the lines that pass the same `RUST_LOG` filter, at most 2000 lines and about 1 MiB of text, the oldest dropped first; one line's message and fields are cut at 8 KiB. Nothing is written to disk: a restart empties it, and lines from before the start of this process are not there. The journal or `docker logs` stays the full record. CLI commands and `simmer mcp-stdio` keep nothing. The page's own requests to that address are not kept, so watching it does not fill it. The log lines are meant not to carry passwords, keys or tokens: the addresses of fetched pages and of the AI endpoint are logged without their query and user name.

**The meal plan's calendar feed** ([MEAL_PLAN.md](MEAL_PLAN.md) 14.7) has its secret in the address: `/api/meal-plan/feed/<token>.ics`. Simmer's own lines that name a request's path (an overloaded server, a refused host, a request cut off, the request lines at `tower_http=debug`) write `/api/meal-plan/feed/(token).ics` instead. The reverse proxy's access log has the whole address, token and all: whoever reads that log can read the plan. Keep that log private, leave the feed off, or replace the address (Settings, Meal plan) after the log was shown to someone.

## 15. Testing the scripts

```bash
scripts/test-scripts.sh                       # host: release/rollback with fakes, stdio wrapper, live-script
                                              # safety checks, backup, URL parsing, the move from
                                              # the old name (section 18)
DEV_DB=<db> dev/test-scripts-docker.sh        # Debian 13 container: also restore drill + rebuild-index
                                              # against the dev Postgres with the newest dist/ binary,
                                              # and shellcheck
```

The release tests run `install-release.sh` and `rollback.sh` in a temp directory. They use a fake `systemctl` that "runs" whatever `current` points at and a fake `curl` that answers for the running release. They cover adoption of the legacy binary, install, reinstall, rollback (twice, by name, to legacy), a failing release with automatic switch-back, both releases failing, migration warnings, tampered or dirty or wrongly labelled artifacts, stray tar entries, `--no-restart` and pruning. The readiness wait is tested with a release that answers "indexing" for a while (progress logged, then success), a degraded release, a failed unit (detected at once) and a process that never answers (`DOWN_TIMEOUT`). The schema check is tested with a fake database schema: a database too new for the legacy release (no switch-back, exit 3), one not yet migrated (switch-back), an unreadable schema, a refused and a forced rollback, and `--schema-status`. In each case **the recovery commands the script printed are executed** in the harness (with fake `systemctl`, `psql` and `runuser`) and must end with the old release current and running; the helper links are checked to resolve after a rollback to legacy. The database tests build a throwaway recipes repository from `tests/fixtures`. They run the drill on a fresh database, against a baseline with a database-only tag, from a backup bundle, and with a deliberately wrong baseline, and they run `rebuild-index.sh` with and without re-importing the database-only tag.

## 16. Giving existing recipes persistent ids

A recipe's id is the `id:` value in its YAML front matter when it has one; that id survives renames. A file without one is "un-normalised": its id is derived from its path (UUID v5 of the repository-relative path in the namespace `72656369-7065-2d73-6572-7665722d7631`, for example `garlic-pasta.cook` → `4380bdd6-9afa-53d0-b469-947a22366a98`), so a rename changes it. Recipes created or imported through the application always get an id written into the file. Files that reach the repository any other way (pushed, edited on the git server) stay un-normalised until they are normalised.

This matters when you point Simmer at a repository of `.cook` files that it did not write. `simmer assign-ids` writes every such recipe's **current** path-derived id into its front matter in one commit, so every existing link keeps working:

1. **Look first.** `rs_cli assign-ids --dry-run` lists every path, its current id, the id that would be written and every file that would be skipped and why: `>>`-only files (their metadata would have to move into front matter, which rewrites every metadata line; they are skipped unless `--convert-meta-lines` is given), malformed front matter, duplicate keys, and an existing `id` that is not a UUID. Fix those by hand first if you want them included, or leave them un-normalised (they keep working; normalise one later with `POST /api/recipes/{id}/normalize-id`).
2. **Expect side effects.** It is one commit that changes every normalised recipe file, so **every such recipe's revision changes**. An open edit form or an MCP client holding an older revision gets `409 revision_mismatch` on its next save and must reload. Run it when nobody is editing.
3. **Run it**: `rs_cli assign-ids --idempotency-key ids-$(date +%F) > ids-report.json`. It takes the same repository lock as the service, so it is safe while the service runs. The API equivalent is `POST /api/admin/assign-ids` (an administrator's session) with body `{"dry_run": true}` or `{}` and an `Idempotency-Key` header; there is no MCP tool for it. It goes through the standard write path. **If the answer is lost or reports `outcome_unknown`, run it again with the same idempotency key**: it returns the original commit with `"replayed": true` instead of committing again. Running it again with a new key commits nothing, because every recipe then has an id.
4. **Verify.** `GET /api/sync/status` → `identity_diagnostics` should be empty, and the commit should add one line to each file (`git show --numstat`). The only recipes whose id changes are the ones the report lists as `assign_random_id`: their path-derived id was already another recipe's persistent id.
5. **Undo** with a `git revert` of that commit, made in another clone with write access and pushed (never in the service's own clone); then `rs_cli sync`. After the revert every recipe is un-normalised again and has its path-derived id.

**Duplicate ids.** Copying a `.cook` file on the git server copies its id. The indexer then records an `id_conflict` diagnostic naming every file (in `/api/sync/status`), keeps all files readable and writable by path, and refuses writes addressed by the shared id (409, `reason: id_conflict`, `paths`). Reads by that id go to the file that carried it first in history, if history decides. Repair with `POST /api/recipes/{path}/new-id` (URL-encode `/` in a path as `%2F`) on the copy: it gets a fresh random id in one commit. Synchronisation never repairs anything by itself.

## 17. Startup, readiness and degraded mode

**First start with the git server unreachable.** At startup the server fetches the recipes repository and indexes it. If the fetch fails but a usable clone exists (`/var/lib/simmer/repo` with a remote-tracking branch), it indexes the clone's last fetched state (`origin/<branch>`, keeping any local commits not yet pushed) and becomes ready in **degraded** mode instead of staying unavailable. It then retries the fetch in the background with a short capped backoff (2, 4, 8, 16, 30, 30, ... seconds) until it succeeds, and the normal poller (`SIMMER_SYNC_INTERVAL_SECS`) keeps running. Without any clone it cannot serve anything: `/ready` stays 503 (`status` `not_ready`, startup `state` `retrying`) while it retries.

While degraded:

- reads work and serve the last fetched recipes;
- every write fails cleanly before anything is changed: `502 not_saved`. The client sees the fixed message "not saved: the recipe repository did not accept the change; nothing was written, and retrying is safe" with an `error_id`; the journal line with that id carries the detail ("cannot reach the recipe repository, nothing was saved; the server keeps serving the last known recipes ..."). Retrying later with the same idempotency key is safe;
- `/ready` answers **200** with `"ready": true`, `"status": "degraded"`, `"degraded": true`, `checks.remote` `{ok: false, error, unreachable_since}` and `startup` `{state, attempts, next_retry_secs}`; `/api/sync/status` adds `remote_reachable`, `remote_error`, `remote_unreachable_since`. Both endpoints are open to everyone, so `error` and `remote_error` are a fixed text ("cannot reach the recipe repository"). git's own message, which names the remote's host, user and paths, is in the journal: a `cannot reach the recipe repository` warning, logged when the remote becomes unreachable and again when the message changes (`journalctl -u simmer | grep 'cannot reach the recipe repository'`).

`/ready` `status` values: `ready`, `degraded`, `indexing` (503: the first full index is running), `not_ready` (503: no usable clone or index yet), `database_unavailable` (503). `install-release.sh` waits through `indexing` and treats `degraded` as ready (section 5).

**Webhook "own push".** A push webhook is ignored as the server's own push only when its `after` commit is one this server process pushed itself (it remembers the last 256 commits it pushed). An own push the server does not remember (e.g. after a restart) just triggers a harmless sync.

## 18. Moving an installation from the old name

The program was called `recipe-server` before it was renamed to Simmer. Examples below use the service user `simmer`; an installation that kept its old user `recipes` uses that name instead. The rename changed the binary, the service, the installed paths, the session cookie and the default commit author name. It did not change any setting name, the database, the system user `recipes`, the recipe files or the commit trailers.

| | before | now |
|---|---|---|
| Binary, wrapper | `/usr/local/bin/recipe-server`, `recipe-server-mcp-stdio` | `/usr/local/bin/simmer`, `simmer-mcp-stdio` |
| Helper links | `/usr/local/sbin/recipe-server-{install-release,rollback,rebuild-index}` | `/usr/local/sbin/simmer-{install-release,rollback,rebuild-index}` |
| Unit | `recipe-server.service` | `simmer.service` |
| Releases | `/opt/recipe-server` | `/opt/simmer` |
| Settings and secrets | `/etc/recipe-server` | `/etc/simmer` |
| Clone, lock, import, pending images | `/var/lib/recipe-server` | `/var/lib/simmer` |
| Artifact | `recipe-server-<id>.tar.gz` | `simmer-<id>.tar.gz` |
| Session cookie | `recipe_session` | `simmer_session` (no fallback: every user logs in once more) |
| Default `GIT_AUTHOR_NAME` | `recipe-server` | `Simmer` (the address did not change with the rename; since the settings release it is no longer built in, see section 20) |
| Rescued commits | `refs/recipe-server/orphaned/<sha>` | `refs/simmer/orphaned/<sha>` |

### The move

`scripts/migrate-from-recipe-server.sh` moves an installation made under the old names. It is run once, as root, from the **extracted Simmer artifact**: the installed release's own scripts still use the old names, and the old `install-release.sh` refuses a `simmer-<id>` artifact.

Take a snapshot or a backup of the machine first; it is the simple way back.

```bash
# as root on the server, with simmer-<id>.tar.gz and its .sha256 in /root
cd /root && sha256sum -c simmer-<id>.tar.gz.sha256
mkdir -p /root/simmer-install && tar -xzf simmer-<id>.tar.gz -C /root/simmer-install
S=/root/simmer-install/simmer-<id>/scripts
$S/migrate-from-recipe-server.sh --dry-run     # prints every step, changes nothing
$S/migrate-from-recipe-server.sh               # the service is stopped from here on
$S/install-release.sh /root/simmer-<id>.tar.gz # installs simmer.service and the links, starts, waits for /ready
systemctl enable simmer                        # the old unit was disabled; without this nothing starts at boot
```

What the script does:

1. Stops and disables `recipe-server.service`, removes its unit file, reloads systemd. If the service is still active after the stop, it ends there and moves nothing.
2. Moves `/opt/recipe-server`, `/etc/recipe-server` and `/var/lib/recipe-server` to the new names and leaves a symlink from each old path to the new one.
3. Removes the old links in `/usr/local/bin` and `/usr/local/sbin`.

It refuses, before changing anything, when any part of the new layout already exists (a second run is refused for that reason), when there is no old installation, when an old directory is a mount point, or when `/usr/local/bin/recipe-server` is a plain file (an installation from before section 7). It installs and starts nothing; that is `install-release.sh`'s job.

**Why the symlinks stay.** The env file names secrets by absolute path (`SESSION_SECRET_FILE=/etc/recipe-server/session-secret`, perhaps `REPO_DIR`, `GIT_SSH_KEY`, `IMPORT_ROOTS`), and the home directory of the user `recipes` in `/etc/passwd` may be `/var/lib/recipe-server` (`getent passwd recipes`). All of these keep working through the symlinks. To remove the symlinks later: change those paths in `/etc/simmer/env` to the new names, run `usermod -d /var/lib/simmer recipes` if the home directory had the old name, check that `grep -rn recipe-server /etc/simmer/env /var/lib/simmer/repo/.git/config` prints nothing, restart, and only then delete the three symlinks. `simmer.service` itself uses only the new paths.

**The names in the env file.** The old variable names keep working, with a warning at start, so the env file can stay as it is, with one exception: a setting must not be given under both names with different values. That happens when a drop-in written for Simmer sets, say, `SIMMER_SESSION_SECRET_FILE` while the env file still has `SESSION_SECRET`: the server refuses to start and names the two. Before installing such a drop-in, give the names in `/etc/simmer/env` the `SIMMER_` prefix (keep a copy of the file) and check with `simmer-admin check-config`. `DATABASE_URL` keeps its name: the release scripts read it from the env file under that name.

**After the move.**

- The MCP client's stdio command changes to `ssh root@simmer.example.org /usr/local/bin/simmer-mcp-stdio`. Cron jobs and backup scripts that call `/usr/local/bin/recipe-server-mcp-stdio` or `recipe-server-*` need the new names.
- Every web user logs in once more (the cookie has a new name).
- New commits are made as `Simmer <address>` unless `GIT_AUTHOR_NAME` is set. Commits made earlier as `recipe-server <address>` still count as the server's own operation records (replays of an `Idempotency-Key` inside the replay window), as long as `GIT_AUTHOR_NAME` is unset or `Simmer`.
- **Rescued commits.** Nothing in the program reads the references it writes under `refs/simmer/orphaned/`; they are kept for the operator. References written before the rename stay where they are, under `refs/recipe-server/orphaned/`, and are not moved. To list both: `runuser -u simmer -- git -C /var/lib/simmer/repo for-each-ref refs/simmer/orphaned refs/recipe-server/orphaned`.
- The releases installed before the rename stay in `/opt/simmer/releases` until they are pruned. `simmer-rollback` refuses them and a failed install does not switch back to them (they have `bin/recipe-server` and `recipe-server.service`, which the Simmer scripts do not manage). If the first Simmer release does not become ready, the installer exits 3 and leaves it in place: fix it forward, or go back by hand as below.

### Going back to a release from before the rename (manual)

This was written from the scripts and the unit files and tested only as far as `scripts/tests/` goes (the refusals above). **It has not been run on a real systemd host.** Restoring the snapshot taken before the move returns the whole machine; commits made since stay in the recipes repository.


The directories stay where they are (under the new names, reached through the symlinks); only the unit, the links and `current` go back. As root:

```bash
OLD=<id of the release from before the rename>        # simmer-install-release --list
systemctl disable --now simmer

# 1. The database. The old binary refuses a database with migrations it does not know.
/opt/simmer/current/scripts/install-release.sh --schema-status
#    If it says the old release CANNOT run on the database, rebuild the index with the old binary
#    (section 6: logs every web user out, keeps the accounts):
/opt/simmer/current/scripts/rebuild-index.sh --env-file /etc/simmer/env --run-as simmer \
    --confirm simmer --binary /opt/simmer/releases/$OLD/bin/recipe-server

# 2. Remove the Simmer entry points and unit.
rm -f /usr/local/bin/simmer /usr/local/bin/simmer-mcp-stdio /usr/local/bin/simmer-admin /usr/local/sbin/simmer-*
rm -f /etc/systemd/system/simmer.service

# 3. Point current at the old release and put the old entry points and unit back.
ln -sfn releases/$OLD /opt/simmer/current
ln -s /opt/recipe-server/current/bin/recipe-server /usr/local/bin/recipe-server
ln -s /opt/recipe-server/current/deploy/recipe-server-mcp-stdio /usr/local/bin/recipe-server-mcp-stdio
for s in install-release rollback rebuild-index; do
  ln -s /opt/recipe-server/releases/$OLD/scripts/$s.sh /usr/local/sbin/recipe-server-$s
done
install -m 0644 /opt/simmer/releases/$OLD/deploy/recipe-server.service /etc/systemd/system/recipe-server.service
systemctl daemon-reload
systemctl enable --now recipe-server
curl -s http://127.0.0.1:8080/ready
```

Notes:

- The old unit and the old scripts use the old paths, which resolve through the three symlinks. Do not delete the symlinks while an old release may still be needed.
- Users log in again (the old binary reads the cookie `recipe_session`).
- Commits the Simmer release made as `Simmer <address>` are not operation records for the old binary: a client that retries a request first sent to the Simmer release, with the same `Idempotency-Key`, may get it applied a second time. Setting `GIT_AUTHOR_NAME=Simmer` in the env file before starting the old release avoids that, at the cost of the same gap for commits older than the rename.
- To go forward again: `systemctl disable --now recipe-server`, remove the old unit file and the old links from step 3, `systemctl daemon-reload`, then run the Simmer artifact's `install-release.sh` and `systemctl enable simmer`. Do not run the migration script again; the directories are already in place and it would refuse.

### Names kept from before the rename

A few old names are part of stored data and stay: the commit trailers the server writes and reads (`Recipe-Server-Op-Id`, `Recipe-Server-Caller`, `Recipe-Server-Op-Type`, `Recipe-Server-Request-Hash`), the namespace of path-derived recipe ids (the ASCII bytes `recipe-server-v1`), the format name in a user-state export (`recipe-server-user-state`), and the text of database migrations that were already applied.

## 19. Recipes in a local repository

The server does not need a git server. Give it a `file://` URL and it keeps the recipes in a bare git repository on its own disk:

```
SIMMER_REPO_URL=file:///var/lib/simmer/recipes.git
```

`SIMMER_REPO_BRANCH`, `SIMMER_REPO_DIR` and the commit identity (`SIMMER_GIT_AUTHOR_NAME`, `SIMMER_GIT_AUTHOR_EMAIL`) work as with any other repository. `SIMMER_GIT_SSH_KEY` and `SIMMER_GIT_KNOWN_HOSTS` are not used: leave them unset. The path must be absolute, writable by the service user (for the systemd unit: inside `ReadWritePaths`) and outside `SIMMER_REPO_DIR`.

**What the server creates.** On the first start, before it has a clone in `SIMMER_REPO_DIR`, the server looks at the path:

| At the path | What happens |
|---|---|
| nothing, or an empty directory | a bare repository is created there (parent directories too) with one empty commit on `SIMMER_REPO_BRANCH` |
| a bare repository without any commit (`git init --bare`) | it gets that first commit; its `HEAD` is pointed at `SIMMER_REPO_BRANCH` |
| a repository that already has commits | nothing is changed |
| a file, or a directory that is not a git repository | the server refuses to start and names the path; nothing is deleted or overwritten |

The first commit holds no file (message "Start the recipe collection", made by the configured commit identity); it only gives the branch a start, so the normal clone and index work. After that the local repository is used exactly like a remote one: the server clones it into `SIMMER_REPO_DIR`, pushes every change to it and polls it, and commits made in it by other means are picked up by the poll or `simmer sync`. Once a clone exists the server never creates the repository again: if the path is missing later (a volume that is not mounted, a deleted directory), the server reports the repository as unreachable (section 17) instead of starting a new, empty collection behind your back. A repository that has commits but not `SIMMER_REPO_BRANCH` is left alone too, and the start fails as it did before ("Remote branch ... not found"): check `SIMMER_REPO_BRANCH`.

**Back it up.** With a local repository that directory is the only copy of your recipes and their pictures. The clone in `SIMMER_REPO_DIR` and the database are working copies and are not a backup. Back the directory up to another machine, either with your file backup or with the backup script, which makes verified bundles and needs no key for a local path (section 10):

```bash
scripts/backup-recipes-repo.sh --repo-url file:///var/lib/simmer/recipes.git --dest /srv/backup/recipes --keep 30
```

Restore by cloning a bundle into place while the service is stopped: `git clone --bare DEST/bundles/<newest>.bundle /var/lib/simmer/recipes.git`, remove `SIMMER_REPO_DIR`, start the service and run `simmer sync --full`.

**Moving to a git server later.** History and ids are kept, and the index stays valid because the commits are the same:

1. Create an empty repository on the git server and give the service a deploy key with write access (section 12 for the host key).
2. Stop the service.
3. As the service user, push everything: `git --git-dir=/var/lib/simmer/recipes.git push --mirror ssh://git@example.org/me/recipes.git`
4. Set `SIMMER_REPO_URL` to that address, and `SIMMER_GIT_SSH_KEY` and `SIMMER_GIT_KNOWN_HOSTS`.
5. Move the old clone (`SIMMER_REPO_DIR`) away. The server refuses to use a clone whose origin is not the configured `SIMMER_REPO_URL`, and makes a new one.
6. Start the service and check `/ready`. Keep the local repository until you have seen a change arrive on the git server.

## 20. Settings: data directory, config file, variables

The reference for every setting is [SETTINGS.md](SETTINGS.md) (generated from the table in `src/config/settings.rs`). This section is what an operator needs to know around it.

**Where a value comes from.** For each setting, the first of: the flag (`--data-dir`, `--config`), the variable `SIMMER_<NAME>`, the old variable `<NAME>` from before the prefix, the config file, the default. An empty value counts as unset.

**The data directory** (`SIMMER_DATA_DIR`, `--data-dir`) is where the server keeps what it writes unless another setting names a place: `config.toml`, the local recipe repository `recipes.git` (section 19), the clone `repo` and its lock file `repo.lock`, `import` and `pending-images`. With nothing set it is `$XDG_DATA_HOME/simmer`, else `$HOME/.local/share/simmer`. `serve` and `mcp-stdio` create it; other commands do not. It must be on a local disk. A SQLite database is copied into `backups/` there before a newer release changes it ([INSTALL.md](INSTALL.md), "Upgrading"). The systemd unit sets `SIMMER_DATA_DIR=/var/lib/simmer`.

**The config file** is TOML, optional, at `<data directory>/config.toml` unless `--config` or `SIMMER_CONFIG` names another (a file named that way must exist). It starts with `version = 1`. An unknown key or table stops the start with a message that names the key and the file. `deploy/config.example.toml` lists every key with its default. A variable wins over the file, so a setting can move from the env file into the config file one at a time: add it to the file, remove the variable, check.

**Who may do what** is the `[access]` table: one level (`anyone`, `user`, `admin`, `off`) for each of the groups `read`, `add`, `modify`, `remove`, `note`, `ai` and `admin`, and a `preset` (`kiosk`, `shared`, `private`) that fills them in. With nothing set the preset is `shared`: reading is open, changes and the AI features need a login, the administration features an administrator. The access token works on `/mcp` only, never on `/api/...`. Groups, levels, presets, the answers a refused request gets, and the protection that applies when changes are open to everyone are in [ACCESS.md](ACCESS.md).

**Secrets** (the database address, the access token, the webhook secret, the session secret, the LDAP password, the API keys) are not written into the config file. The file names another file with the key ending in `_file`; a secret written directly into it is refused. As variables both forms exist (`SIMMER_MCP_TOKEN`, `SIMMER_MCP_TOKEN_FILE`). A named secret file that is missing, unreadable or empty stops the start.

**Checking.** `simmer check-config` loads the settings exactly as the server does, prints each one with its value and where it came from (default, file, variable, old variable name), shows secrets only as "(set, hidden)", lists what is on and off, and exits with status 1 and a message when the settings are not valid. It contacts nothing: not the database, the repository, LDAP or the AI endpoint. Under systemd, run it with the service's environment:


```bash
/usr/local/bin/simmer-mcp-stdio check-config
```

The wrapper removes the HTTP-only secrets (section 8), so the session secret, the access token, the webhook secret and the LDAP password show as "(not set)" there and login shows as off. To see those four as the service has them, read them in the unit and the env file, or run `check-config` with the variables set by hand.

**With nothing configured** `simmer serve` needs only `git` on the `PATH` and starts in setup mode: it serves the setup screen and nothing else until setup is finished ([SETUP_API.md](SETUP_API.md)). With `SIMMER_SETUP=skip` it runs on its defaults instead: a SQLite database (`simmer.db`) and a local recipe repository in the data directory, reading open to everyone, local accounts on with no account made yet (`simmer set-admin-password` makes the administrator, or a password file named by `SIMMER_ADMIN_PASSWORD_FILE` does at the start), no MCP access token (so `/mcp` lets nobody in; `mcp.mode` is `read-write` when unset, and the setup screen writes `off`), and the AI features unavailable because no endpoint is set.


### Encrypted connections to PostgreSQL

The server speaks TLS to PostgreSQL (with the system's OpenSSL, the same library it uses for
LDAP and HTTPS). Whether a connection is encrypted is decided by `sslmode` in the database
address:

| `sslmode` | Encrypted | The server's certificate |
|---|---|---|
| `disable` | never | not used |
| `prefer`, **also what an address without `sslmode` means** | only if the server offers TLS; otherwise a plain connection, without a word | not checked |
| `require` | always, or no connection | not checked: protects against listening, not against someone posing as the database server |
| `verify-ca` | always, or no connection | signed by an authority this server trusts; the name is not checked |
| `verify-full` | always, or no connection | signed by an authority this server trusts **and** made out to the host name in the address |

`prefer` never guarantees encryption: a server without TLS, or anyone on the way who answers
for it, gets the password and every query in clear text. When the database is on another
computer, use `verify-full`, or at least `require`. On one machine, or between two
containers of the compose example on their own network, a plain connection is common.

`verify-full` and `verify-ca` need the authority that signed the database server's
certificate: either in the system's trusted certificates (the image and Debian:
`ca-certificates`), or as a PEM file named with `sslrootcert`, readable by the server's user
(in a container, a file mounted into it):

```
postgres://simmer:<password>@db.example.org:5432/simmer?sslmode=verify-full&sslrootcert=/data/secrets/db-ca.crt
```

The setup screen's Test and the settings page take the same address. When the encrypted
connection fails, the server does not start and says why, without the address or its password:
for example `database: error occurred while attempting to establish a TLS connection: server
does not support TLS` (`require` or stricter against a server without TLS), `... certificate
verify failed ... (unable to get local issuer certificate)` (the authority is not known: check
`sslrootcert`), or `... (hostname mismatch)` (the address names the server by a name its
certificate does not carry). The setup screen's Test says only "the encrypted connection
failed".

`rebuild-index.sh`, `restore-drill.sh` and the schema check of `install-release.sh` (section 5) run `psql` with the same `sslmode` and
`sslrootcert` as the address names. `dev/pg-tls-live.sh` checks all of the above against a
throwaway server ([dev/README.md](../dev/README.md)).

### Memory of a SQLite server

Three settings in `[database]` decide what the SQLite database adds to the server's memory
([SETTINGS.md](SETTINGS.md)): `sqlite_cache_bytes` (`SIMMER_SQLITE_CACHE_BYTES`, default 4 MiB), the
page cache of **each** of the up to 8 connections, so up to 32 MiB of the process's own memory;
`sqlite_mmap_bytes` (`SIMMER_SQLITE_MMAP_BYTES`, default 128 MiB), how much of the file is read
through a memory map; and `sqlite_temp_store` (`SIMMER_SQLITE_TEMP_STORE`, default `memory`). Mapped
pages are the kernel's file cache: shared by all connections, dropped under memory pressure like
any cached file, and not part of the process's own (anonymous) memory. Tools that add up the
resident size of a process count them once per connection that maps them, so `RSS` overstates them.

The defaults were chosen in a 512 MB container (the smallest supported deployment, no swap) with
2,500 recipes and 1,000 pictures, eight clients reading lists, searches, facets, recipes and
pictures without pause, full reindexes one after another, and the picture cache and two picture
readers at their defaults. Peak anonymous memory of the container (server and git processes):

| `cache_bytes` | `mmap_bytes` | `temp_store` | Peak anonymous memory |
|---:|---:|---|---:|
| 2 MiB | 0 | file | 152 MiB |
| 2 MiB | 128 MiB | memory | 152 MiB |
| **4 MiB** | **128 MiB** | **memory** | **171 MiB** |
| 8 MiB | 64 MiB | memory | 198 MiB |
| 16 MiB | 128 MiB | memory | 264 MiB |

Each MiB of `cache_bytes` costs about 8 MiB at the peak (one per connection); the memory map and
`temp_store` cost no anonymous memory here, and reads and reindexes were no faster with a larger
cache once the map was on. With the defaults about 340 MB of the 512 MB stay for the program
itself and the file cache. Raise `cache_bytes` only on a machine with memory to spare. Under that
load the write-ahead log (`simmer.db-wal`) grew to 165–290 MB, because readers that never pause
keep a checkpoint from finishing: give the data directory room for it.

### A clean stop

`serve` ends on SIGTERM (`systemctl stop`, `docker stop`) as it does on Ctrl-C: it stops accepting connections, lets requests in flight finish for up to 8 seconds, logs `stopped` and exits with status 0. A second signal ends it at once. A request cut off at the end of the 8 seconds is in the same position as after a crash: a write is either in the repository or not, and the next start reconciles the clone and the index with the repository (section 17). `mcp-stdio` and the one-off commands end on the signal immediately, as before.

## 21. Command line

```
simmer [--data-dir DIR] [--config FILE] <command>   the two flags go before the command
simmer [serve]                 HTTP server (the default): web UI, API, /mcp, webhook, poller, automatic yt-dlp check
simmer mcp-stdio               MCP over stdin/stdout
simmer check-config            print every setting, its value and its source (secrets hidden); status 1 if invalid
simmer set-admin-password      create the local administrator `admin` or give it a new password (LOGIN.md);
                               on a systemd host: sudo simmer-admin set-admin-password
simmer sync [--full]           fetch and index; prints a JSON report
simmer export-backup FILE [--with-accounts]   write a backup archive: recipes, pictures, definitions, shopping lists (BACKUP.md)
simmer import FILE [--on-certain C] [--on-probable C] [--with-accounts] [--dry-run]   merge a backup archive or recipe files, one commit
simmer import-dir DIR          import every .cook file below DIR in one commit
simmer export-dir DIR          write every indexed recipe's .cook text into DIR (reads the index only)
simmer export-user-state       print the accounts and the shopping lists as JSON (section 10)
simmer import-user-state FILE  restore them from such a file ("-" = stdin; all or nothing)
simmer assign-ids [--dry-run] [--convert-meta-lines] [--idempotency-key KEY]   section 16
simmer gc-images [--dry-run]   remove picture files no recipe mentions any more, in one commit (IMAGES.md)
simmer make-thumbnails [--dry-run]   make the missing thumbnails of the pictures in the repository, in one commit (IMAGES.md)
simmer strip-picture-metadata [--dry-run]   remove hidden data (EXIF, GPS, XMP) from the stored pictures, in one commit (IMAGES.md)
simmer export-taxonomy [--apply]   move database-only tag and category definitions into recipe-taxonomy.json (TAXONOMY.md)
simmer healthcheck             ask the server on this machine for /ready; status 0 when healthy (the image's health check)
simmer parity-table            print the endpoint table of MCP.md
simmer settings-doc [--example]   print SETTINGS.md, or with --example deploy/config.example.toml
simmer --version               version, commit and build time
```

Commands that touch the clone refuse to run as a user other than the clone's owner, so the clone never gets files of another user; with a SQLite database the same holds for the database file. Under systemd run them through the wrapper (section 8, "Running CLI commands"). Every command reads the same settings as the server.

## 22. Limits and overload

Simmer protects itself against a visitor who sends many requests, or slow ones, so that one
person cannot stall the server, its database or its disk for the others. The numbers are
named constants in `src/overload.rs` (provisional, chosen for a household server on a small
machine); none is a setting. Errors have the usual shape, `{"error": {"code", "message"}}`.

### Limits

| What | Limit | What a client sees |
|---|---|---|
| Time to send a request head (HTTP/1.1), and how long an idle keep-alive connection stays open | 10 seconds | the connection is closed. A client that sends nothing at all, or only part of the HTTP/2 preface, is closed after the same time |
| Open connections | 1024 | further connections are not accepted; they wait in the system's listen queue until one closes (the client's own connect timeout applies) |
| Requests served at once | 256 | 503 `overloaded`, `Retry-After: 2`, at once (nothing queues) |
| Of those, requests without a session | 64 | 503 `overloaded`, `Retry-After: 2`. Logged-in users, the administrator and assistants with the shared token are still served |
| Time until the head of an answer, ordinary routes | 30 seconds | 503 `timed_out`. A read is stopped. A change is not stopped: it runs to its end, and the answer says it may still be saved (reload before sending it again) |
| Time until the head of an answer, long routes | none | (the AI, pictures, imports, exports, the sync, collection-wide changes, tests of settings, yt-dlp, the shopping destination, `/mcp`; the list is `LONG_ROUTES` in `src/overload.rs`) |
| A streamed answer (a picture file, an export, an event stream of `/mcp`) | keeps its request's slots until it ends, 30 seconds at most | nothing; after that the download goes on outside the count |
| History reads (a recipe's versions, one version, a diff; also over MCP) | 2 at once; a further one waits up to 3 seconds | 503 `overloaded`, `Retry-After: 2` |
| Body of `POST /api/webhooks/forgejo` | 1 MiB | 413 `payload_too_large`. Without a webhook secret on the server, or without a signature header, the answer is 401 before the body is read |
| Body of `POST /mcp` | the largest tool input plus 64 KiB: the largest of the draft body limit (`DRAFT_MAX_IMAGES` pictures of `DRAFT_MAX_IMAGE_BYTES` in base64, about 32 MiB by default), the picture upload limit and the 25 MiB of `POST /api/import` | 413 `payload_too_large` |
| Search text (`q` on `GET /api/recipes`, `GET /api/facets`, the `recipes_search` tool) | 256 characters, 32 terms, 8 alternatives joined with `or` (`src/db/fts.rs`) | 400 `bad_request` that names the limit |
| Exports of the collection (all five routes, [BACKUP.md](BACKUP.md#limits-of-the-export)) | 4 at once, of which 2 without a session; no progress for 30 seconds or 15 minutes in all ends the download (`src/export_lane.rs`) | 503 `unavailable`, `Retry-After: 30`, at once; a download that is ended stops short of its length |
| Recipes named in `POST /api/backup/export` | 500 | 400 `bad_request` |
| Decoded picture ([IMAGES.md](IMAGES.md)) | 40 megapixels (16384 pixels a side), at most 320 MiB for all decoding at once; a picture estimated over 80 MiB is decoded alone (`src/imagegen.rs`) | over the limit: no thumbnail, `make-thumbnails` reason `too_large`, a warning on a picture draft, 502 for an AI picture. Storing and serving are not affected |
| Login attempts (`POST /api/login`, `PUT /api/me/password`), per client address: an IPv4 address, or the /64 network of an IPv6 address | 30 in 5 minutes; none for loopback or an unknown address (`src/auth.rs`) | 429 `busy` at once, `Retry-After` the seconds until the window ends ([LOGIN.md](LOGIN.md#too-many-attempts)) |
| Login attempts per client address and name | 8 in 5 minutes | 429 `busy`, `Retry-After` as above |
| Login attempts per name, from places the name has not logged in from before | 20 in 15 minutes (at most 1,920 a day); a place it logged in from (the last 32, for 180 days) is not counted | 429 `busy`, `Retry-After` at most 15 minutes. From a new place during an attack: log in from home or wait; `simmer set-admin-password` changes the password but does not lift this limit |
| Counts of the login limits | 10,000 (`LOGIN_RATE_MAX_ENTRIES`) | ended windows are dropped, then the oldest count below its limit. When every count is at its limit, an attempt that needs a new count gets 429 `busy` until the first window ends |
| Changes without a login (open editing), per client address: an IPv4 address or an IPv6 /64 | `access.open_write_limit` (60) per `access.open_write_window_secs` (60 seconds); 10,000 addresses, then the oldest is forgotten (`src/access.rs`) | 429 `busy` with `Retry-After` ([ACCESS.md](ACCESS.md)) |
| Wrong setup codes, per client address (setup mode only) | 10 in 60 seconds; 4,096 addresses, then new ones share one count (`src/setup/mod.rs`) | a wrong code gets 429 `too_many_attempts` with `Retry-After`; the right code is always accepted ([SETUP_API.md](SETUP_API.md)) |
| Wrong bearer tokens at `/mcp`, per client address: an IPv4 address or an IPv6 /64 | 10 in 60 seconds; 4,096 addresses, then new ones share one count (`src/mcp_token.rs`, provisional) | a wrong token gets 429 `too_many_attempts` with `Retry-After`; the right token (shared or sign-in) is always accepted; a request without a bearer token is not counted ([MCP.md](MCP.md)) |
| Meal plan: entries on one day | 40 (`src/service/meal_plan.rs`) | 400 `bad_request`, reason `day_full`. A day already over it stays readable; only adding is refused |
| Meal plan: days of one read | 92 | 400 `bad_request` |
| Meal plan: entries of one import | 10,000 for ordinary users, 40 on one day for everyone, 16 MiB per archive plan part | the meal plan part of the import is refused with a message; the rest is taken |
| Meal plan: accepted days | 1900-01-01 to 9999-12-31 | 400 `bad_request` |
| An answer of the shopping destination (CalDAV server, Home Assistant, also a WebSocket message of Home Assistant) | 8 MiB; of an error answer only the first 64 KiB are read (`MAX_ANSWER`, `MAX_ERROR_ANSWER` in `src/shopping_sync/mod.rs`) | the sync fails with "the answer of ... is larger than 8 MiB" as the destination's last error; a `Content-Length` over the limit is refused before reading. Addresses from a CalDAV answer are asked only on the configured server ([SHOPPING_DESTINATIONS.md](SHOPPING_DESTINATIONS.md#caldav)) |
| The live preview, scaling and the weight conversion | share the computation lane (two at a time) with the bulk operations | a busy lane makes them wait, not fail |
| Body of every other route without a limit of its own | 25 MiB | 413 |

`/health` and `/ready` are outside both counts of requests in flight, so the container's
health check and a proxy's keep working while the server is full.

**Without a session** means: no session cookie with a valid signature that has not expired,
and on `/mcp` not the shared token. This is decided before any handler runs and without the
database. A cookie that passes this check but whose session was ended counts as a session
here and is still refused by the login check. A sign-in token (OIDC) on `/mcp` counts as
without a session until it has been checked; once accepted, its request leaves the anonymous
count. So during a flood of anonymous requests an assistant that signs in may be told 503
before its token is looked at; one with the shared token is not.

**Changes that take longer than 30 seconds** (waiting for the repository behind another long
write, a slow git server) are answered 503 `timed_out` while they go on. They keep their
request's slots until they end. A client should reload, or ask `GET /api/operations/{id}`
when it sent an `Idempotency-Key`, before sending the change again.

### What the reverse proxy should add

Simmer's own limits are per server, not per client address. A proxy in front of it can limit
each address, and should close slow clients before they reach Simmer:

- **Caddy** (the examples in `deploy/` set the first two): `servers { timeouts { read_header 10s
  idle 5m } }` in the global options. Leave `read_body` and `write` unset, or long enough for
  an upload of a draft with pictures and for an export on a slow line. Caddy has no limit per
  address of its own; a rate limit needs a plugin (for example `caddy-ratelimit`).
- **Any proxy that keeps connections to Simmer open for reuse** must give up an idle one
  before Simmer closes it after 10 seconds; otherwise a request sent at that moment can fail
  with 502. Caddy keeps them for 2 minutes by default: set `keepalive 5s` in the
  `transport http` block of `reverse_proxy` (the examples in `deploy/` do). nginx opens a new
  connection for each request unless an `upstream` block with `keepalive` says otherwise; if
  yours does, set `keepalive_timeout 5s` in that block.
- **nginx**: `client_header_timeout 10s; keepalive_timeout 75s; client_max_body_size 40m;` and
  per address `limit_conn_zone $binary_remote_addr zone=simmer_conn:10m; limit_conn
  simmer_conn 32;` (a rate limit with `limit_req_zone` / `limit_req` as wanted). In the
  `location` that proxies to Simmer, raise `proxy_read_timeout` (default 60 seconds) to 600
  seconds or more: AI drafts and imports can take minutes before their answer starts, and
  `/mcp` event streams stay open. Turn off `proxy_buffering` for `/mcp`.

Simmer sends its own browser security headers (`Content-Security-Policy`, `nosniff`,
`Referrer-Policy`, `X-Frame-Options`; [HTTPS_ROLLOUT.md](HTTPS_ROLLOUT.md#1-what-the-server-does)).
A proxy adds `Strict-Transport-Security` once HTTPS works, and none of the others. To let a
dashboard show Simmer in a frame, list the dashboard's site in `server.frame_origins` (Settings,
"How this server is reached"); do not remove the headers in the proxy
([HOME_ASSISTANT.md](HOME_ASSISTANT.md#simmer-in-a-dashboard-panel)).

**Calendar apps** that subscribe to the meal plan's feed send requests without a session: each
takes one of the 64 places above while it is served. There is no limit per address of the feed.
A calendar asks every few minutes to every few hours, as its app decides, and an unchanged plan
is answered 304 without reading the entries. A household's calendars add little; a leaked
address that someone polls hard counts against the anonymous places like any other visitor.
Replace the address then (Settings, Meal plan).

A server without a proxy has Simmer's limits alone: the 10 seconds for a request head and the
1024 connections hold, but one address can still take every anonymous slot. Put a proxy in
front of a server that is reachable from the internet.

### Not limited yet

- A request body sent slowly to a long route (an upload, an import) is not timed: its slots
  are held while it arrives. The proxy's body timeout is the limit there.
- HTTP/2 has no header timeout: once its preface has arrived, a connection stays open as long as the client keeps it (still within the 1024 connections).
- Setup mode (`simmer serve` before setup is finished) has the connection limits but not the
  limits on requests in flight or the request timeout.
