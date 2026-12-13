#!/usr/bin/env bash
# Back up the authoritative recipes repository independently of the machine that hosts it.
# Run it from a different machine (e.g. from cron/a systemd timer), with a READ-ONLY deploy key.
#
# Usage:
#   backup-recipes-repo.sh --repo-url URL --dest DIR [--keep N] [--ssh-key FILE --known-hosts FILE]
#
# DIR/mirror.git           `git clone --mirror`, updated on every run (refs deleted upstream are
#                          pruned here, but stay in older bundles)
# DIR/bundles/recipes-<UTC time>-<short head>.bundle (+ .sha256, .refs)
#                          a self-contained `git bundle --all`, written only when the refs changed
#                          since the newest bundle; the newest N (default 30) are kept
# DIR/LAST_OK              time and refs of the last successful run (for monitoring)
#
# Restore: `git clone DIR/bundles/<newest>.bundle recipes` (or clone mirror.git), then push
# --mirror to a new remote. With --ssh-key the host key must already be in --known-hosts
# (StrictHostKeyChecking=yes): pin it from a verified fingerprint, see docs/OPERATIONS.md.
set -euo pipefail

GIT="${GIT:-git}"
repo_url="" dest="" keep=30 ssh_key="" known_hosts=""
while [ $# -gt 0 ]; do
  case "$1" in
    --repo-url) repo_url="${2:?}"; shift ;;
    --dest) dest="${2:?}"; shift ;;
    --keep) keep="${2:?}"; shift ;;
    --ssh-key) ssh_key="${2:?}"; shift ;;
    --known-hosts) known_hosts="${2:?}"; shift ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
die() { echo "backup-recipes-repo: $*" >&2; exit 1; }
say() { echo "backup-recipes-repo: $*" >&2; }
[ -n "$repo_url" ] && [ -n "$dest" ] || die "--repo-url and --dest are required"
[[ "$keep" =~ ^[1-9][0-9]*$ ]] || die "--keep must be a positive number"

export GIT_TERMINAL_PROMPT=0
if [ -n "$ssh_key" ]; then
  [ -n "$known_hosts" ] || die "--ssh-key needs --known-hosts (a pinned host key)"
  export GIT_SSH_COMMAND="ssh -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -i $ssh_key -o UserKnownHostsFile=$known_hosts"
fi

mkdir -p "$dest/bundles"
dest="$(cd "$dest" && pwd)"
if command -v flock >/dev/null 2>&1; then
  exec 9>"$dest/.lock"
  flock -n 9 || die "another backup is running in $dest"
fi

mirror="$dest/mirror.git"
if [ -d "$mirror" ]; then
  say "updating $mirror"
  "$GIT" -C "$mirror" remote set-url origin "$repo_url"
  "$GIT" -C "$mirror" remote update --prune >/dev/null
else
  say "creating mirror in $mirror"
  "$GIT" clone --quiet --mirror "$repo_url" "$mirror.tmp"
  mv "$mirror.tmp" "$mirror"
fi
"$GIT" -C "$mirror" fsck --connectivity-only --no-progress >/dev/null 2>&1 || die "git fsck failed on $mirror"
refs="$("$GIT" -C "$mirror" show-ref)" || die "the repository has no refs"
head="$("$GIT" -C "$mirror" rev-parse HEAD 2>/dev/null || printf '%s\n' "$refs" | head -n 1 | cut -d' ' -f1)"

# shellcheck disable=SC2012  # names are ours: recipes-<time>-<sha>.bundle
newest="$(ls -1 "$dest/bundles"/recipes-*.bundle 2>/dev/null | sort | tail -n 1 || true)"
if [ -n "$newest" ] && [ -f "$newest.refs" ] && [ "$(cat "$newest.refs")" = "$refs" ]; then
  say "refs unchanged since $(basename "$newest"); no new bundle"
else
  ts="$(date -u +%Y%m%dT%H%M%SZ)"
  bundle="$dest/bundles/recipes-$ts-${head:0:12}.bundle"
  "$GIT" -C "$mirror" bundle create "$bundle.tmp" --all 2>/dev/null
  "$GIT" -C "$mirror" bundle verify "$bundle.tmp" >/dev/null 2>&1 || die "bundle verification failed"
  mv "$bundle.tmp" "$bundle"
  (cd "$dest/bundles" && sha256sum "$(basename "$bundle")" > "$(basename "$bundle").sha256")
  printf '%s\n' "$refs" > "$bundle.refs"
  say "wrote $bundle"
fi

# rotation: keep the newest $keep bundles
# shellcheck disable=SC2012
{ ls -1 "$dest/bundles"/recipes-*.bundle 2>/dev/null || true; } | sort -r | tail -n +"$((keep + 1))" | while IFS= read -r old; do
  say "removing old bundle $(basename "$old")"
  rm -f -- "$old" "$old.sha256" "$old.refs"
done

{ date -u +%Y-%m-%dT%H:%M:%SZ; printf '%s\n' "$refs"; } > "$dest/LAST_OK"
say "ok: head ${head:0:12}, $(ls -1 "$dest/bundles"/recipes-*.bundle | wc -l) bundle(s) kept"
