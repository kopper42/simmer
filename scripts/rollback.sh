#!/usr/bin/env bash
# Switch the server back to the previous release (or a named one) and verify it. Run as root.
#
# Usage:
#   rollback.sh             make `previous` current
#   rollback.sh RELEASE_ID  make releases/RELEASE_ID current
#   rollback.sh --list      list installed releases
#   rollback.sh --force [RELEASE_ID]   switch even though the target cannot run on the database
#
# After a successful rollback `previous` points at the release that was current, so running
# rollback.sh twice returns to where you started. If the target does not become healthy, the
# script switches back to the release that was running and exits non-zero (see
# install-release.sh for exit codes and the overridable environment).
#
# This restores the binary only. If the database has migrations the target does not know (each
# release's MANIFEST records `schema=`, the highest migration it knows), the target would refuse
# to start: the rollback is then refused before anything is stopped, with the exact rebuild
# command to run first (rebuild the index with the target's binary, then run this again).
# --force switches anyway. Read docs/OPERATIONS.md, "Rollback and the database", first.
set -euo pipefail
here="$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")"
# shellcheck source=lib/release-lib.sh
. "$here/lib/release-lib.sh"

target=""
force=0
while [ $# -gt 0 ]; do
  case "$1" in
    --list) list_releases; exit 0 ;;
    --force) force=1 ;;
    -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
    -*) die "unknown option $1" ;;
    *) [ -z "$target" ] || die "only one release id"; target="$1" ;;
  esac
  shift
done

require_root
check_layout
take_lock

cur="$(link_target current)"
[ -n "$cur" ] || die "no current release"
if [ -z "$target" ]; then
  target="$(link_target previous)"
  [ -n "$target" ] || die "no previous release recorded; name one (rollback.sh --list)"
fi
[[ "$target" =~ ^[A-Za-z0-9._-]+$ ]] || die "invalid release id '$target'"
[ -d "$RELEASES/$target" ] || die "release $target is not installed (rollback.sh --list)"
[ "$target" != "$cur" ] && [ -n "$target" ] || die "release $target is already current"

from_before_rename "$target" && die "refusing to roll back to $target: $BEFORE_RENAME_HELP."

log "rolling back: $cur -> $target"
can_run_on_db "$target" "$cur"
if [ "$CAN_RUN" = no ]; then
  if [ "$force" != 1 ]; then
    printf 'ERROR: refusing to roll back: %s.\n' "$SCHEMA_NOTE" >&2
    rb="$(helper_script rollback)"
    db_rollback_help "$target" "${rb:-rollback.sh} $target"
    exit 1
  fi
  log "WARNING: --force: $SCHEMA_NOTE"
elif [ "$CAN_RUN" = unknown ]; then
  log "WARNING: $SCHEMA_NOTE"
fi
added="$(migrations_added "$target" "$cur")"
if [ -n "$added" ]; then
  log "WARNING: the current release $cur has migrations that $target does not know:"
  # shellcheck disable=SC2086
  printf '    %s\n' $added >&2
  log "WARNING: $target will refuse to start until the database is rebuilt with it."
fi

rc=0
switch_to "$target" "$cur" || rc=$?
if [ "$rc" = 0 ]; then
  set_pointer previous "$cur"
  log "rolled back to $target (previous: $cur)"
elif [ -n "$added" ]; then
  db_rollback_help "$target"
fi
exit "$rc"
