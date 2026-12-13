#!/usr/bin/env bash
# One-time move of an installation made under the old name "recipe-server" to the Simmer names.
# Run on the server as root, once, from the extracted Simmer artifact (the installed release's
# scripts still use the old names).
#
# Usage:
#   migrate-from-recipe-server.sh            do it
#   migrate-from-recipe-server.sh --dry-run  print every step, change nothing
#
# What it does, in this order:
#   1. stops and disables recipe-server.service and removes its unit file
#   2. moves   /opt/recipe-server      -> /opt/simmer        (releases, current, previous)
#              /etc/recipe-server      -> /etc/simmer        (env file, secrets)
#              /var/lib/recipe-server  -> /var/lib/simmer    (clone, lock, import, pending images)
#      and leaves a symlink from each old directory to the new one: the env file, the unit of
#      an older release and the git clone's configuration hold absolute paths such as
#      /etc/recipe-server/session-secret, and those keep working through the symlink
#   3. removes the old links /usr/local/bin/recipe-server, /usr/local/bin/recipe-server-mcp-stdio
#      and /usr/local/sbin/recipe-server-{install-release,rollback,rebuild-index}
#
# It does NOT install or start anything. Afterwards the service is stopped; install the Simmer
# release with the install script of the same extracted artifact:
#   <extracted artifact>/scripts/install-release.sh /root/simmer-<id>.tar.gz
# That writes simmer.service, the /usr/local links and starts the service. Then run
# `systemctl enable simmer` so it starts at boot.
#
# It refuses to run (and changes nothing) when any part of the new layout already exists, when
# there is no old installation, or when an old directory is a mount point (move the mount by
# hand). The system user, the database and every setting keep their names.
#
# Going back to a release from before the rename is a manual procedure: docs/OPERATIONS.md,
# "Moving an installation from the old name".
#
# Overridable from the environment (for tests and unusual hosts), as in lib/release-lib.sh:
# PREFIX, BASE, BIN_DIR, SBIN_DIR, UNIT_DIR, SERVICE, SYSTEMCTL, ENV_FILE, ALLOW_NON_ROOT; and
# ETC_DIR, STATE_DIR (the new directories), OLD_BASE, OLD_ETC_DIR, OLD_STATE_DIR, OLD_SERVICE.
set -euo pipefail
here="$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")"
# shellcheck source=lib/release-lib.sh
. "$here/lib/release-lib.sh"

OLD_NAME=recipe-server
ETC_DIR="${ETC_DIR:-$(dirname "$ENV_FILE")}"
STATE_DIR="${STATE_DIR:-$PREFIX/var/lib/$SERVICE}"
OLD_BASE="${OLD_BASE:-$PREFIX/opt/$OLD_NAME}"
OLD_ETC_DIR="${OLD_ETC_DIR:-$PREFIX/etc/$OLD_NAME}"
OLD_STATE_DIR="${OLD_STATE_DIR:-$PREFIX/var/lib/$OLD_NAME}"
OLD_SERVICE="${OLD_SERVICE:-$OLD_NAME}"

dry_run=0
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) dry_run=1 ;;
    -h|--help) sed -n '2,36p' "$0"; exit 0 ;;
    *) die "unknown argument $1 (see --help)" ;;
  esac
  shift
done

# step COMMAND...: print the command; run it unless --dry-run
step() {
  if [ "$dry_run" = 1 ]; then
    printf 'would run: %s\n' "$*"
  else
    log "$*"
    "$@"
  fi
}

is_real_dir() { [ -d "$1" ] && [ ! -L "$1" ]; }

[ "$dry_run" = 1 ] || require_root

