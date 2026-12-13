#!/usr/bin/env bash
# Remove build directories that are no longer used, so they do not pile up.
#
# Usage: dev/reap-build-dirs.sh [-n]        -n: say what would be removed, remove nothing
#
# dev/cargo.sh builds every checkout and worktree into its own directory,
# $DEV_BUILD_ROOT/target/<id>, and writes the checkout's path into the file .worktree there
# (again on every run, so the file's time is the time of the last use). This script removes
#   1. such a directory when its worktree is gone (not in `git worktree list`), or when nothing
#      in it changed for REAP_DAYS days;
#   2. a real `target/` directory inside a worktree (what cargo.sh used before, and what an
#      older branch's cargo.sh still uses) when nothing in it changed for REAP_DAYS days;
#   3. a `target` symlink in a worktree that points nowhere;
#   4. docker's build cache older than a week and its untagged images (REAP_DOCKER=0 skips this).
# It also runs `git worktree prune`. A directory that a running cargo, rustc or container uses
# is never touched. Meant to run daily (a systemd user timer, see dev/README.md); running it by
# hand at any time is safe.
#
# Environment (all optional):
#   REAP_DAYS        days without a change after which a directory goes   (default 5)
#   REAP_DOCKER      0 leaves docker alone                                (default 1)
#   DEV_BUILD_ROOT   as for dev/cargo.sh
#   DOCKER           container CLI                                        (default docker)
set -euo pipefail

dry=0
case "${1:-}" in
  -n) dry=1 ;;
  "") ;;
  -h|--help) sed -n '2,24p' "$0"; exit 0 ;;
  *) echo "usage: $0 [-n]" >&2; exit 2 ;;
esac
days="${REAP_DAYS:-5}"
case "$days" in ''|*[!0-9]*) echo "REAP_DAYS must be a whole number" >&2; exit 2 ;; esac
docker="${DOCKER:-docker}"

here="$(cd "$(dirname "$0")" && pwd)"
if [ -n "${DEV_BUILD_ROOT:-}" ]; then
  root="$DEV_BUILD_ROOT"
elif [ -d /build/cargo ] && [ -w /build/cargo ]; then
  root=/build/cargo
else
  root="${XDG_CACHE_HOME:-$HOME/.cache}/recipe-dev/build"
fi

git -C "$here" worktree prune
worktrees="$(git -C "$here" worktree list --porcelain | sed -n 's/^worktree //p')"

# What is running: the command lines of cargo and rustc, and the mounts and environment of
# every running container (dev/cargo.sh mounts the checkout and names the target directory).
running="$(ps -eo args= | grep -E '(^|[/ ])(cargo|rustc|sccache)( |$)' || true)"
if command -v "$docker" >/dev/null 2>&1; then
  ids="$("$docker" ps -q 2>/dev/null || true)"
  if [ -n "$ids" ]; then
    # shellcheck disable=SC2086
    running="$running
$("$docker" inspect --format '{{range .Mounts}}{{.Source}}{{"\n"}}{{end}}{{range .Config.Env}}{{.}}{{"\n"}}{{end}}' $ids 2>/dev/null || true)"
  fi
fi
# busy PATH...: true when something running names one of the paths (the path itself or below).
busy() {
  local p
  for p in "$@"; do
    [ -n "$p" ] || continue
    if printf '%s\n' "$running" | grep -qE "(^|[ =:])$(printf '%s' "$p" | sed 's/[][\.*^$+?(){}|]/\\&/g')(/|[ :]|\$)"; then
      return 0
    fi
  done
  return 1
}
# idle DIR: true when nothing in it was changed in the last $days days.
idle() { [ -z "$(find "$1" -mtime "-$days" -print -quit 2>/dev/null)" ]; }

freed=0
removed=0
reap() { # reap DIR REASON
  local kb
  kb="$(du -sk "$1" 2>/dev/null | cut -f1)"
  kb="${kb:-0}"
  if [ "$dry" = 1 ]; then
    echo "would remove $1 ($((kb / 1024)) MB): $2"
  else
    rm -rf -- "$1"
    echo "removed $1 ($((kb / 1024)) MB): $2"
  fi
  freed=$((freed + kb))
  removed=$((removed + 1))
}

# 1. the per-checkout directories of dev/cargo.sh
if [ -d "$root/target" ]; then
  for d in "$root"/target/*/; do
    [ -d "$d" ] || continue
    d="${d%/}"
    wt=""
    [ -f "$d/.worktree" ] && wt="$(head -n 1 "$d/.worktree")"
    if busy "$d" "$wt"; then
      echo "kept $d: in use"
      continue
    fi
    if [ -n "$wt" ] && ! printf '%s\n' "$worktrees" | grep -qxF "$wt"; then
      reap "$d" "its worktree $wt is gone"
    elif idle "$d"; then
      reap "$d" "nothing changed for $days days (${wt:-worktree unknown})"
    fi
  done
fi

# 2. and 3. inside the worktrees
while IFS= read -r wt; do
  [ -n "$wt" ] || continue
  t="$wt/target"
  if [ -L "$t" ]; then
    if [ ! -e "$t" ]; then
      if [ "$dry" = 1 ]; then echo "would remove the dangling symlink $t"; else rm -f -- "$t"; echo "removed the dangling symlink $t"; fi
    fi
  elif [ -d "$t" ]; then
    if busy "$wt"; then
      echo "kept $t: in use"
    elif idle "$t"; then
      reap "$t" "a target/ inside the worktree, nothing changed for $days days"
    fi
  fi
done <<EOF
$worktrees
EOF

echo "$removed build directories, $((freed / 1024)) MB$([ "$dry" = 1 ] && echo ' (dry run, nothing removed)')"

# 4. docker
if [ "${REAP_DOCKER:-1}" != 0 ] && command -v "$docker" >/dev/null 2>&1; then
  if [ "$dry" = 1 ]; then
    echo "would run: $docker builder prune -f --filter until=168h; $docker image prune -f"
  else
    # Printed by this shell, not by a pipe's last command: journald loses track of which unit
    # a line belongs to when the process that wrote it is already gone.
    out="$("$docker" builder prune -f --filter until=168h 2>&1 | tail -n 1 || true)"
    echo "docker build cache: $out"
    out="$("$docker" image prune -f 2>&1 | tail -n 1 || true)"
    echo "docker untagged images: $out"
  fi
fi
