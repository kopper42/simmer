#!/usr/bin/env bash
# Tests of migrate-from-recipe-server.sh in a temp directory with a fake systemctl. No root, no
# systemd: a fake installation under the old names is built below $PREFIX.
set -euo pipefail
. "$(dirname "$0")/testlib.sh"

W="$TMP_ROOT/migrate"
FAKES="$W/fakes"
mkdir -p "$FAKES"
MIGRATE="$SCRIPTS/migrate-from-recipe-server.sh"
OUT="$W/out"

cat > "$FAKES/systemctl" <<'FAKE'
#!/usr/bin/env bash
echo "systemctl $*" >> "$FAKE_STATE/systemctl.log"
case "$1" in
  stop) [ -e "$FAKE_STATE/stop-fails" ] || rm -f "$FAKE_STATE/running" ;;
  is-active) [ -e "$FAKE_STATE/running" ] && exit 0; exit 3 ;;
esac
exit 0
FAKE
chmod +x "$FAKES/systemctl"

new_env() {  # fresh fake root for one scenario
  export PREFIX="$W/root-$1" FAKE_STATE="$W/state-$1"
  unset BASE RELEASES BIN_DIR SBIN_DIR UNIT_DIR SERVICE ENV_FILE ETC_DIR STATE_DIR
  rm -rf "$PREFIX" "$FAKE_STATE"
  mkdir -p "$PREFIX/opt" "$PREFIX/etc/systemd/system" "$PREFIX/var/lib" \
    "$PREFIX/usr/local/bin" "$PREFIX/usr/local/sbin" "$FAKE_STATE"
  export ALLOW_NON_ROOT=1 SYSTEMCTL="$FAKES/systemctl"
}

# an installation as the release scripts left it before the rename
make_old() {
  local o="$PREFIX/opt/recipe-server" id=0123456789ab s
  mkdir -p "$o/releases/$id/bin" "$o/releases/$id/deploy" "$o/releases/$id/scripts"
  printf '#!/bin/sh\necho "recipe-server 0.1.0"\n' > "$o/releases/$id/bin/recipe-server"
  chmod +x "$o/releases/$id/bin/recipe-server"
  echo wrapper > "$o/releases/$id/deploy/recipe-server-mcp-stdio"
  for s in install-release rollback rebuild-index; do echo "# $s" > "$o/releases/$id/scripts/$s.sh"; done
  ln -s "releases/$id" "$o/current"
  ln -s "$o/current/bin/recipe-server" "$PREFIX/usr/local/bin/recipe-server"
  ln -s "$o/current/deploy/recipe-server-mcp-stdio" "$PREFIX/usr/local/bin/recipe-server-mcp-stdio"
  for s in install-release rollback rebuild-index; do
    ln -s "$o/releases/$id/scripts/$s.sh" "$PREFIX/usr/local/sbin/recipe-server-$s"
  done
  echo "# old unit" > "$PREFIX/etc/systemd/system/recipe-server.service"
  mkdir -p "$PREFIX/etc/recipe-server" "$PREFIX/var/lib/recipe-server/repo/.git"
  printf 'SESSION_SECRET_FILE=/etc/recipe-server/session-secret\n' > "$PREFIX/etc/recipe-server/env"
  echo s3cret > "$PREFIX/etc/recipe-server/session-secret"
  echo ref > "$PREFIX/var/lib/recipe-server/repo/.git/HEAD"
  : > "$FAKE_STATE/running"
}

# snapshot: every path below $PREFIX with its type and link target, plus the running flag
snapshot() {
  (cd "$PREFIX" && find . -printf '%p %y %l\n' | sort)
  [ -e "$FAKE_STATE/running" ] && echo running
  return 0
}

# ---- dry run ------------------------------------------------------------------------------
t_begin "dry run"
new_env dry; make_old
before="$(snapshot)"
run_capture "$OUT" "$MIGRATE" --dry-run
assert_eq 0 "$RC" "exits 0"
assert_eq "$before" "$(snapshot)" "changes nothing below the root and leaves the service running"
assert_false "calls systemctl not at all" test -e "$FAKE_STATE/systemctl.log"
assert_contains "$OUT" "would run: $SYSTEMCTL stop recipe-server" "prints the stop"
assert_contains "$OUT" "would run: $SYSTEMCTL disable recipe-server" "prints the disable"
assert_contains "$OUT" "would run: rm -f -- $PREFIX/etc/systemd/system/recipe-server.service" "prints the unit removal"
assert_contains "$OUT" "would run: mv -T -- $PREFIX/opt/recipe-server $PREFIX/opt/simmer" "prints the move of /opt"
assert_contains "$OUT" "would run: mv -T -- $PREFIX/etc/recipe-server $PREFIX/etc/simmer" "prints the move of /etc"
assert_contains "$OUT" "would run: mv -T -- $PREFIX/var/lib/recipe-server $PREFIX/var/lib/simmer" "prints the move of /var/lib"
assert_contains "$OUT" "would run: ln -s -- $PREFIX/var/lib/simmer $PREFIX/var/lib/recipe-server" "prints the symlinks"
assert_contains "$OUT" "would run: rm -f -- $PREFIX/usr/local/sbin/recipe-server-rollback" "prints the link removal"
assert_contains "$OUT" "nothing was changed" "says so"