# ---- refuse before touching anything ------------------------------------------------------
old_links=(
  "$BIN_DIR/$OLD_NAME"
  "$BIN_DIR/$OLD_NAME-mcp-stdio"
  "$SBIN_DIR/$OLD_NAME-install-release"
  "$SBIN_DIR/$OLD_NAME-rollback"
  "$SBIN_DIR/$OLD_NAME-rebuild-index"
)
new_paths=(
  "$BASE" "$ETC_DIR" "$STATE_DIR"
  "$UNIT_DIR/$SERVICE.service"
  "$BIN_DIR/$SERVICE" "$BIN_DIR/$SERVICE-mcp-stdio"
)
for p in "${new_paths[@]}"; do
  if [ -e "$p" ] || [ -L "$p" ]; then
    die "$p already exists: this host already has the new layout (or part of it). Nothing was changed."
  fi
done

pairs=()  # "old|new" for every old directory that exists
for pair in "$OLD_BASE|$BASE" "$OLD_ETC_DIR|$ETC_DIR" "$OLD_STATE_DIR|$STATE_DIR"; do
  old="${pair%%|*}"
  if [ -L "$old" ]; then
    die "$old is a symlink, not a directory: this host looks migrated already. Nothing was changed."
  fi
  is_real_dir "$old" || continue
  if command -v mountpoint >/dev/null 2>&1 && mountpoint -q "$old"; then
    die "$old is a mount point; it cannot be renamed. Move the mount to ${pair##*|} by hand first. Nothing was changed."
  fi
  [ -d "$(dirname "${pair##*|}")" ] || die "$(dirname "${pair##*|}") does not exist. Nothing was changed."
  pairs+=("$pair")
done
if ! is_real_dir "$OLD_BASE"; then
  die "there is no $OLD_NAME installation here ($OLD_BASE is not a directory): nothing to migrate."
fi
if [ -e "$OLD_BASE/.git" ]; then
  die "$OLD_BASE is a git checkout (the layout from before releases). Bring it to the release layout with the old scripts first. Nothing was changed."
fi
for l in "${old_links[@]}"; do
  if [ -e "$l" ] && [ ! -L "$l" ]; then
    die "$l is a plain file, not a link into a release (an install from before the release layout). Nothing was changed."
  fi
done

# ---- 1. stop and disable the old unit -----------------------------------------------------
step "$SYSTEMCTL" stop "$OLD_SERVICE"
if [ "$dry_run" = 0 ] && "$SYSTEMCTL" is-active --quiet "$OLD_SERVICE"; then
  die "$OLD_SERVICE is still active after 'systemctl stop'; not moving its directories. Nothing was moved."
fi
step "$SYSTEMCTL" disable "$OLD_SERVICE"
if [ -e "$UNIT_DIR/$OLD_SERVICE.service" ] || [ -L "$UNIT_DIR/$OLD_SERVICE.service" ]; then
  step rm -f -- "$UNIT_DIR/$OLD_SERVICE.service"
fi
step "$SYSTEMCTL" daemon-reload

# ---- 2. move the directories, leave symlinks ----------------------------------------------
for pair in "${pairs[@]}"; do
  old="${pair%%|*}" new="${pair##*|}"
  step mv -T -- "$old" "$new"
  step ln -s -- "$new" "$old"
done

# ---- 3. remove the old entry points -------------------------------------------------------
for l in "${old_links[@]}"; do
  if [ -L "$l" ]; then
    step rm -f -- "$l"
  fi
done

if [ "$dry_run" = 1 ]; then
  printf 'dry run: nothing was changed.\n'
  exit 0
fi
log "done. The service is stopped and no unit is installed."
cat >&2 <<EOF
Next: install the Simmer release with the install script of this same artifact, e.g.
    $here/install-release.sh /root/$SERVICE-<id>.tar.gz
It installs $SERVICE.service and the links in $BIN_DIR and $SBIN_DIR, and starts the service.
Then make it start at boot (the old unit was disabled above):
    systemctl enable $SERVICE
The releases installed before the rename stay in $BASE/releases, but the Simmer scripts do not
switch back to them: see docs/OPERATIONS.md, "Moving an installation from the old name".
EOF
