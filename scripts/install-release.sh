#!/usr/bin/env bash
# Install a release artifact built by scripts/build-release.sh. Run on the server as root.
#
# Usage:
#   install-release.sh ARTIFACT.tar.gz        verify, install, switch, restart, verify health
#   install-release.sh --adopt-legacy [--legacy-source DIR]
#                                             one-time: turn the binary installed by the old
#                                             deploy.sh into release "legacy-<timestamp>"
#   install-release.sh --list                 list installed releases
#   install-release.sh --schema-status        the database schema version and, per installed
#                                             release, whether it can run on that database
#
# Options:
#   --allow-dirty    accept an artifact built from a dirty tree (testing only)
#   --no-restart     install and verify the artifact, but do not switch to it
#
# Steps for an artifact: check ARTIFACT.sha256 (next to it, or $CHECKSUM_FILE), extract to a
# staging directory, check the MANIFEST, SHA256SUMS and the binary checksum, run
# `bin/simmer --version` (proves it runs on this OS), move it to releases/<id>, point
# `current` at it, restart the service and wait for $READY_URL (GET /ready) to answer 200
# "ready":true with the release's commit (a release without /ready: $HEALTH_URL, status ok and
# commit). While the process answers but is not ready yet (first full reindex, Forgejo
# unreachable and retried), the wait continues up to $HEALTH_TIMEOUT seconds (default 600) and
# logs the progress /ready reports; it gives up after $DOWN_TIMEOUT seconds (default 60) without
# any answer, or at once when systemd reports the unit failed.
#
# If the new release does not become ready, the script checks whether the release that was
# running can start against the database as it is now (each MANIFEST records `schema=`, the
# highest migration the release knows; the database's version is read with psql using
# DATABASE_URL from $ENV_FILE). If it can, `current` is switched back and the service restarted
# on it. If it cannot (the new release migrated the database) or that cannot be determined, the
# new release is LEFT IN PLACE and exact recovery steps are printed. On success `previous`
# points at the release that was running before, and releases beyond the newest $KEEP (plus
# current and previous) are deleted.
#
# Exit codes: 0 ok, 1 refused or failed and the old release runs again, 3 service left unhealthy
# (read the printed steps).
#
# Overridable from the environment (for tests and unusual hosts): PREFIX, BASE, RELEASES,
# BIN_DIR, SBIN_DIR, UNIT_DIR, SERVICE, SYSTEMCTL, JOURNALCTL, CURL, SLEEP, HEALTH_URL,
# READY_URL, HEALTH_TIMEOUT, DOWN_TIMEOUT, HEALTH_INTERVAL, KEEP, CHECKSUM_FILE, ENV_FILE,
# DB_SCHEMA_CMD, PSQL, ALLOW_NON_ROOT.
set -euo pipefail
here="$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")"
# shellcheck source=lib/release-lib.sh
. "$here/lib/release-lib.sh"

allow_dirty=0
no_restart=0
mode=install
artifact=""
legacy_source=""
while [ $# -gt 0 ]; do
  case "$1" in
    --allow-dirty) allow_dirty=1 ;;
    --no-restart) no_restart=1 ;;
    --adopt-legacy) mode=adopt ;;
    --legacy-source) legacy_source="${2:?--legacy-source needs a directory}"; shift ;;
    --list) mode=list ;;
    --schema-status) mode=schema ;;
    -h|--help) sed -n '2,46p' "$0"; exit 0 ;;
    -*) die "unknown option $1" ;;
    *) [ -z "$artifact" ] || die "only one artifact"; artifact="$1" ;;
  esac
  shift
done

if [ "$mode" = list ]; then
  list_releases
  exit 0
fi
if [ "$mode" = schema ]; then
  schema_status
  exit 0
fi

require_root
check_layout
take_lock

adopt_legacy() {
  [ -z "$(link_target current)" ] || die "$BASE/current already exists; nothing to adopt"
  local bin="$BIN_DIR/simmer"
  [ -f "$bin" ] && [ ! -L "$bin" ] || die "$bin is not a regular file; nothing to adopt"
  local id rel
  id="legacy-$(date -u +%Y%m%d%H%M%S)"
  rel="$RELEASES/$id"
  log "adopting the installed binary as release $id"
  mkdir -p "$rel/bin" "$rel/deploy"
  cp -p "$bin" "$rel/bin/simmer"
  [ -f "$BIN_DIR/simmer-mcp-stdio" ] && [ ! -L "$BIN_DIR/simmer-mcp-stdio" ] &&
    cp -p "$BIN_DIR/simmer-mcp-stdio" "$rel/deploy/simmer-mcp-stdio"
  [ -f "$UNIT_DIR/$SERVICE.service" ] && cp -p "$UNIT_DIR/$SERVICE.service" "$rel/deploy/$SERVICE.service"
  if [ -n "$legacy_source" ]; then
    [ -d "$legacy_source/migrations" ] && cp -R "$legacy_source/migrations" "$rel/migrations"
  fi
  # the highest migration the legacy binary knows, from its migrations/ (empty if not given)
  local schema
  schema="$(release_schema "$id")"
  cat > "$rel/MANIFEST" <<EOF
format=1
name=simmer
release=$id
legacy=true
commit=unknown
build_time=unknown
schema=$schema
binary_sha256=$(sha256sum "$rel/bin/simmer" | cut -d' ' -f1)
EOF
  chmod -R go-w "$rel"
  # Same binary content as the running process, so no restart is needed.
  set_pointer current "$id"
  install_entry_points "$id"
  log "adopted: current -> releases/$id (database schema it knows: ${schema:-unknown, pass --legacy-source}); /usr/local/bin entries are now symlinks into current"
}

