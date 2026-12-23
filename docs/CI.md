# Automated tests (CI)

| Workflow | Where | When | What |
|---|---|---|---|
| `test.yml` | Forgejo (`.forgejo/workflows/`) and GitHub (`.github/workflows/`) | push to `main`, tags `v*`, pull requests | the test suites, in job containers (below) |
| `image.yml` | GitHub | the same | the image built and tested on the runner host: [The image tests on GitHub](#the-image-tests-on-github) |
| `audit.yml` | GitHub | weekly, by hand | known vulnerabilities: [Vulnerability checks](#vulnerability-checks) |
| `release.yml` | GitHub | a tag `v*` | the only publisher of images: [RELEASING.md](RELEASING.md) |
| `promote.yml` | GitHub | by hand | moves `X.Y` and `latest`: [RELEASING.md](RELEASING.md) |

`test.yml` has two copies, one for each forge. They differ in their `runs-on` lines only;
`scripts/tests/workflows.test.sh` fails when they differ in anything else, so change both
together. Forgejo reads `.github/workflows/` only when `.forgejo/workflows/` is missing, so the
GitHub-only workflows never run there. All of them give the run token `contents: read` unless
they publish, and none uses a third-party action.

## What runs

One job definition of `test.yml`, run four times in parallel (a matrix), each in its own
container with its own empty Postgres 16:

| Job | Image | Script | What it does |
|---|---|---|---|
| `rust` | `rust:1.100.1-trixie` (the release toolchain, as the `Dockerfile`) | `scripts/ci/rust-tests.sh` | `cargo test --no-fail-fast` with `DATABASE_URL` and `TEST_DATABASE_URL` set to the Postgres |
| `rust-sqlite` | the same | the same | the whole suite on SQLite, the default database (`TEST_DATABASE_URL=sqlite:/tmp/ci-sqlite.db`); tests about Postgres itself say "skipped on SQLite" and pass |
| `ui` | `mcr.microsoft.com/playwright:v1.65.1-noble` | `scripts/ci/ui-tests.sh` | `tests/ui/run.sh`: the browser tests against the stub API |
| `script` | `rust:1.100.1-trixie` (Debian 13) | `scripts/ci/script-tests.sh` | `scripts/test-scripts.sh` with ShellCheck and the database tests; the crate license check (`scripts/third-party-notices.py --check`) |

Each job has two steps: check the code out, then call its script. Everything a job does is in
its script, which can be run by hand (below).

Notes on each job:

- **rust.** Tests that need Postgres skip quietly when `TEST_DATABASE_URL` is unset. That would
  look like a pass, so the script refuses to start without it. Besides cargo the tests need
  only `git` (they make throwaway repositories, and `build.rs` embeds the commit); the Rust
  image has it, and the script installs it if an image does not. The script ends with one
  total line, `ci: rust tests: N passed, N failed, N ignored in N test binaries`.
- **ui.** The suite expects the exact Playwright version in `tests/ui/package.json`
  (`1.65.1`), and `tests/ui/package-lock.json` fixes the rest: the script installs with
  `npm ci` and checks that the image holds the matching Chromium. The image tag in the
  workflow carries the same version: **change the two together.** In CI (`CI` set) a missing
  Chromium fails the job, because it means the two disagree; by hand the script downloads it
  (`CI_ALLOW_BROWSER_DOWNLOAD=1` allows that in CI too). This job does not use Postgres; it
  gets one anyway because all jobs share one job definition.
- **script.** Installs the packages listed in `dev/tools.Dockerfile` (the list is read from
  that file), builds the program with `cargo build`, and passes the binary to the database
  tests (`scripts/tests/db.test.sh`: restore drill and rebuild-index), which
  `dev/test-scripts-docker.sh` runs on a developer machine. The differences from that
  developer command: the binary is a debug build of the commit under test, not a release
  artifact from `dist/`. As in that command, the tests do not run as root (the job container's
  user): `rebuild-index.sh` refuses to, so the script switches to `nobody` for them. It also lints `scripts/ci/*.sh`. In
  CI a test that reports SKIP fails the job (`CI_REQUIRE_DB_TESTS=1`), so the database tests
  cannot drop out unnoticed. It needs Debian 13 because `pg_dump` must not be older than the
  server, and Debian 12 ships version 15.
  It also runs `scripts/third-party-notices.py --check`: every Rust crate needed to build the
  binary must carry a license from `scripts/notices/allowed-licenses.txt`, and
  `THIRD_PARTY_NOTICES.txt` must be what the script writes from `Cargo.lock` and the
  `Dockerfile`. After changing a dependency or a downloaded program, run the script and commit
  the file (without cargo: `docker run --rm -v "$PWD":/src -w /src rust:1.100.1-trixie python3
  scripts/third-party-notices.py`).

The real-server browser suite (`tests/ui/run-real.sh`) is not run: it starts containers
through `dev/cargo.sh`, which a job container cannot do. The journey tests below need no
`dev/cargo.sh` and can be run instead.

## The journey tests

`tests/ui/run-journey.sh` runs `tests/ui/journey/*.test.cjs` against the production program
and the production page, with no test hooks: a brand-new server at its setup screen, the setup
code read from the server's log, setup finished in the browser (shopping lists on), a wrong
password refused by the login form and the right one taken, log out and in again, a recipe
typed in, saved and then edited, its ingredients added to the shopping list with a line typed
in, a reload, and then the server stopped (SIGTERM) and started again on the same data, where
no setup code may appear and the session, the recipe, the edit and the list must all still be
there. It ends with a log out and a log in with the password chosen at setup.

The server is started one of two ways:

```bash
SIMMER_IMAGE=simmer:pubprep tests/ui/run-journey.sh          # the release image, with docker
cargo build && SIMMER_BIN=target/debug/simmer tests/ui/run-journey.sh   # a built binary
```

With `TEST_DATABASE_URL` set (any database on a PostgreSQL server the user may create databases
on), the script makes a new database for the run on that server, the test chooses PostgreSQL on
the setup screen and types its address there, and the database is dropped at the end. Without
it, SQLite (the setup screen's default). To try PostgreSQL on a developer machine:

```bash
docker run -d --name journey-pg -e POSTGRES_PASSWORD=pw -p 127.0.0.1:55432:5432 postgres:16-alpine
TEST_DATABASE_URL=postgres://postgres:pw@127.0.0.1:55432/postgres \
  SIMMER_IMAGE=simmer:pubprep tests/ui/run-journey.sh
docker rm -f journey-pg
```

Every run gets a new docker volume (image) or a new directory under `$TMPDIR` (binary), a free
port on 127.0.0.1, and a label on every container it starts; all of it is removed when the
script exits, also after a failure or Ctrl-C. The binary is started with only `PATH`, `HOME`
(a directory of the run), `SIMMER_DATA_DIR` and `SIMMER_BIND`, as an installation would be.

Where it runs: on a machine (or a runner in host mode) with docker, Node 20 or later and
`npm`. The script installs the Playwright version pinned in `tests/ui/package.json` into
`tests/ui/node_modules` when it is missing, and its Chromium when that does not start
(`JOURNEY_SKIP_INSTALL=1` stops both and uses a globally installed Playwright, as `run.sh`
does). The binary way also needs `git`. A database without `psql` on the machine is made with
`psql` from `postgres:16-alpine` through docker. With the image and a database on 127.0.0.1 the
server container uses the host's network (`--network host`) and binds to 127.0.0.1 only;
`JOURNEY_DOCKER_NETWORK` names another docker network instead. The image way does **not** run
inside a job container: the browser there cannot reach a port the docker host publishes. The
binary way does, because the server is a child process of the test: a job container with Node,
`git`, the binary and, for PostgreSQL, `psql` (`TEST_DATABASE_URL=postgres://ci:ci@postgres/ci`
with the service container of the workflow).

The output is that of `node --test`: one line per step (`✔` or `✖`) and the `ℹ tests / pass /
fail` block. There are seven steps and none is ever skipped. When one fails, the steps after it
fail with "not run: the step ... failed": read the first failure. It carries the page's errors
and the last lines of the server's log.

## The image job

A fifth job, `image`, builds the container image from the `Dockerfile` and starts it once
(`scripts/ci/image-build.sh`): `--version` must name the version in `Cargo.toml` and the commit,
`check-config` must be valid with nothing set, the image must carry its health check and its
non-root user, and `yt-dlp` must start. It builds for the runner's processor type only and
**publishes nothing**; there is no publishing step in the workflow.

It is separate from the four test jobs, and optional, because it needs something they do
not: a docker daemon. A job runs inside a container, and an image cannot be built there
without help. The job container is `docker:29-cli`, which holds only the docker command line,
and it talks to the daemon of the runner's host through the docker socket:

- **Forgejo:** the runner must hand its socket to job containers. In the runner's
  `config.yaml`: `container: docker_host: "automount"`. Without it the job fails with a message
  that says so. A job that can reach the host's docker daemon can do anything on that host,
  so allow this only on a runner you trust with the repository's code.
- **GitHub:** the hosted runners mount the socket into job containers already.

**To switch the job off:** set the repository variable `CI_IMAGE_BUILD` to `off`
(Settings, Actions, Variables), or delete the job from the workflow. The four test jobs do
not depend on it.

What it does not do: the run-time checks of `scripts/image-test.sh` (a start on an empty
volume, restart, stop, another user id, a read-only file system, the health check turning
healthy). They publish ports and mount folders on the docker host, which a job container
cannot reach. Run that script by hand on a machine with docker, as
[RELEASING.md](RELEASING.md) says, and after any change to the `Dockerfile`:

```bash
scripts/build-image.sh && scripts/image-test.sh            # docker
DOCKER=podman scripts/build-image.sh && DOCKER=podman scripts/image-test.sh
```

The built image is removed at the end of the job; docker's build cache stays on the runner
and makes the next build faster (`docker builder prune` empties it).

## Cost

Nothing is cached between runs. The `rust` and `script` jobs each download the crates and
compile the program from nothing, a few minutes each on a fast machine. Caching was left out
because it needs either a ready-made action or a volume set up on the runner. To add it on a
Forgejo runner you control, mount a volume at `/usr/local/cargo/registry` under `container:`
(`volumes:`), and allow it in the runner's `container.valid_volumes`. The `ui` job downloads one
small npm package; its image is large (about 3.7 GB) but is pulled once per runner.

A push to a branch that has an open pull request in the same repository starts the workflow
twice, once for each event.

## Running a job by hand

`scripts/ci/run-local.sh` runs one job the way the workflow does: the image and environment
from the workflow file, a fresh Postgres 16 on a private docker network, the same script. It
tests the **last commit** (the checkout is mounted read-only and cloned inside the
container), writes nothing to the checkout and removes its network and containers afterwards.

```bash
scripts/ci/run-local.sh rust
scripts/ci/run-local.sh ui
scripts/ci/run-local.sh script
scripts/ci/run-local.sh rust --test taxonomy          # extra arguments go to cargo test
scripts/ci/run-local.sh ui editor.test.cjs            # ... or to tests/ui/run.sh
```

What it does, written out for the `rust` job (the other two differ only in image and script):

```bash
top="$(git rev-parse --show-toplevel)"
common="$(cd "$top" && cd "$(git rev-parse --git-common-dir)" && pwd)"   # differs from $top/.git in a worktree
docker network create simmer-ci
docker run -d --name simmer-ci-pg --network simmer-ci --network-alias postgres \
  -e POSTGRES_USER=ci -e POSTGRES_PASSWORD=ci -e POSTGRES_DB=ci postgres:16-alpine
docker run --rm --network simmer-ci \
  -e DATABASE_URL=postgres://ci:ci@postgres/ci -e TEST_DATABASE_URL=postgres://ci:ci@postgres/ci \
  -e CI_REQUIRE_DB_TESTS=1 \
  -v "$top:$top:ro" -v "$common:$common:ro" -w /work rust:1.100.1-bookworm \
  sh -ec 'git config --global --add safe.directory "*"; git clone -q "$1" /work; exec bash scripts/ci/rust-tests.sh' sh "$top"
docker rm -f simmer-ci-pg; docker network rm simmer-ci
```

The scripts assume only this: they are started from anywhere inside a checkout, in a
container that has the job's main tool (cargo, or Node with npm), with the variables named
at the top of each script. As root on a Debian or Ubuntu image they install what is missing.
`CI_SKIP_APT=1` stops them from installing anything.

For everyday work the developer commands in [dev/README.md](../dev/README.md) are faster,
because they keep the build directory and the crate cache.

## The image tests on GitHub

`image.yml` runs on the runner host itself (`ubuntu-latest`, amd64, native: nothing is
emulated), not in a job container, because each of its steps needs the host's docker:

| Step | What it checks |
|---|---|
| `scripts/build-image.sh -t simmer:ci` | the image builds from the commit |
| `scripts/image-test.sh simmer:ci` | first setup, a saved recipe, health, stop and restart with the data kept, non-root, another user id, read-only root file system, the video tools |
| `scripts/compose-drill.py ... --scenario backup` (SQLite, PostgreSQL) | the full backup and restore of INSTALL.md section 4, after the installation is lost |
| `scripts/compose-drill.py ... --scenario project` | the recovery shell finds the installation's volume, and says STOP in another |
| `tests/ui/run-journey.sh` (SQLite, PostgreSQL) | [the journey tests](#the-journey-tests) against the image |

The upgrade drill (`--scenario upgrade --baseline-image IMAGE`) needs an image of an older
release and is run before a release (RELEASING.md), not on every push. Everything the job
makes is removed at its end; it publishes nothing.

## Vulnerability checks

`scripts/ci/audit.sh deps` runs `cargo audit` (cargo-audit 0.23.0, the RustSec database) over
`Cargo.lock`; `scripts/ci/audit.sh image IMAGE` runs Trivy 0.77.0 (from its image) over the
image, for HIGH and CRITICAL findings that have a fix. Trivy reads a `docker save` copy of the
image mounted read-only and gets no docker socket, so it cannot change the image it scans.

- **They do not block pull requests.** A new advisory appears without any change to the code,
  and should not stop unrelated work. `audit.yml` runs both weekly and by hand.
- **A release needs a passing run** of both on the release commit: `release.yml` runs
  `audit.sh deps` before it builds and scans the image it is about to publish, and stops on a
  finding in either; RELEASING.md also asks for a green `audit.yml` before the tag.
- **Only crates.io.** `audit.sh deps` refuses a `Cargo.lock` that names any other source (a
  git repository, another registry): no advisory database covers such code.
- **`cargo deny` is not used.** Of its four checks, advisories are `cargo audit`, licences are
  `scripts/third-party-notices.py` (it fails on a licence it does not know), and sources is the
  check above. Its fourth, banning duplicate or named crates, has no rule here to enforce.
- **Accepted findings** go into `.cargo/audit.toml` (crates) or `.trivyignore` (image), each
  with a comment that gives the reason and the date. Remove the entry once the fix is in.
- A clean result says that no published advisory matches. It is not a security review.

## Pinned images

The images the build, the tests and the release run in are named by tag and digest
(`rust:1.100.1-trixie@sha256:…`): the two base images of the `Dockerfile` and of
`scripts/build-release.sh`, the job and service images of the test and image workflows, the
Trivy image, and the `postgres` image the journey test borrows `psql` from. A tag can be moved
at the registry; a digest cannot, so what builds and tests a release is what was looked at.
The tag stays in the name for the reader. Docker uses the digest.

`scripts/ci/pin-images.sh` keeps them in order:

| Mode | Needs | What it does |
|---|---|---|
| `--check` | nothing | every image in those files has a digest, and one image has one digest everywhere. Part of `scripts/test-scripts.sh` |
| `--outdated` | docker with buildx, network | fails when a tag now names a newer digest. `audit.yml` runs it weekly |
| `--refresh` | the same | writes the digests the tags name today |

**The routine.** A pinned image gets no patches by itself, so the pin is refreshed on a
schedule and not left alone: when the weekly audit run reports an image as behind (and before
every release), run `scripts/ci/pin-images.sh --refresh`, then the tests and
`scripts/build-image.sh && scripts/image-test.sh`, and commit. The published image does not
depend on this for its Debian security updates: its last build stage runs `apt-get upgrade`.

Not pinned, on purpose: the images of the compose examples (`postgres:16.16-alpine`,
`caddy:2.11-alpine`), because an installation should follow its tag for patches, and the
development helpers under `dev/`.

## How the code is checked out

The usual checkout action is a Node program, and the Rust images have no Node. The first step
does the same thing with git alone:

```sh
git init -q .
auth="$(printf 'x-access-token:%s' "$CI_TOKEN" | base64 | tr -d '\n')"
git -c "http.extraheader=Authorization: Basic $auth" \
  fetch -q --depth 1 "$GITHUB_SERVER_URL/$GITHUB_REPOSITORY.git" "$GITHUB_SHA"
git checkout -q -f --detach FETCH_HEAD
```

- `GITHUB_SERVER_URL`, `GITHUB_REPOSITORY` and `GITHUB_SHA` are set by the runner in every
  step, on Forgejo and on GitHub: the address of the forge, `owner/name`, and the commit the
  run is for. So nothing in the workflow names the forge or the repository.
- `CI_TOKEN` is `${{ github.token }}`, the token the forge creates for this one run. It can
  read the repository and stops working when the run ends. It is sent as an HTTP header for
  this one fetch, the way the checkout action sends it, and is not stored in `.git/config`.
- Only the one commit is fetched (`--depth 1`), by its id. This works for branches, tags and
  pull requests alike, because the forge decides which commit a run is for. Nothing in the
  tests reads the repository's history.
- `git config --global --add safe.directory "$PWD"` comes first because the workspace
  directory may belong to another user than the one in the container, and git would refuse
  to work in it.
- No submodules and no Git LFS; the repository uses neither.

## What the Forgejo runner must provide

- **Docker** (or podman) as the runner's backend. Every job runs in a container, with a
  service container next to it on a network the runner creates. A runner in "host" mode
  cannot run this workflow.
- **A label that matches `runs-on`.** The workflow says `runs-on: docker`, the label of a
  default Forgejo runner registration (`docker:docker://node:20-bookworm` or similar). The
  image named in the label does not matter, because the job names its own image. If your
  runner has other labels, change the one `runs-on:` line in the workflow.
- **Network access from the job containers** to: the registries for the images (Docker Hub
  for `rust` and `postgres`, `mcr.microsoft.com` for Playwright), crates.io
  (`index.crates.io`, `static.crates.io`), `deb.debian.org` (the `script` job installs
  packages), `registry.npmjs.org` (the `ui` job), and **the Forgejo server itself at its
  public address** (`ROOT_URL`), over HTTP(S), for the checkout. If the forge's name does not
  resolve inside containers, the checkout fails with "Could not resolve host".
- **Actions enabled** for the repository (Settings, Units) and, on the server,
  `[actions] ENABLED = true`.
- Room: three jobs in parallel if the runner's `capacity` allows, otherwise one after
  another. About 7 GB of images, and 3 to 4 GB of build output per Rust job while it runs.

## On GitHub

`.github/workflows/test.yml` is the Forgejo file with `runs-on: ubuntu-latest`.

Expected to work the same: job containers, the service container reached as `postgres`, the
matrix, the `GITHUB_*` variables, `github.token`, the checkout step. Things to look at then:

- For a pull request GitHub runs the *merge* of the branch into its target (`GITHUB_SHA` is
  that merge commit), Forgejo runs the branch's head commit. The checkout step handles both.
- The default shell in a job container is `sh -e` on GitHub and bash on Forgejo. The inline
  checkout step is written for `sh`; the scripts are started with `bash` explicitly.
- GitHub's hosted runners start a job container as root with the workspace mounted from the
  host; the `safe.directory` line covers that.

## Reading a failed run

Open the run, then the job (`rust`, `ui` or `script`), then the failed step.

- **"Check out" failed.** Nothing was tested. "Could not resolve host" or "Connection
  refused": the job container cannot reach the forge. "Authentication failed" or "not found":
  the token is not accepted (Actions disabled for the repository, or restricted token
  permissions). "not our ref" or "upload-pack: not our ref": the server refuses to serve a
  commit by its id.
- **`rust`.** Search the log for `FAILED` or go to the end: the script repeats every failed
  test as `ci:   test <name> ... FAILED` under `ci: failed tests:`, after the total line.
  Each failed test's output is printed under `---- <name> stdout ----` after its test
  binary's list. "none listed" means a compile error or a crashed test binary: search for
  `error` instead. Run it alone with
  `DEV_DB=<db> dev/cargo.sh test --test <file> <name>` or
  `scripts/ci/run-local.sh rust --test <file> <name>`.
- **`ui`.** Failed tests start with `✖` and are listed again under `✖ failing tests:` at the
  end, with the file and line. The summary is the block of `ℹ tests / pass / fail / skipped`
  lines; one skipped test is expected. A wait fails after 5 s on a developer machine and
  after 15 s in CI (`UI_TEST_TIMEOUT_MS`, set by `scripts/ci/ui-tests.sh`), because the hosted
  runners have 2 cores. A `Timeout 15000ms exceeded` is then most likely a defect; run the file
  alone to see (`tests/ui/run.sh select.test.cjs`).
- **`script`.** Each test file prints `<name>.test.sh: N passed, N failed`; failed
  assertions are lines starting with `  FAIL`. ShellCheck findings are printed with file and
  line under `== shellcheck`. `ci: skipped:` lines mean a test did not run, which fails the
  job in CI. A message starting `ci:` before `== build` is a setup problem (package install,
  build, the name of the binary), not a test failure.
- A job that stops with `ci: no Postgres on postgres:5432` could not reach its service
  container: look at the runner, not the code.

The same job can be reproduced on a developer machine with `scripts/ci/run-local.sh <job>`.
