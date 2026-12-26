# Development tooling

No local Rust toolchain is needed: everything runs in containers (docker or podman via `DOCKER=podman`).

| File | Purpose |
|---|---|
| `dev/pg.sh` | Throwaway Postgres 16 on a private docker network, data in tmpfs |
| `dev/cargo.sh` | Runs `cargo` in `rust:1.100.1-bookworm` on that network, with `DATABASE_URL`/`TEST_DATABASE_URL` set |
| `dev/reap-build-dirs.sh` | Removes build directories that are no longer used (run daily, see below) |
| `dev/tools.Dockerfile` | Debian 13 image with the runtime packages, `psql` and `shellcheck` |
| `dev/test-scripts-docker.sh` | Runs `scripts/test-scripts.sh` in that image, including the database tests |
| `dev/pg-tls-live.sh` | Encrypted connections to PostgreSQL: a throwaway PostgreSQL with TLS and certificates made for the run, `tests/db_tls.rs` against it (`sslmode` require, verify-full, disable), then both removed ([OPERATIONS.md](../docs/OPERATIONS.md#encrypted-connections-to-postgresql)) |

Browser tests of the web UI are described in [tests/ui/README.md](../tests/ui/README.md). The
performance benchmark (`examples/perf_bench.rs`) is described in [BENCHMARKS.md](BENCHMARKS.md).

## Throwaway Postgres

```bash
dev/pg.sh up                 # network "recipe-dev", container "recipe-dev-pg" (postgres:16-alpine)
dev/pg.sh createdb mybranch  # one database per branch/worktree keeps parallel work apart
dev/pg.sh psql mybranch
dev/pg.sh down               # removes the container and all its data
```

It is reachable only from containers on the `recipe-dev` network, as host `recipe-dev-pg`, user and password `recipes`. Never put real data in it. Names and credentials can be changed with `DEV_NETWORK`, `DEV_PG_HOST`, `DEV_PG_USER`, `DEV_PG_PASSWORD` and `DEV_PG_IMAGE`. Set the same variables for `dev/cargo.sh`.

## Building and testing

From inside a checkout or a git worktree:

```bash
DEV_DB=mybranch dev/cargo.sh test --no-fail-fast   # Rust tests; Postgres tests use TEST_DATABASE_URL
DEV_BACKEND=sqlite DEV_DB=mybranch dev/cargo.sh test --no-fail-fast   # the same suite on a SQLite file (no Postgres needed)
DEV_DB=mybranch dev/cargo.sh run -q -- parity-table  # regenerate the table in docs/MCP.md
DEV_DB=mybranch dev/cargo.sh run -- --version
```

`clippy` is not installed in the `rust:1.100.1-bookworm` image. Expected test result: no failures on either database.

The integration tests and `examples/` use `simmer::db::testing`, which exists only with the Cargo feature `testing`. Nothing has to be passed for it: a dev-dependency of the package on itself switches the feature on whenever tests or examples are built, and a normal `cargo build` leaves the module out.

The checkout (and the shared `.git` of a worktree) is mounted at the same path, so `git` works in the container and `build.rs` embeds the commit. The cargo registry is cached in `~/.cache/recipe-dev/cargo` (`DEV_CARGO_CACHE`). Tests that need Postgres skip cleanly when `TEST_DATABASE_URL` is unset. Tests that need a Git remote use throwaway bare repositories in a temp directory.

## Build directories

A full test build is about 7 GB (55 test binaries of about 135 MB each), written again after
every change to `src/`. With many worktrees that fills a disk and wears an SSD, so:

- **Nothing is built inside the checkout.** `dev/cargo.sh` gives every checkout and worktree its
  own target directory, `$DEV_BUILD_ROOT/target/<id>` (`<id>` is a hash of the checkout's path;
  the file `.worktree` in it names the checkout), and makes `target` in the checkout a symlink
  to it. `DEV_BUILD_ROOT` is `/build/cargo` when that directory exists and is writable (mount a
  scratch disk there), otherwise `~/.cache/recipe-dev/build`.
- **Line tables only** in development builds (`[profile.dev]` in `Cargo.toml`). Full debuginfo
  made each test binary about 320 MB.
- **No incremental compilation** unless `DEV_INCREMENTAL=1`.
- **Dependencies compile once per machine** when sccache is installed in the cargo cache
  (`$DEV_BUILD_ROOT/sccache`, at most 10 GB). Install it once:
  `DEV_SCCACHE=0 dev/cargo.sh install sccache --locked --no-default-features --root /cargo`.
- **`dev/reap-build-dirs.sh`** removes a target directory when its worktree is gone or nothing in
  it changed for `REAP_DAYS` days (default 5), a leftover `target/` inside a worktree by the
  same rule, docker's build cache older than a week and untagged images. It never touches a
  directory that a running cargo or container uses. `-n` only says what it would do.

Run the reaper daily with a systemd user timer (`loginctl enable-linger $USER` lets it run
without a login session):

```ini
# ~/.config/systemd/user/reap-build-dirs.service
[Service]
Type=oneshot
ExecStart=/path/to/checkout/dev/reap-build-dirs.sh

# ~/.config/systemd/user/reap-build-dirs.timer
[Timer]
OnCalendar=daily
Persistent=true
[Install]
WantedBy=timers.target
```

```bash
systemctl --user daemon-reload && systemctl --user enable --now reap-build-dirs.timer
```

A branch from before this layout still builds into `target/` in its own worktree, with full
debuginfo, until it is rebased; the reaper removes those directories too once they are idle.

## Operational scripts

```bash
scripts/test-scripts.sh                          # fakes, temp repos; no root, network or database
scripts/build-release.sh                         # release artifact into dist/ (see docs/OPERATIONS.md)
DEV_DB=mybranch dev/test-scripts-docker.sh       # the same tests plus restore drill, rebuild-index
                                                 # and shellcheck, using the newest dist/ artifact
```

The database tests create and drop `<DEV_DB>_drill` and `<DEV_DB>_rebuild` next to your database.

Release artifacts are **not** built by `dev/cargo.sh`. The development image is Debian 12 (glibc 2.36). The release build uses the pinned Debian 13 image in `scripts/build-release.sh` so that the binary matches production.
