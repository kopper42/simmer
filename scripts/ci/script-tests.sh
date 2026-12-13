#!/usr/bin/env bash
# CI job "scripts": the tests of the operational shell scripts (scripts/test-scripts.sh), with
# ShellCheck and, when it can build the program, the database tests (restore drill, rebuild-index).
#
# Usage: scripts/ci/script-tests.sh                             run from the repository root
# Needs: a Debian 13 container (the package list comes from dev/tools.Dockerfile, which is
#   Debian 13, and pg_dump must not be older than the Postgres 16 server). As root, the packages
#   are installed here. With cargo in the image (the workflow uses a rust:*-trixie image) and
#     TEST_DATABASE_URL  postgres:// URL of a disposable Postgres 16 database whose role may
#                        create databases (the tests create and drop <db>_drill and <db>_rebuild)
#   the program is built and the database tests run. Without either they report SKIP, as they
#   do on a developer machine. CI_REQUIRE_DB_TESTS=1 (set by the workflow) turns that SKIP into a failure.
# How to run it by hand and how to read its output: docs/CI.md.
set -euo pipefail
cd "$(dirname "$0")/../.."
. scripts/ci/lib.sh

# The same packages as the developer image, read from its Dockerfile so there is one list.
pkgs="$(sed -n '/apt-get install/,/&&/p' dev/tools.Dockerfile | sed -n '2p' | tr -d '\\')"
case " $pkgs " in *" shellcheck "*) ;; *) echo "ci: could not read the package list from dev/tools.Dockerfile" >&2; exit 2 ;; esac
# shellcheck disable=SC2086  # a word list
apt_install $pkgs
for c in git psql shellcheck; do
  command -v "$c" >/dev/null 2>&1 || { echo "ci: '$c' is missing" >&2; exit 2; }
done

# The database tests need a built binary; its path is passed in a variable that
# scripts/tests/db.test.sh names. Both the variable and the binary are looked up, not spelled
# out, so that neither depends on what the program is called.
db_tests=no
if [ -n "${TEST_DATABASE_URL:-}" ] && command -v cargo >/dev/null 2>&1; then
  bin_var="$(grep -oE '\$\{[A-Z][A-Z0-9_]*_BIN:-\}' scripts/tests/db.test.sh | sort -u | tr -d '${}' | sed 's/:-$//')"
  [ -n "$bin_var" ] && [ "$(printf '%s\n' "$bin_var" | wc -l)" = 1 ] \
    || { echo "ci: could not find the name of the binary variable in scripts/tests/db.test.sh" >&2; exit 2; }
  echo "ci: building the program for the database tests"
  cargo build --bins
  # Second run: nothing to compile, it only reports where the binary is.
  bin="$(cargo build --bins --message-format=json 2>/dev/null \
    | grep '"kind":\["bin"\]' | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | sort -u)"
  [ -n "$bin" ] && [ "$(printf '%s\n' "$bin" | wc -l)" = 1 ] && [ -x "$bin" ] \
    || { echo "ci: expected exactly one built binary, found: ${bin:-none}" >&2; exit 2; }
  echo "ci: $bin_var=$bin"
  export "$bin_var=$bin"
  wait_for_postgres "$TEST_DATABASE_URL"
  db_tests=yes
elif [ "${CI_REQUIRE_DB_TESTS:-0}" = 1 ]; then
  echo "ci: CI_REQUIRE_DB_TESTS=1 but TEST_DATABASE_URL or cargo is missing" >&2
  exit 2
else
  echo "ci: no TEST_DATABASE_URL or no cargo: the database tests will report SKIP"
fi

log="$(mktemp)"
trap 'rm -f "$log"' EXIT
rc=0
if [ "$(id -u)" = 0 ]; then
  # Job containers run as root, and some of the scripts refuse to work as root
  # (rebuild-index.sh without --run-as), so the tests run as "nobody", with a home of its own.
  # The checkout stays root's: the tests only read it, as with dev/test-scripts-docker.sh.
  command -v setpriv >/dev/null 2>&1 || { echo "ci: 'setpriv' is missing (package util-linux)" >&2; exit 2; }
  home="$(mktemp -d)"
  chown 65534:65534 "$home"
  setpriv --reuid=65534 --regid=65534 --clear-groups env HOME="$home" \
    bash scripts/test-scripts.sh 2>&1 | tee "$log" || rc=$?
  rm -rf "$home"
else
  bash scripts/test-scripts.sh 2>&1 | tee "$log" || rc=$?
fi

# Licenses of the Rust crates against scripts/notices/allowed-licenses.txt, and
# THIRD_PARTY_NOTICES.txt up to date with Cargo.lock and the Dockerfile. Needs cargo (it runs
# `cargo metadata`); without it this reports SKIP like the database tests.
echo "== third-party notices"
if command -v cargo >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1; then
  python3 scripts/third-party-notices.py --check 2>&1 | tee -a "$log" || rc=1
else
  echo "third-party notices: SKIP (no cargo or python3)" | tee -a "$log"
fi

echo "== shellcheck scripts/ci"
shellcheck -x -P scripts/ci -S warning scripts/ci/*.sh && echo "shellcheck scripts/ci: clean" || rc=1

awk '/\.test\.sh: [0-9]+ passed, [0-9]+ failed/ { n++; p += $2; f += $4 }
     END { printf "ci: script tests: %d passed, %d failed in %d test files\n", p, f, n }' "$log"
# SKIP as a word: a test named after PUBLISHABLE_SKIP is not a skipped test
if grep -qw 'SKIP' "$log"; then
  grep -w 'SKIP' "$log" | sed 's/^/ci: skipped: /'
  if [ "${CI_REQUIRE_DB_TESTS:-0}" = 1 ]; then
    echo "ci: a skipped test counts as a failure in CI" >&2
    rc=1
  fi
fi
[ "$db_tests" = yes ] || echo "ci: database tests not run"
exit "$rc"
