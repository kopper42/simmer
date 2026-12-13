#!/usr/bin/env bash
# Run one CI job on a developer machine the way the workflow runs it: same image, same
# environment, same script, a fresh Postgres 16 that is removed afterwards.
#
# Usage: scripts/ci/run-local.sh rust|rust-sqlite|ui|script [extra args for the job's script]
#   from inside a checkout or a git worktree. Needs docker (or DOCKER=podman) and network
#   access to pull images, crates and npm packages.
#
# It tests the last commit, not uncommitted changes: the checkout is mounted read-only and
# cloned inside the container, as the runner would fetch it. Nothing is written to the checkout
# and nothing is kept between runs, so every run downloads and compiles from nothing.
# The image and the environment are read from .forgejo/workflows/test.yml.
# CI_CPUS=2 limits the job to 2 CPUs, as on GitHub's hosted runners: tests that depend on the
# machine's speed show up here first.
# Names used (removed on exit): network simmer-ci-<job>-<pid>, containers on it.
set -euo pipefail
job="${1:?usage: scripts/ci/run-local.sh rust|rust-sqlite|ui|script [args]}"; shift
suite="$job"
[ "$job" = rust-sqlite ] && suite=rust
top="$(git rev-parse --show-toplevel)"
common="$(cd "$top" && cd "$(git rev-parse --git-common-dir)" && pwd)"
wf="$top/.forgejo/workflows/test.yml"
docker="${DOCKER:-docker}"

image="$(awk -v s="$suite" '$1 == "-" && $2 == "suite:" { hit = ($3 == s) } hit && $1 == "image:" { print $2; exit }' "$wf")"
[ -n "$image" ] || { echo "no suite '$suite' in $wf" >&2; exit 2; }
pg_image="$(awk '$1 == "postgres:" { hit = 1 } hit && $1 == "image:" { print $2; exit }' "$wf")"
url="$(awk '$1 == "TEST_DATABASE_URL:" { print; exit }' "$wf" | grep -oE "postgres://[^' ]+" | head -n 1)"
[ -n "$pg_image" ] && [ -n "$url" ] || { echo "could not read the Postgres image or TEST_DATABASE_URL from $wf" >&2; exit 2; }
# postgres://USER:PASSWORD@HOST/DB
cred="${url#*://}"; cred="${cred%%@*}"; pg_host="${url##*@}"; pg_host="${pg_host%%/*}"; pg_db="${url##*/}"

# rust-sqlite: the job of that name, which gives the suite a sqlite: URL instead.
if [ "$job" = rust-sqlite ]; then
  url="$(awk '$1 == "name:" && $2 == "rust-sqlite" { hit = 1 } hit && $1 == "database_url:" { print $2; exit }' "$wf")"
  [ -n "$url" ] || { echo "no rust-sqlite job with a database_url in $wf" >&2; exit 2; }
fi
net="simmer-ci-$job-$$"
pg="$net-pg"
cleanup() {
  "$docker" rm -f "$pg" >/dev/null 2>&1 || true
  "$docker" network rm "$net" >/dev/null 2>&1 || true
}
trap cleanup EXIT
"$docker" network create "$net" >/dev/null
"$docker" run -d --name "$pg" --network "$net" --network-alias "$pg_host" \
  -e POSTGRES_USER="${cred%%:*}" -e POSTGRES_PASSWORD="${cred#*:}" -e POSTGRES_DB="$pg_db" "$pg_image" >/dev/null

limit=()
[ -n "${CI_CPUS:-}" ] && limit=(--cpus "$CI_CPUS")
echo "ci: job '$suite' in $image, commit $(git -C "$top" rev-parse --short HEAD)${CI_CPUS:+, $CI_CPUS CPUs}"
"$docker" run --rm --network "$net" "${limit[@]}" \
  -e DATABASE_URL="$url" -e TEST_DATABASE_URL="$url" -e CI_REQUIRE_DB_TESTS=1 \
  -v "$top:$top:ro" -v "$common:$common:ro" -w /work "$image" \
  sh -ec 'git config --global --add safe.directory "*"
          git clone -q "$1" /work
          script="scripts/ci/$2-tests.sh"; shift 2
          exec bash "$script" "$@"' sh "$top" "$suite" "$@"
