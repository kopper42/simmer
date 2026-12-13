#!/usr/bin/env bash
# CI job "rust": the Rust test suite against Postgres.
#
# Usage: scripts/ci/rust-tests.sh [extra cargo test args]      run from the repository root
# Needs: a container with cargo (the workflow uses rust:1.100.1-trixie) and
#   TEST_DATABASE_URL  postgres:// URL of a disposable Postgres 16 database, or a sqlite: URL
#                      of a file that does not exist yet (the whole suite then runs on SQLite)
#   DATABASE_URL       optional; defaults to TEST_DATABASE_URL
# Tests that need Postgres skip quietly when TEST_DATABASE_URL is unset, which in CI would look
# like a pass, so this script refuses to run without it.
# How to run it by hand and how to read its output: docs/CI.md.
set -euo pipefail
cd "$(dirname "$0")/../.."
. scripts/ci/lib.sh

: "${TEST_DATABASE_URL:?set TEST_DATABASE_URL to a disposable Postgres database}"
export TEST_DATABASE_URL DATABASE_URL="${DATABASE_URL:-$TEST_DATABASE_URL}"

command -v cargo >/dev/null 2>&1 || { echo "ci: cargo not found; run this in a Rust image" >&2; exit 2; }
need git git   # build.rs embeds the commit; the tests make throwaway repositories

# A hosted GitHub runner has about 14 GB of free disk, and the suite links some 90 test
# programs: with debug info they do not fit. CI builds them without it and without the
# incremental cache (which only helps a second build); set the variables to override.
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
export CARGO_PROFILE_DEV_STRIP="${CARGO_PROFILE_DEV_STRIP:-debuginfo}"

cargo --version
git --version
df -h . | tail -n 1 | awk '{ print "ci: free disk before the build: " $4 }'
case "$TEST_DATABASE_URL" in
  sqlite:*) echo "ci: the suite runs on SQLite ($TEST_DATABASE_URL)" ;;
  *) wait_for_postgres "$TEST_DATABASE_URL" ;;
esac

log="$(mktemp)"
trap 'rm -f "$log"' EXIT
rc=0
cargo test --no-fail-fast "$@" 2>&1 | tee "$log" || rc=$?

df -h . | tail -n 1 | awk '{ print "ci: free disk after the tests: " $4 }'

# cargo prints one "test result:" line per test binary; add them up for a single line to compare.
awk '/^test result:/ { bins++; p += $4; f += $6; i += $8 }
     END { printf "ci: rust tests: %d passed, %d failed, %d ignored in %d test binaries\n", p, f, i, bins }' "$log"
if [ "$rc" != 0 ]; then
  echo "ci: failed tests:"
  grep -E '^test .* \.\.\. FAILED$' "$log" | sed 's/^/ci:   /' || echo "ci:   none listed; a build error or a crashed test binary (see above)"
fi
exit "$rc"