# ---- full run -----------------------------------------------------------------------------
t_begin "full run"
new_env full; make_old
run_capture "$OUT" "$MIGRATE"
assert_eq 0 "$RC" "exits 0"
assert_eq "systemctl stop recipe-server
systemctl is-active --quiet recipe-server
systemctl disable recipe-server
systemctl daemon-reload" "$(cat "$FAKE_STATE/systemctl.log")" "stops, checks, disables and reloads; starts nothing"
assert_false "old unit file is gone" test -e "$PREFIX/etc/systemd/system/recipe-server.service"
assert_false "no new unit is installed" test -e "$PREFIX/etc/systemd/system/simmer.service"
for d in opt etc var/lib; do
  assert_true "$d/simmer is a real directory" test -d "$PREFIX/$d/simmer" -a ! -L "$PREFIX/$d/simmer"
  assert_eq "$PREFIX/$d/simmer" "$(readlink "$PREFIX/$d/recipe-server")" "$d/recipe-server is a symlink to it"
done
assert_eq 0123456789ab "$(basename "$(readlink "$PREFIX/opt/simmer/current")")" "current still points at the old release"
assert_true "the old release is intact" test -x "$PREFIX/opt/simmer/releases/0123456789ab/bin/recipe-server"
assert_eq s3cret "$(cat "$PREFIX/etc/recipe-server/session-secret")" "old absolute paths still resolve (etc)"
assert_eq ref "$(cat "$PREFIX/var/lib/recipe-server/repo/.git/HEAD")" "old absolute paths still resolve (var/lib)"
assert_eq "" "$(find "$PREFIX/usr/local/bin" "$PREFIX/usr/local/sbin" -mindepth 1)" "old links in bin and sbin are removed, none added"
assert_contains "$OUT" "install-release.sh" "points at the install script"
assert_contains "$OUT" "systemctl enable simmer" "reminds to enable the new unit"

t_begin "second run"
run_capture "$OUT" "$MIGRATE"
assert_eq 1 "$RC" "is refused"
assert_contains "$OUT" "already exists" "because the new layout exists"

# ---- refusals -----------------------------------------------------------------------------
t_begin "new layout exists"
for existing in opt/simmer etc/simmer var/lib/simmer; do
  new_env exists; make_old
  mkdir -p "$PREFIX/$existing"
  before="$(snapshot)"
  run_capture "$OUT" "$MIGRATE"
  assert_eq 1 "$RC" "refused when $existing exists"
  assert_contains "$OUT" "$PREFIX/$existing already exists" "names $existing"
  assert_eq "$before" "$(snapshot)" "nothing changed, service still running ($existing)"
done
new_env exists; make_old
echo "# new unit" > "$PREFIX/etc/systemd/system/simmer.service"
run_capture "$OUT" "$MIGRATE"
assert_eq 1 "$RC" "refused when simmer.service exists"
assert_true "old layout untouched" test -d "$PREFIX/opt/recipe-server/releases"

t_begin "nothing to migrate"
new_env none
before="$(snapshot)"
run_capture "$OUT" "$MIGRATE"
assert_eq 1 "$RC" "refused on a host without the old installation"
assert_contains "$OUT" "nothing to migrate" "says so"
assert_eq "$before" "$(snapshot)" "nothing changed"
assert_false "systemctl not called" test -e "$FAKE_STATE/systemctl.log"
run_capture "$OUT" "$MIGRATE" --dry-run
assert_eq 1 "$RC" "the dry run is refused too"

t_begin "other refusals"
new_env stuck; make_old
: > "$FAKE_STATE/stop-fails"
run_capture "$OUT" "$MIGRATE"
assert_eq 1 "$RC" "refused when the old service does not stop"
assert_true "directories not moved" test -d "$PREFIX/var/lib/recipe-server/repo" -a ! -e "$PREFIX/var/lib/simmer"
new_env plain; make_old
rm "$PREFIX/usr/local/bin/recipe-server"; echo bin > "$PREFIX/usr/local/bin/recipe-server"
run_capture "$OUT" "$MIGRATE"
assert_eq 1 "$RC" "refused when /usr/local/bin/recipe-server is a plain file"
assert_true "service not stopped" test -e "$FAKE_STATE/running"
new_env root; make_old
run_capture "$OUT" env -u ALLOW_NON_ROOT "$MIGRATE"
if [ "$(id -u)" != 0 ]; then
  assert_eq 1 "$RC" "refused without root"
  assert_true "service not stopped" test -e "$FAKE_STATE/running"
fi
run_capture "$OUT" "$MIGRATE" --bogus
assert_eq 1 "$RC" "unknown option is refused"

t_summary
