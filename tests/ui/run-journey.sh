#!/usr/bin/env bash
# Run the journey tests (tests/ui/journey/*.test.cjs): a brand-new server, the production
# program and page, driven from its setup screen through login, a recipe, an edit and a
# shopping list to a restart. See docs/CI.md ("The journey tests").
#
# Usage, from anywhere in the checkout:
#   SIMMER_IMAGE=simmer:pubprep tests/ui/run-journey.sh          # the release image (docker)
#   SIMMER_BIN=target/debug/simmer tests/ui/run-journey.sh       # a binary from `cargo build`
#   TEST_DATABASE_URL=postgres://u:p@127.0.0.1:5432/postgres SIMMER_IMAGE=... tests/ui/run-journey.sh
# Extra arguments go to `node --test`: a file (a bare name is one in journey/), or flags.
#
# Each run gets a new data directory (binary) or docker volume (image), a free port on 127.0.0.1,
# and, with TEST_DATABASE_URL, a new database on that PostgreSQL server (made with psql, or with
# psql from postgres:16-alpine through docker when there is none here). All of it, and every
# container of the run, is removed on exit, also after a failure or Ctrl-C.
#
# Needs: Node 20+, the playwright package of the version tests/ui/package.json pins (installed
# here with npm when missing) with its Chromium, and docker for SIMMER_IMAGE or for a database
# without psql. Not dev/cargo.sh.
#
# Variables: SIMMER_IMAGE or SIMMER_BIN (one of them); TEST_DATABASE_URL (unset: SQLite);
# JOURNEY_DOCKER_NETWORK (image: `host` or a docker network; default `host` when the database
# is on this machine's loopback, else docker's default network); DOCKER (docker or podman);
# JOURNEY_SKIP_INSTALL=1 (never run npm; use the playwright found, as run.sh does).
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$here"
DOCKER="${DOCKER:-docker}"
say() { echo "journey: $*" >&2; }
die() { say "$*"; exit 2; }

# ---- what to start --------------------------------------------------------------------------
if [ -n "${SIMMER_IMAGE:-}" ] && [ -n "${SIMMER_BIN:-}" ]; then die "set SIMMER_IMAGE or SIMMER_BIN, not both"; fi
if [ -n "${SIMMER_IMAGE:-}" ]; then
  command -v "$DOCKER" >/dev/null 2>&1 || die "$DOCKER not found (SIMMER_IMAGE needs it)"
  "$DOCKER" image inspect "$SIMMER_IMAGE" >/dev/null 2>&1 || die "no image $SIMMER_IMAGE here (build it with scripts/build-image.sh, or docker pull it)"
  mode=image