if [ "$mode" = adopt ]; then
  adopt_legacy
  exit 0
fi

[ -n "$artifact" ] || die "usage: install-release.sh ARTIFACT.tar.gz (see --help)"
[ -f "$artifact" ] || die "no such file: $artifact"
if [ -z "$(link_target current)" ] && [ -f "$BIN_DIR/simmer" ] && [ ! -L "$BIN_DIR/simmer" ]; then
  die "$BIN_DIR/simmer is a plain file from the old deploy.sh. Run '$0 --adopt-legacy' first so there is a release to roll back to."
fi

# ---- verify -------------------------------------------------------------------------------
sumfile="${CHECKSUM_FILE:-$artifact.sha256}"
[ -f "$sumfile" ] || die "checksum file $sumfile not found (copy it together with the artifact)"
want="$(awk 'NR==1 {print $1}' "$sumfile")"
have="$(sha256sum "$artifact" | cut -d' ' -f1)"
[ "$want" = "$have" ] || die "checksum mismatch for $artifact: expected $want, got $have"
log "artifact checksum ok ($have)"

entries="$(tar -tzf "$artifact")" || die "cannot read $artifact"
top="$(printf '%s\n' "$entries" | head -n 1 | cut -d/ -f1)"
[[ "$top" =~ ^simmer-[A-Za-z0-9._-]+$ ]] || die "unexpected top-level directory '$top' in artifact"
while IFS= read -r e; do
  case "$e" in
    "$top"|"$top"/*) ;;
    *) die "artifact entry outside $top/: $e" ;;
  esac
  case "/$e/" in */../*) die "artifact entry with '..': $e" ;; esac
done <<<"$entries"

mkdir -p "$RELEASES"
staging="$(mktemp -d "$RELEASES/.incoming-XXXXXX")"
cleanup() { rm -rf "$staging"; }
trap cleanup EXIT
tar --no-same-owner -xzf "$artifact" -C "$staging"
src="$staging/$top"
manifest="$src/MANIFEST"
[ -f "$manifest" ] || die "artifact has no MANIFEST"
[ "$(manifest_get "$manifest" format)" = 1 ] || die "unsupported MANIFEST format"
id="$(manifest_get "$manifest" release)"
commit="$(manifest_get "$manifest" commit)"
dirty="$(manifest_get "$manifest" dirty)"
[ "$top" = "simmer-$id" ] || die "MANIFEST release '$id' does not match directory '$top'"
is_sha "$commit" || die "MANIFEST commit '$commit' is not a full commit id"
if [ "$dirty" != false ]; then
  [ "$allow_dirty" = 1 ] || die "artifact was built from a dirty tree (dirty=$dirty); refusing (--allow-dirty overrides)"
  log "WARNING: installing a dirty build"
fi
[ -f "$src/SHA256SUMS" ] || die "artifact has no SHA256SUMS"
(cd "$src" && sha256sum --quiet -c SHA256SUMS) || die "file checksums in SHA256SUMS do not match"
listed="$(wc -l < "$src/SHA256SUMS")"
actual="$(cd "$src" && find . -type f ! -name SHA256SUMS | wc -l)"
[ "$listed" -eq "$actual" ] || die "artifact contains files not listed in SHA256SUMS"
bin_sha="$(sha256sum "$src/bin/simmer" | cut -d' ' -f1)"
[ "$bin_sha" = "$(manifest_get "$manifest" binary_sha256)" ] || die "binary checksum does not match MANIFEST"
version_out="$("$src/bin/simmer" --version 2>&1)" || die "the binary does not run here: $version_out"
[[ "$version_out" == *"$(manifest_get "$manifest" commit_short)"* ]] || die "binary reports '$version_out', not commit $commit"
log "artifact verified: release $id, commit $commit ($version_out)"

# ---- place --------------------------------------------------------------------------------
rel="$RELEASES/$id"
if [ -d "$rel" ]; then
  if [ "$(manifest_get "$rel/MANIFEST" binary_sha256 2>/dev/null)" = "$bin_sha" ]; then
    log "release $id is already installed (identical binary); reusing it"
  else
    die "$rel exists with a different binary; remove it first if you really mean to replace it"
  fi
else
  chmod -R go-w "$src"
  mv "$src" "$rel"
fi

if [ "$no_restart" = 1 ]; then
  log "installed $rel; not switching (--no-restart)"
  exit 0
fi

old="$(link_target current)"
if [ "$old" = "$id" ]; then
  log "release $id is already current; restarting and verifying"
  if start_release "$id"; then exit 0; fi
  show_failure_context
  banner "Release $id (already current) is not healthy."
  exit 3
fi

rc=0
switch_to "$id" "$old" || rc=$?
if [ "$rc" = 0 ]; then
  [ -n "$old" ] && set_pointer previous "$old"
  prune_releases
  log "release $id is live (previous: ${old:-none})"
fi
exit "$rc"
