#!/usr/bin/env bash
# Tests of the guard rails of build-release.sh that run before any container is started.
set -euo pipefail
. "$(dirname "$0")/testlib.sh"

W="$TMP_ROOT/build"
mkdir -p "$W/repo/scripts"
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
cp "$SCRIPTS/build-release.sh" "$W/repo/scripts/"
cp "$REPO_ROOT/.gitignore" "$W/repo/.gitignore"   # ignores dist/, like the real checkout
git -C "$W/repo" init -q -b main
git -C "$W/repo" add -A && git -C "$W/repo" commit -qm init
OUT="$W/out"
# a docker that must never be reached
printf '#!/bin/sh\necho "docker was called" >&2\nexit 99\n' > "$W/docker"; chmod +x "$W/docker"

t_begin "dirty tree"
echo change >> "$W/repo/scripts/build-release.sh"
run_capture "$OUT" bash -c "cd '$W/repo' && DOCKER='$W/docker' CARGO_CACHE='$W/cache' scripts/build-release.sh"
assert_eq 1 "$RC" "refuses a modified tracked file"
assert_contains "$OUT" "dirty" "explains why"
assert_not_contains "$OUT" "docker was called" "no build was started"
git -C "$W/repo" checkout -q -- scripts/build-release.sh
echo new > "$W/repo/untracked.sql"
run_capture "$OUT" bash -c "cd '$W/repo' && DOCKER='$W/docker' CARGO_CACHE='$W/cache' scripts/build-release.sh"
assert_eq 1 "$RC" "refuses an untracked file (it could be embedded, e.g. a migration)"
run_capture "$OUT" bash -c "cd '$W/repo' && DOCKER='$W/docker' CARGO_CACHE='$W/cache' scripts/build-release.sh --allow-dirty"
assert_contains "$OUT" "docker was called" "--allow-dirty proceeds to the build"
rm "$W/repo/untracked.sql"
run_capture "$OUT" bash -c "cd '$W/repo' && DOCKER='$W/docker' CARGO_CACHE='$W/cache' scripts/build-release.sh"
assert_contains "$OUT" "docker was called" "a clean tree proceeds to the build"
assert_contains "$OUT" "dirty=false" "and is marked clean"

t_summary