elif [ -n "${SIMMER_BIN:-}" ]; then
  # relative to where the script was started from, then to the checkout
  case "$SIMMER_BIN" in /*) ;; *) if [ -x "$OLDPWD/$SIMMER_BIN" ]; then SIMMER_BIN="$OLDPWD/$SIMMER_BIN"; else SIMMER_BIN="$here/../../$SIMMER_BIN"; fi ;; esac
  [ -x "$SIMMER_BIN" ] || die "SIMMER_BIN: no program at $SIMMER_BIN (cargo build makes target/debug/simmer)"
  SIMMER_BIN="$(cd "$(dirname "$SIMMER_BIN")" && pwd)/$(basename "$SIMMER_BIN")"
  export SIMMER_BIN
  command -v git >/dev/null 2>&1 || die "git not found (the server keeps the recipes in a git repository)"
  mode=bin
else
  die "set SIMMER_IMAGE (a release image, e.g. simmer:pubprep) or SIMMER_BIN (e.g. target/debug/simmer)"
fi

# ---- playwright -----------------------------------------------------------------------------
command -v node >/dev/null 2>&1 || die "node not found"
want="$(node -p 'require("./package.json").devDependencies.playwright')"
have="$(node -p 'try { require("./node_modules/playwright/package.json").version } catch (e) { "" }')"
if [ "$have" != "$want" ]; then
  if [ "${JOURNEY_SKIP_INSTALL:-0}" = 1 ]; then
    # as run.sh: the package next to a globally installed playwright CLI
    pw="$(command -v playwright 2>/dev/null)" || die "playwright not found: run 'npm ci' in tests/ui"
    nm="$(cd "$(dirname "$(readlink -f "$pw")")/.." && pwd)"
    [ -d "$nm/playwright" ] || die "playwright CLI found at $pw but no playwright package next to it"
    export NODE_PATH="$nm${NODE_PATH:+:$NODE_PATH}"
    say "using playwright $(node -p 'require("playwright/package.json").version'), not the pinned $want"
  else
    command -v npm >/dev/null 2>&1 || die "npm not found, and tests/ui/node_modules has no playwright $want"
    # package-lock.json fixes the whole tree: `npm ci` installs exactly that and fails when
    # it disagrees with package.json (scripts/ci/ui-tests.sh does the same)
    say "installing playwright $want (npm ci)"
    npm ci --no-audit --no-fund --loglevel=error
  fi
fi
# the browser build belongs to the playwright version: start it once to know it is there
if ! node -e 'require("playwright").chromium.launch({ headless: true }).then((b) => b.close(), () => process.exit(1))' 2>/dev/null; then
  [ "${JOURNEY_SKIP_INSTALL:-0}" = 1 ] && die "no Chromium for this playwright: npx playwright install chromium-headless-shell chromium"
  say "no Chromium for playwright $want here; downloading it"
  npx playwright install chromium-headless-shell chromium
fi

# ---- a fresh place for this run, removed on exit --------------------------------------------
run_id="$(date +%s)-$$"
export JOURNEY_RUN_ID="$run_id"
data=""; db_name=""; admin_url=""
psql_run() {   # psql_run URL SQL: run one statement on the server of URL
  if command -v psql >/dev/null 2>&1; then
    psql -X -q -v ON_ERROR_STOP=1 "$1" -c "$2"
  else
    command -v "$DOCKER" >/dev/null 2>&1 || die "neither psql nor $DOCKER found: one is needed to make the test database"
    local net=(--network host)
    [ -n "${JOURNEY_DOCKER_NETWORK:-}" ] && [ "$JOURNEY_DOCKER_NETWORK" != host ] && net=(--network "$JOURNEY_DOCKER_NETWORK")
    "$DOCKER" run --rm "${net[@]}" --label "simmer-journey=$run_id" postgres:16-alpine@sha256:e7642ac3e515e24afb33f63eb6a21f3326e4c0ae6110129f5ef206ee48502c93 psql -X -q -v ON_ERROR_STOP=1 "$1" -c "$2"
  fi
}
cleanup() {
  local rc=$?
  set +e
  if [ "$mode" = image ] || [ -n "$db_name" ]; then
    "$DOCKER" ps -aq --filter "label=simmer-journey=$run_id" 2>/dev/null | while read -r id; do "$DOCKER" rm -f "$id" >/dev/null; done
  fi
  if [ "$mode" = image ] && [ -n "$data" ]; then "$DOCKER" volume rm -f "$data" >/dev/null; fi
  if [ "$mode" = bin ] && [ -n "$data" ]; then rm -rf "$(dirname "$data")"; fi
  if [ -n "$db_name" ]; then psql_run "$admin_url" "DROP DATABASE IF EXISTS \"$db_name\" WITH (FORCE)" >/dev/null 2>&1 || say "could not drop the database $db_name"; fi
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

if [ "$mode" = image ]; then
  data="simmer-journey-$run_id"
  "$DOCKER" volume create --label "simmer-journey=$run_id" "$data" >/dev/null
else
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/simmer-journey.XXXXXX")"
  mkdir "$tmp/data" "$tmp/home"
  data="$tmp/data"
  export JOURNEY_HOME="$tmp/home"
fi
export JOURNEY_DATA="$data"

if [ -n "${TEST_DATABASE_URL:-}" ]; then
  case "$TEST_DATABASE_URL" in postgres://*|postgresql://*) ;; *) die "TEST_DATABASE_URL must be a postgres:// address" ;; esac
  admin_url="$TEST_DATABASE_URL"
  db_name="simmer_journey_${run_id//-/_}"
  # the same address with this run's database in place of the one named
  JOURNEY_DB_URL="$(node -e 'const u = new URL(process.argv[1]); u.pathname = "/" + process.argv[2]; console.log(u.href)' "$TEST_DATABASE_URL" "$db_name")"
  host="$(node -e 'console.log(new URL(process.argv[1]).hostname)' "$TEST_DATABASE_URL")"
  if [ "$mode" = image ] && [ -z "${JOURNEY_DOCKER_NETWORK:-}" ]; then
    case "$host" in localhost|127.*|::1|\[::1\]) export JOURNEY_DOCKER_NETWORK=host ;; esac
  fi
  psql_run "$admin_url" "CREATE DATABASE \"$db_name\"" || { db_name=""; die "could not make a database on the server of TEST_DATABASE_URL"; }
  export JOURNEY_DB_URL
  db="PostgreSQL ($host, database $db_name)"
else
  unset JOURNEY_DB_URL
  db=SQLite
fi

what="${SIMMER_IMAGE:-$SIMMER_BIN}"
say "server: $what ($mode), database: $db, data: $data${JOURNEY_DOCKER_NETWORK:+, network: $JOURNEY_DOCKER_NETWORK}"
say "node $(node --version), playwright $(node -p 'require("playwright/package.json").version')"

files=()
args=()
for a in "$@"; do
  case "$a" in */*.test.cjs) files+=("$a") ;; *.test.cjs) files+=("./journey/$a") ;; *) args+=("$a") ;; esac
done
[ ${#files[@]} -eq 0 ] && files=(./journey/*.test.cjs)
node --test --test-concurrency=1 "${args[@]}" "${files[@]}"
