# Contributing to Simmer

## Where changes go

Simmer is developed in a private repository by its maintainer. The GitHub repository,
<https://github.com/kopper42/simmer>, receives an export of it with each release
([docs/RELEASING.md](docs/RELEASING.md)), so its history is one commit per release.

- **Bugs and ideas:** open an issue on GitHub. The issue forms ask for what is needed.
- **Security problems:** never in an issue; see [SECURITY.md](SECURITY.md).
- **Pull requests are not accepted.** Only the maintainer can open one on GitHub. Nothing is
  merged there: the public repository is an export, and a change made in it would be lost
  with the next one. One maintainer cannot promise to read and test other people's code
  either, and an issue costs you less than a change that is then refused.
- **You have a fix?** Say so in the issue: describe it, paste the patch, or link the commit
  in your fork. If it is taken, it is applied to the development repository with credit to
  you in the commit and in the change log, and reaches GitHub with the next release. By
  offering a change this way you agree that it is published under the project's licence
  ([LICENSE](LICENSE)).

## Building and testing

How to build and test, for your own installation or fork. [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) says how the code is laid
out and how to add an endpoint; [docs/UI_HANDBOOK.md](docs/UI_HANDBOOK.md) covers the web UI.

### Building

With a Rust toolchain: `cargo build` ([docs/INSTALL.md](docs/INSTALL.md#3-bare-metal-after-a-git-clone-linux)
lists the packages it needs). Without one, everything runs in containers (Docker, or Podman
with `DOCKER=podman`); [dev/README.md](dev/README.md) describes the tooling:

```bash
dev/cargo.sh build                      # cargo in a container; the checkout is mounted
dev/cargo.sh run -- --version
```

`dev/cargo.sh` builds outside the checkout, one directory per checkout or worktree under
`~/.cache/recipe-dev/build/target/` (`DEV_BUILD_ROOT` moves it; `/build/cargo` is used when it
exists), and leaves a `target` symlink in the checkout. `dev/reap-build-dirs.sh` removes the
directories of worktrees that are gone or were not built for five days; run it daily
([dev/README.md](dev/README.md#build-directories) has the timer). Development builds keep
line tables only (`[profile.dev]` in `Cargo.toml`): backtraces still show file and line, a
debugger shows no variables.

### Tests

Run what your change touches; before you offer a change, run all four.

**Rust tests, on both databases.** Every query exists for PostgreSQL and for SQLite, so the
suite must pass on both:

```bash
dev/pg.sh up && dev/pg.sh createdb mybranch                           # a throwaway PostgreSQL
DEV_DB=mybranch dev/cargo.sh test --no-fail-fast                      # on PostgreSQL
DEV_BACKEND=sqlite DEV_DB=mybranch dev/cargo.sh test --no-fail-fast   # on SQLite
```

Tests that need PostgreSQL skip quietly when `TEST_DATABASE_URL` is unset (`dev/cargo.sh` sets
it), so a run without a database proves less than it seems. Tests that need raw SQL use
`simmer::db::testing`, which exists only with the Cargo feature `testing`; test builds switch
it on by themselves. A few tests are ignored on purpose: they need a real AI endpoint
(`tests/drafts_live.rs`, [docs/DRAFTS.md](docs/DRAFTS.md#real-world-check)).

**Browser tests** (Node and Playwright; [tests/ui/README.md](tests/ui/README.md)):

```bash
bash tests/ui/run.sh                         # against a stub API
bash tests/ui/run.sh a11y.test.cjs           # one file
DEV_DB=mybranch bash tests/ui/run-real.sh    # the write tests against the real server
SIMMER_IMAGE=simmer:dev bash tests/ui/run-journey.sh    # setup to restart on the image of scripts/build-image.sh
```

A test that times out on a busy machine and passes when its file is run alone is not a defect.
The stub API (`tests/ui/lib/stub-server.cjs`) must answer like the real server: change both
together.

**Script tests** (bash, git and coreutils; no root, network or database):

```bash
bash scripts/test-scripts.sh                 # includes the check below
DEV_DB=mybranch dev/test-scripts-docker.sh   # also the database scripts and ShellCheck, in a container
```

**The image**: `scripts/build-image.sh && scripts/image-test.sh`.

[docs/CI.md](docs/CI.md) describes the workflow that runs these, and
`scripts/ci/run-local.sh <job>` runs one of its jobs the way the workflow does.

**What a new test leaves to the tests that own it.** Two kinds of test add time and upkeep
without catching anything:

- A feature's test does not assert its routes' access group, tool name, read-only mark, or
  the 401 and 403 answers. `tests/access_rules.rs` checks those for every route in the
  table, and `tests/parity.rs` and `tests/mcp_modes.rs` check the tools.
- A browser test does not check the stub's answer to a request the page did not make. Such
  a test passes whatever the page and the server do. A rule of the server is tested in
  `tests/*.rs`; the browser test checks what the page does with the answer.

### Rules the tests enforce

- `docs/SETTINGS.md` and `deploy/config.example.toml` are generated from
  `src/config/settings.rs` (`simmer settings-doc`, `simmer settings-doc --example`).
- The endpoint table in `docs/MCP.md` is generated (`simmer parity-table`).
- Every route names an access rule ([docs/ACCESS.md](docs/ACCESS.md)).
- Never edit an existing file under `migrations/` or `migrations-sqlite/`; add a new one to
  both.
- No file may carry the names or paths of one particular installation:
  `scripts/check-publishable.sh` fails on a home-network domain or a home directory path.
  Use `example.org`, the documentation address ranges (`192.0.2.0/24`) and made-up names.

### Style

Plain words and short sentences in documents and messages. There is no `rustfmt` or `clippy`
step in the tooling yet; follow the code around your change.
