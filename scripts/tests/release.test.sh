#!/usr/bin/env bash
# End-to-end tests of install-release.sh and rollback.sh in a temp directory, with a fake
# systemctl (records calls, "runs" whatever `current` points at) and a fake curl (answers the
# health check for the running release). No root, no systemd, no network.
set -euo pipefail
. "$(dirname "$0")/testlib.sh"

W="$TMP_ROOT/release"
FAKES="$W/fakes"
ARTS="$W/artifacts"
mkdir -p "$FAKES" "$ARTS"

# ---- fakes --------------------------------------------------------------------------------
cat > "$FAKES/systemctl" <<'EOF'
#!/usr/bin/env bash
# flags: failed-<id> (the unit of release <id> fails: is-active says "failed")
echo "systemctl $*" >> "$FAKE_STATE/systemctl.log"
case "$1" in
  restart|start)
    id="$(basename "$(readlink "$BASE/current")")"
    echo "$id" > "$FAKE_STATE/running"
    echo "$id" >> "$FAKE_STATE/starts" ;;
  stop) : > "$FAKE_STATE/running" ;;
  is-active)
    id="$(cat "$FAKE_STATE/running" 2>/dev/null)"
    if [ -n "$id" ] && [ -e "$FAKE_STATE/failed-$id" ]; then [ "$2" = --quiet ] || echo failed; exit 3; fi
    if [ -n "$id" ]; then [ "$2" = --quiet ] || echo active; exit 0; fi
    [ "$2" = --quiet ] || echo inactive; exit 3 ;;
esac
exit 0
EOF
cat > "$FAKES/curl" <<'EOF'
#!/usr/bin/env bash
# fake /health and /ready of the running release (like the real server, /ready carries the
# commit). Flags per release id: unhealthy-<id> (nothing answers), notready-<id> (/ready is 503
# while /health still says ok, e.g. Postgres unreachable), legacy-<id> (a release from before
# /ready: 404 there, commit only in /health), starting-<id> containing N (the first N /ready
# answers are 503 "indexing"), degraded-<id> (ready, remote unreachable).
url="${*: -1}" fmt=""
while [ $# -gt 0 ]; do [ "$1" = -w ] && fmt="$2"; shift; done
id="$(cat "$FAKE_STATE/running" 2>/dev/null)" || exit 7
[ -n "$id" ] || exit 7
[ -e "$FAKE_STATE/unhealthy-$id" ] && exit 7
commit="$(sed -n 's/^commit=//p' "$BASE/releases/$id/MANIFEST")"
c=""; [ "$commit" = unknown ] || c=",\"commit\":\"$commit\""
case "$url" in
  */ready)
    n="$(cat "$FAKE_STATE/starting-$id" 2>/dev/null || echo 0)"
    if [ -e "$FAKE_STATE/legacy-$id" ]; then code=404; body='{"error":{"code":"not_found"}}'
    elif [ -e "$FAKE_STATE/notready-$id" ]; then code=503; body="{\"ready\":false,\"status\":\"database_unavailable\",\"degraded\":false,\"version\":\"0.1.0\"$c,\"checks\":{\"database\":{\"ok\":false}}}"
    elif [ "$n" -gt 0 ]; then
      echo $((n - 1)) > "$FAKE_STATE/starting-$id"
      st=indexing; [ "$n" -le 2 ] && st=retrying
      code=503; body="{\"ready\":false,\"status\":\"indexing\",\"degraded\":false,\"version\":\"0.1.0\"$c,\"checks\":{\"database\":{\"ok\":true},\"remote\":{\"ok\":true,\"error\":null}},\"startup\":{\"state\":\"$st\",\"attempts\":0}}"
    elif [ -e "$FAKE_STATE/degraded-$id" ]; then
      code=200; body="{\"ready\":true,\"status\":\"degraded\",\"degraded\":true,\"version\":\"0.1.0\"$c,\"checks\":{\"remote\":{\"ok\":false,\"error\":\"cannot reach forgejo\"}},\"startup\":{\"state\":\"retrying\"}}"
    else code=200; body="{\"ready\":true,\"status\":\"ready\",\"degraded\":false,\"version\":\"0.1.0\"$c,\"checks\":{\"database\":{\"ok\":true}}}"; fi
    [ -e "$FAKE_STATE/legacy-$id" ] && c="" ;;
  */health) code=200; body="{\"status\":\"ok\",\"version\":\"0.1.0\"$c}" ;;
  *) code=404; body='{}' ;;
esac
printf '%s' "$body"
[ -n "$fmt" ] && printf '\n%s' "$code"
[ -z "$fmt" ] && [ "$code" -ge 400 ] && exit 22
exit 0
EOF
# For running the recovery commands the scripts print: `systemctl`, `psql` and `runuser` on PATH.
# psql answers what rebuild-index.sh asks; dropping the schema and re-running "the old binary"
# leaves the database at the schema in $FAKE_STATE/rebuilt_schema (default 1).
mkdir -p "$FAKES/bin"
cp "$FAKES/systemctl" "$FAKES/bin/systemctl"
cat > "$FAKES/bin/psql" <<'EOF'
#!/usr/bin/env bash
echo "psql $* (PGPASSWORD set: ${PGPASSWORD:+yes})" >> "$FAKE_STATE/psql.log"
sql="$*"
case "$sql" in
  *"DROP SCHEMA"*) cat "$FAKE_STATE/rebuilt_schema" 2>/dev/null > "$FAKE_STATE/db_schema" || echo 1 > "$FAKE_STATE/db_schema" ;;
  *"to_regclass"*) echo f ;;
  *"count(*)"*) echo 3 ;;
  *"SELECT 1"*) echo 1 ;;
esac
exit 0
EOF
cat > "$FAKES/bin/runuser" <<'EOF'
#!/usr/bin/env bash
echo "runuser $*" >> "$FAKE_STATE/runuser.log"
while [ $# -gt 0 ] && [ "$1" != -- ]; do shift; done
shift
exec "$@"
EOF
chmod +x "$FAKES/systemctl" "$FAKES/curl" "$FAKES/bin/"*

new_env() {  # fresh fake root for one scenario
  export PREFIX="$W/root-$1" FAKE_STATE="$W/state-$1"
  export BASE="$PREFIX/opt/simmer"
  unset RELEASES BIN_DIR SBIN_DIR UNIT_DIR
  rm -rf "$PREFIX" "$FAKE_STATE"
  mkdir -p "$PREFIX/usr/local/bin" "$PREFIX/etc/systemd/system" "$FAKE_STATE"
  export ALLOW_NON_ROOT=1 SYSTEMCTL="$FAKES/systemctl" CURL="$FAKES/curl" JOURNALCTL=true SLEEP=true
  export HEALTH_TIMEOUT=2 HEALTH_INTERVAL=1 KEEP=5 DOWN_TIMEOUT=60
  # the database schema as the scripts see it: the content of $FAKE_STATE/db_schema (empty: unknown)
  export DB_SCHEMA_CMD="cat '$FAKE_STATE/db_schema' 2>/dev/null"
  unset ENV_FILE
}

# write_env_file: the service environment file, with a password that must never be printed
write_env_file() {
  mkdir -p "$PREFIX/etc/simmer"
  printf 'DATABASE_URL=postgres://recipes:S3cretPassw0rd@127.0.0.1:5432/recipes\nMCP_TOKEN=tok-not-printed\n' > "$PREFIX/etc/simmer/env"
}

# run_printed OUTFILE MARKER: run, in order, every command line the script printed after the
# line containing MARKER (lines indented by exactly four spaces that start with a command), with
# the fake systemctl/psql/runuser first on PATH. RC is the first failing exit code (0 if none).
run_printed() {
  local out="$1" marker="$2" line rc=0 cmds
  cmds="$(awk -v m="$marker" 'index($0, m) {on=1; next} on && /^    (systemctl|\/|rollback|rebuild)/ {sub(/^    /, ""); print}' "$out")"
  printf '%s\n' "$cmds" > "$W/printed-commands"
  [ -n "$cmds" ] || { RC=99; return; }
  mkdir -p "$W/home" "$W/cwd"
  while IFS= read -r line; do
    (cd "$W/cwd" && PATH="$FAKES/bin:$PATH" HOME_FOR_SERVICE="$W/home" bash -c "$line") >> "$W/printed-run.log" 2>&1 || { rc=$?; break; }
  done <<<"$cmds"
  RC=$rc
}

# legacy install as left by the old deploy.sh: plain files
make_legacy() {
  printf '#!/bin/sh\necho "simmer 0.1.0"\n' > "$PREFIX/usr/local/bin/simmer"
  printf '#!/bin/sh\necho legacy-wrapper\n' > "$PREFIX/usr/local/bin/simmer-mcp-stdio"
  chmod +x "$PREFIX/usr/local/bin/simmer" "$PREFIX/usr/local/bin/simmer-mcp-stdio"
  echo "# legacy unit" > "$PREFIX/etc/systemd/system/simmer.service"
}

# make_artifact N [dirty] [migrations...] -> prints the tarball path; commit = sha1("commit N")
# Options via env: REPORT_COMMIT (what --version prints), TAMPER=binary|tarball|extra
make_artifact() {
  local n="$1" dirty="${2:-false}"; shift 2 || shift $#
  local commit short id stage name report m
  commit="$(printf 'commit %s' "$n" | sha1sum | cut -c1-40)"
  short="${commit:0:12}"
  id="$short"; [ "$dirty" = true ] && id="$short-dirty"
  name="simmer-$id"
  stage="$ARTS/stage-$n/$name"
  rm -rf "$ARTS/stage-$n"; mkdir -p "$stage/bin" "$stage/deploy" "$stage/scripts/lib" "$stage/migrations"
  report="${REPORT_COMMIT:-$short}"
  printf '#!/bin/sh\necho "simmer 0.1.0 (commit %s, built 2026-12-05T00:00:00Z)"\n' "$report" > "$stage/bin/simmer"
  chmod +x "$stage/bin/simmer"
  printf '[Service]\nExecStart=/usr/local/bin/simmer serve\n# release %s\n' "$id" > "$stage/deploy/simmer.service"
  printf '#!/bin/sh\necho wrapper %s\n' "$id" > "$stage/deploy/simmer-mcp-stdio"
  chmod +x "$stage/deploy/simmer-mcp-stdio"
  cp "$SCRIPTS/install-release.sh" "$SCRIPTS/rollback.sh" "$SCRIPTS/rebuild-index.sh" "$stage/scripts/"
  cp "$SCRIPTS"/lib/*.sh "$stage/scripts/lib/"
  echo "-- init" > "$stage/migrations/0001_init.sql"
  for m in "$@"; do echo "-- $m" > "$stage/migrations/$m"; done
  local schema
  schema="$(find "$stage/migrations" -name '*.sql' -printf '%f\n' | sed -n 's/^0*\([0-9][0-9]*\)_.*/\1/p' | sort -n | tail -n 1)"
  cat > "$stage/MANIFEST" <<EOF
format=1
name=simmer
release=$id
version=0.1.0
commit=$commit
commit_short=$short
dirty=$dirty
build_time=2026-12-05T00:00:00Z
rustc=rustc 1.100.1
target=x86_64-unknown-linux-gnu
build_image=test
schema=$schema
binary_sha256=$(sha256sum "$stage/bin/simmer" | cut -d' ' -f1)
EOF
  (cd "$stage" && find . -type f ! -name SHA256SUMS -printf '%P\n' | LC_ALL=C sort | xargs -d '\n' sha256sum > SHA256SUMS)
  case "${TAMPER:-}" in
    binary) echo "# changed" >> "$stage/bin/simmer" ;;
    extra) echo "surprise" > "$stage/unlisted-file" ;;
  esac
  tar -C "$ARTS/stage-$n" -czf "$ARTS/$name.tar.gz" "$name"
  (cd "$ARTS" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
  [ "${TAMPER:-}" = tarball ] && echo "junk" >> "$ARTS/$name.tar.gz"
  echo "$ARTS/$name.tar.gz"
}
commit_of() { printf 'commit %s' "$1" | sha1sum | cut -c1-40; }
id_of() { commit_of "$1" | cut -c1-12; }
cur() { basename "$(readlink "$BASE/current")"; }
prev() { basename "$(readlink "$BASE/previous" 2>/dev/null)" 2>/dev/null || true; }
INSTALL="$SCRIPTS/install-release.sh"
ROLLBACK="$SCRIPTS/rollback.sh"
OUT="$W/out"

# ---- scenarios ----------------------------------------------------------------------------
t_begin "old layout"
new_env layout
mkdir -p "$BASE/.git"
A="$(make_artifact 1)"
run_capture "$OUT" "$INSTALL" "$A"
assert_eq 1 "$RC" "refuses while /opt/simmer is a git checkout"
assert_contains "$OUT" "old layout" "explains the old layout"

t_begin "adopt legacy"
new_env adopt
make_legacy
run_capture "$OUT" "$INSTALL" "$A"
assert_eq 1 "$RC" "refuses to install over a plain legacy binary without --adopt-legacy"
assert_contains "$OUT" "--adopt-legacy" "tells the operator to adopt first"
mkdir -p "$W/old-checkout/migrations"; echo "-- init" > "$W/old-checkout/migrations/0001_init.sql"
run_capture "$OUT" "$INSTALL" --adopt-legacy --legacy-source "$W/old-checkout"
assert_eq 0 "$RC" "adopt-legacy succeeds"
legacy="$(cur)"
assert_true "current points at a legacy-* release" test "${legacy#legacy-}" != "$legacy"
assert_true "/usr/local/bin/simmer is now a symlink" test -L "$PREFIX/usr/local/bin/simmer"
assert_eq "simmer 0.1.0" "$("$PREFIX/usr/local/bin/simmer")" "the symlink still runs the legacy binary"
assert_eq "legacy-wrapper" "$("$PREFIX/usr/local/bin/simmer-mcp-stdio")" "the mcp wrapper still works"
assert_true "legacy migrations recorded" test -f "$BASE/releases/$legacy/migrations/0001_init.sql"
assert_false "no restart for adoption" grep -q restart "$FAKE_STATE/systemctl.log"

t_begin "install"
echo "$legacy" > "$FAKE_STATE/running"
run_capture "$OUT" "$INSTALL" "$A"
assert_eq 0 "$RC" "first real release installs"
assert_eq "$(id_of 1)" "$(cur)" "current -> new release"
assert_eq "$legacy" "$(prev)" "previous -> legacy"
assert_eq "$(id_of 1)" "$(cat "$FAKE_STATE/running")" "service restarted on the new release"
assert_contains "$PREFIX/etc/systemd/system/simmer.service" "# release $(id_of 1)" "unit installed from the release"
assert_contains "$FAKE_STATE/systemctl.log" "daemon-reload" "daemon-reload called"
assert_eq "simmer 0.1.0 (commit $(id_of 1), built 2026-12-05T00:00:00Z)" "$("$PREFIX/usr/local/bin/simmer" --version)" "/usr/local/bin/simmer runs the new binary"
assert_eq "wrapper $(id_of 1)" "$("$PREFIX/usr/local/bin/simmer-mcp-stdio")" "mcp wrapper follows current"
assert_eq "wrapper $(id_of 1)" "$("$PREFIX/usr/local/bin/simmer-admin")" "simmer-admin is the same wrapper"
assert_true "sbin rollback entry point installed" test -L "$PREFIX/usr/local/sbin/simmer-rollback"
assert_true "no staging directories left" bash -c "! ls -d '$BASE'/releases/.incoming-* 2>/dev/null"
assert_contains "$OUT" "\"commit\":\"$(commit_of 1)\"" "health check saw the expected commit"
assert_contains "$OUT" '"ready":true' "and the release was ready"

t_begin "reinstall current"
run_capture "$OUT" "$INSTALL" "$A"
assert_eq 0 "$RC" "installing the current release again just restarts and verifies"
assert_eq "$legacy" "$(prev)" "previous unchanged"

t_begin "install + rollback"
B="$(make_artifact 2)"
run_capture "$OUT" "$INSTALL" "$B"
assert_eq 0 "$RC" "second release installs"
assert_eq "$(id_of 2)" "$(cur)" "current -> B"
assert_eq "$(id_of 1)" "$(prev)" "previous -> A"
run_capture "$OUT" "$ROLLBACK"
assert_eq 0 "$RC" "rollback succeeds"
assert_eq "$(id_of 1)" "$(cur)" "current -> A after rollback"
assert_eq "$(id_of 2)" "$(prev)" "previous -> B after rollback"
assert_eq "$(id_of 1)" "$(cat "$FAKE_STATE/running")" "service runs A"
run_capture "$OUT" "$ROLLBACK"
assert_eq 0 "$RC" "second rollback returns"
assert_eq "$(id_of 2)" "$(cur)" "current -> B again"
run_capture "$OUT" "$ROLLBACK" "$legacy"
assert_eq 0 "$RC" "rollback to a named release (legacy, no commit to check)"
assert_eq "$legacy" "$(cur)" "current -> legacy"
assert_contains "$PREFIX/etc/systemd/system/simmer.service" "# legacy unit" "legacy unit restored"
run_capture "$OUT" "$ROLLBACK" "$(id_of 2)"
assert_eq 0 "$RC" "back to B by name"
run_capture "$OUT" "$ROLLBACK" nope
assert_eq 1 "$RC" "rollback to an unknown release is refused"
run_capture "$OUT" "$ROLLBACK" "$(id_of 2)"
assert_eq 1 "$RC" "rollback to the current release is refused"
run_capture "$OUT" "$ROLLBACK" --list
assert_contains "$OUT" "current  $(id_of 2)" "--list marks current"

t_begin "failed release"
C="$(make_artifact 3)"
touch "$FAKE_STATE/unhealthy-$(id_of 3)"
before_prev="$(prev)"
run_capture "$OUT" "$INSTALL" "$C"
assert_eq 1 "$RC" "unhealthy release exits 1"
assert_eq "$(id_of 2)" "$(cur)" "current switched back to B"
assert_eq "$before_prev" "$(prev)" "previous unchanged"
assert_eq "$(id_of 2)" "$(cat "$FAKE_STATE/running")" "service runs B again"
assert_contains "$OUT" "did not become healthy" "failure is loud"
assert_contains "$OUT" "is running again and healthy" "reports the successful switch back"
assert_contains "$PREFIX/etc/systemd/system/simmer.service" "# release $(id_of 2)" "B's unit restored"

t_begin "release that is up but not ready"
rm -f "$FAKE_STATE/unhealthy-$(id_of 3)"
touch "$FAKE_STATE/notready-$(id_of 3)"
run_capture "$OUT" "$INSTALL" "$C"
assert_eq 1 "$RC" "a release whose /ready is 503 fails although its /health says ok"
assert_eq "$(id_of 2)" "$(cur)" "current switched back to B"
assert_contains "$OUT" '"ready":false' "the log shows the readiness answer"
rm -f "$FAKE_STATE/notready-$(id_of 3)"

t_begin "rollback target from before /ready"
touch "$FAKE_STATE/unhealthy-$(id_of 3)" "$FAKE_STATE/legacy-$(id_of 2)"
run_capture "$OUT" "$INSTALL" "$C"
assert_eq 1 "$RC" "C still fails"
assert_contains "$OUT" "is running again and healthy" "an old release (404 on /ready) is judged by /health"
assert_contains "$OUT" "health: 200" "and /health was consulted"
rm -f "$FAKE_STATE/legacy-$(id_of 2)"  # C stays unhealthy for "both fail"

t_begin "both fail"
touch "$FAKE_STATE/unhealthy-$(id_of 2)"
run_capture "$OUT" "$INSTALL" "$C"
assert_eq 3 "$RC" "exit 3 when the old release does not come back either"
assert_contains "$OUT" "ALSO FAILED" "says so"
assert_contains "$OUT" "rebuild-index.sh" "points at the database rebuild"
rm -f "$FAKE_STATE/unhealthy-$(id_of 2)" "$FAKE_STATE/unhealthy-$(id_of 3)"

t_begin "migrations"
D="$(make_artifact 4 false 0002_ids.sql)"
run_capture "$OUT" "$INSTALL" "$D"
assert_eq 0 "$RC" "release with a new migration installs"
assert_contains "$OUT" "adds database migrations" "warns about new migrations"
assert_contains "$OUT" "0002_ids.sql" "names the migration"
run_capture "$OUT" "$ROLLBACK"
assert_contains "$OUT" "has migrations that" "rollback warns that the target lacks a migration"

t_begin "readiness: a slow first index is waited for, with progress"
new_env slow
export HEALTH_TIMEOUT=60
S1="$(make_artifact 31)"
run_capture "$OUT" "$INSTALL" "$S1"
assert_eq 0 "$RC" "fresh install"
S2="$(make_artifact 32 false 0002_ids.sql)"
echo 5 > "$FAKE_STATE/starting-$(id_of 32)"
run_capture "$OUT" "$INSTALL" "$S2"
assert_eq 0 "$RC" "a release that answers 'indexing' for a while is not abandoned"
assert_eq "$(id_of 32)" "$(cur)" "and becomes current"
assert_contains "$OUT" "process is up, not ready yet" "logs that the process is up"
assert_contains "$OUT" "status=indexing startup=indexing" "shows the progress /ready reports"
assert_contains "$OUT" "startup=retrying" "and each change of it"
S3="$(make_artifact 33 false 0002_ids.sql)"
touch "$FAKE_STATE/degraded-$(id_of 33)"
run_capture "$OUT" "$INSTALL" "$S3"
assert_eq 0 "$RC" "ready but degraded (Forgejo unreachable) counts as ready"
assert_contains "$OUT" "DEGRADED" "and says so"
assert_contains "$OUT" "remote_error=cannot reach forgejo" "with the reason"

t_begin "readiness: a failed process is detected at once"
export HEALTH_TIMEOUT=600 DOWN_TIMEOUT=3
S4="$(make_artifact 34 false 0002_ids.sql)"
touch "$FAKE_STATE/unhealthy-$(id_of 34)" "$FAKE_STATE/failed-$(id_of 34)"
run_capture "$OUT" "$INSTALL" "$S4"
assert_eq 1 "$RC" "failed unit: switched back"
assert_contains "$OUT" "systemctl is-active: failed" "recognises the failed unit"
assert_not_contains "$OUT" "not healthy after 600s" "without waiting for HEALTH_TIMEOUT"
assert_eq "$(id_of 33)" "$(cur)" "previous release current again (same schema)"

t_begin "readiness: a process that never answers is given up after DOWN_TIMEOUT"
rm -f "$FAKE_STATE/failed-$(id_of 34)"
run_capture "$OUT" "$INSTALL" "$S4"
assert_eq 1 "$RC" "not answering: switched back"
assert_contains "$OUT" "has not answered for 4s (DOWN_TIMEOUT=3s" "gives up after DOWN_TIMEOUT"
export HEALTH_TIMEOUT=2 DOWN_TIMEOUT=60

t_begin "first deploy over the schema change: database too new for the legacy release"
new_env m1
make_legacy
write_env_file
mkdir -p "$W/m1-legacy/migrations"; echo "-- init" > "$W/m1-legacy/migrations/0001_init.sql"
run_capture "$OUT" "$INSTALL" --adopt-legacy --legacy-source "$W/m1-legacy"
legacy="$(cur)"
assert_contains "$BASE/releases/$legacy/MANIFEST" "schema=1" "the adopted legacy release records schema 1"
echo "$legacy" > "$FAKE_STATE/running"
echo 1 > "$FAKE_STATE/db_schema"
N="$(make_artifact 41 false 0002_index_recovery.sql 0006_stable_recipe_ids.sql)"
assert_contains "$(tar -xzOf "$N" "simmer-$(id_of 41)/MANIFEST")" "schema=6" "the manifest records the highest migration"
touch "$FAKE_STATE/notready-$(id_of 41)"
echo 6 > "$FAKE_STATE/db_schema"  # the new release migrated the database, then never got ready
run_capture "$OUT" "$INSTALL" "$N"
assert_eq 3 "$RC" "exit 3: left unhealthy"
assert_eq "$(id_of 41)" "$(cur)" "the new release stays current (no blind switch back)"
assert_eq "$(id_of 41)" "$(cat "$FAKE_STATE/running")" "and keeps running"
assert_contains "$OUT" "NOT switching back to $legacy" "says it does not switch back"
assert_contains "$OUT" "database is at schema 6, newer than release $legacy understands (up to 1)" "and why"
assert_not_contains "$OUT" "S3cretPassw0rd" "the database password is never printed"
assert_contains "$OUT" "--confirm recipes" "the printed rebuild names the real database"
assert_true "helper links resolve while legacy has no scripts" test -e "$PREFIX/usr/local/sbin/simmer-rebuild-index"
rm -f "$FAKE_STATE/notready-$(id_of 41)"
run_printed "$OUT" "3. To go back"
assert_eq 0 "$RC" "the printed recovery commands run as printed (stop, rebuild with $legacy's binary, rollback)"
assert_contains "$W/printed-commands" "$BASE/releases/$(id_of 41)/scripts/rebuild-index.sh --env-file $PREFIX/etc/simmer/env" "using a rebuild-index.sh that exists"
assert_contains "$W/printed-commands" "--binary $BASE/releases/$legacy/bin/simmer" "with the legacy binary"
assert_eq "$legacy" "$(cur)" "legacy is current after the recovery"
assert_eq "$legacy" "$(cat "$FAKE_STATE/running")" "and running"
assert_eq 1 "$(cat "$FAKE_STATE/db_schema")" "the database was rebuilt to the legacy schema"
for s in rollback rebuild-index install-release; do
  assert_true "sbin/simmer-$s resolves after the rollback to legacy" test -f "$PREFIX/usr/local/sbin/simmer-$s"
done
assert_eq "$BASE/releases/$(id_of 41)/scripts/rollback.sh" "$(readlink "$PREFIX/usr/local/sbin/simmer-rollback")" "and points into the newest release that has it"

t_begin "new release fails before migrating: switching back is safe"
N2="$(make_artifact 42 false 0002_index_recovery.sql 0006_stable_recipe_ids.sql)"
touch "$FAKE_STATE/notready-$(id_of 42)"
echo 1 > "$FAKE_STATE/db_schema"
run_capture "$OUT" "$INSTALL" "$N2"
assert_eq 1 "$RC" "switched back"
assert_contains "$OUT" "database is at schema 1 and release $legacy knows migrations up to 1" "after checking the schema"
assert_eq "$legacy" "$(cur)" "legacy current again"

t_begin "database schema unknown and the new release adds migrations: no blind switch back"
: > "$FAKE_STATE/db_schema"
run_capture "$OUT" "$INSTALL" "$N2"
assert_eq 3 "$RC" "left in place"
assert_contains "$OUT" "could not be read" "explains that the schema is unknown"
assert_eq "$(id_of 42)" "$(cur)" "new release still current"
echo 6 > "$FAKE_STATE/db_schema"
run_printed "$OUT" "3. To go back"
assert_eq 0 "$RC" "the printed recovery works here too"
assert_eq "$legacy" "$(cur)" "legacy current"

t_begin "both fail: the printed database recovery works"
echo 1 > "$FAKE_STATE/db_schema"
touch "$FAKE_STATE/unhealthy-$legacy"
run_capture "$OUT" "$INSTALL" "$N2"
assert_eq 3 "$RC" "exit 3 when the legacy release does not come back either"
assert_contains "$OUT" "ALSO FAILED" "says so"
rm -f "$FAKE_STATE/notready-$(id_of 42)" "$FAKE_STATE/unhealthy-$legacy"
run_printed "$OUT" "Database note"
assert_eq 0 "$RC" "the printed command lines run (stop, rebuild with an existing script, start)"
assert_contains "$W/printed-commands" "$BASE/releases/$(id_of 42)/scripts/rebuild-index.sh" "the rebuild script is the newest release's"
assert_eq "$legacy" "$(cat "$FAKE_STATE/running")" "legacy runs again"

t_begin "rollback is refused when the target cannot run on the database"
rm -f "$FAKE_STATE/notready-$(id_of 41)"
run_capture "$OUT" "$ROLLBACK" "$(id_of 41)"
assert_eq 0 "$RC" "forward to the new release"
echo 6 > "$FAKE_STATE/db_schema"
starts_before="$(wc -l < "$FAKE_STATE/starts")"
run_capture "$OUT" "$ROLLBACK" "$legacy"
assert_eq 1 "$RC" "rollback to legacy refused"
assert_contains "$OUT" "refusing to roll back" "explains"
assert_eq "$(id_of 41)" "$(cur)" "nothing switched"
assert_eq "$starts_before" "$(wc -l < "$FAKE_STATE/starts")" "nothing restarted"
run_printed "$OUT" "Database note"
assert_eq 0 "$RC" "the printed commands (stop, rebuild, rollback) run"
assert_eq "$legacy" "$(cur)" "legacy current after them"
run_capture "$OUT" "$INSTALL" --schema-status
assert_contains "$OUT" "database schema: 1" "--schema-status shows the database schema"
assert_contains "$OUT" "schema=6    can run on this database" "newer releases can run on it (they migrate)"
echo 6 > "$FAKE_STATE/db_schema"
run_capture "$OUT" "$INSTALL" --schema-status
assert_contains "$OUT" "CANNOT run on this database" "releases older than the database cannot"
echo 1 > "$FAKE_STATE/db_schema"

t_begin "verification"
new_env verify
mkdir -p "$BASE/releases"
X="$(TAMPER=tarball make_artifact 10)"
run_capture "$OUT" "$INSTALL" "$X"
assert_eq 1 "$RC" "tarball checksum mismatch refused"
assert_contains "$OUT" "checksum mismatch" "explains checksum mismatch"
X="$(TAMPER=binary make_artifact 11)"
run_capture "$OUT" "$INSTALL" "$X"
assert_eq 1 "$RC" "file changed after SHA256SUMS refused"
assert_contains "$OUT" "SHA256SUMS do not match" "explains the file checksum failure"
X="$(TAMPER=extra make_artifact 12)"
run_capture "$OUT" "$INSTALL" "$X"
assert_eq 1 "$RC" "unlisted extra file refused"
assert_contains "$OUT" "not listed" "explains the unlisted file"
X="$(make_artifact 13 true)"
run_capture "$OUT" "$INSTALL" "$X"
assert_eq 1 "$RC" "dirty build refused"
assert_contains "$OUT" "dirty" "explains dirty"
X="$(REPORT_COMMIT=deadbeef0000 make_artifact 14)"
run_capture "$OUT" "$INSTALL" "$X"
assert_eq 1 "$RC" "binary reporting another commit refused"
assert_contains "$OUT" "not commit" "explains the commit mismatch"
X="$(make_artifact 15)"
rm "$X.sha256"
run_capture "$OUT" "$INSTALL" "$X"
assert_eq 1 "$RC" "missing checksum file refused"
mkdir -p "$ARTS/evil/simmer-aaaa" "$ARTS/evil/other"; echo x > "$ARTS/evil/other/f"
tar -C "$ARTS/evil" -czf "$ARTS/evil.tar.gz" simmer-aaaa other
(cd "$ARTS" && sha256sum evil.tar.gz > evil.tar.gz.sha256)
run_capture "$OUT" "$INSTALL" "$ARTS/evil.tar.gz"
assert_eq 1 "$RC" "entries outside the release directory refused"
assert_contains "$OUT" "outside" "explains the stray entry"
assert_false "nothing became current" test -e "$BASE/current"
assert_eq "" "$(ls "$BASE/releases")" "no release directories left behind"
X="$(make_artifact 16)"
run_capture "$OUT" "$INSTALL" "$X"
assert_eq 0 "$RC" "fresh install with no previous release works"
assert_false "no previous pointer on a fresh install" test -e "$BASE/previous"
X="$(make_artifact 17)"
touch "$FAKE_STATE/unhealthy-$(id_of 17)"
run_capture "$OUT" "$INSTALL" --no-restart "$X"
assert_eq 0 "$RC" "--no-restart installs without switching"
assert_eq "$(id_of 16)" "$(cur)" "current unchanged with --no-restart"
assert_true "release directory present" test -d "$BASE/releases/$(id_of 17)"

t_begin "release from before the rename to Simmer"
# what migrate-from-recipe-server.sh leaves: current -> a release installed under the old name
new_env rename
export KEEP=5
OLD_ID=0123456789ab
mkdir -p "$BASE/releases/$OLD_ID/bin" "$BASE/releases/$OLD_ID/deploy"
printf '#!/bin/sh\necho "recipe-server 0.1.0"\n' > "$BASE/releases/$OLD_ID/bin/recipe-server"
chmod +x "$BASE/releases/$OLD_ID/bin/recipe-server"
echo "# old unit" > "$BASE/releases/$OLD_ID/deploy/recipe-server.service"
printf 'format=1\nname=recipe-server\nrelease=%s\ncommit=%s\nschema=1\n' "$OLD_ID" "$(commit_of old)" > "$BASE/releases/$OLD_ID/MANIFEST"
ln -s "releases/$OLD_ID" "$BASE/current"
echo 1 > "$FAKE_STATE/db_schema"
R="$(make_artifact 31)"
touch "$FAKE_STATE/unhealthy-$(id_of 31)"
run_capture "$OUT" "$INSTALL" "$R"
assert_eq 3 "$RC" "a failed first Simmer release exits 3"
assert_eq "$(id_of 31)" "$(cur)" "and is left in place: no switch back to the old-name release"
assert_contains "$OUT" "NOT switching back to $OLD_ID" "says it is not switching back"
assert_contains "$OUT" "Moving an installation from the old name" "points at the manual procedure"
assert_false "no dangling /usr/local/bin/simmer" test -L "$PREFIX/usr/local/bin/simmer" -a ! -e "$PREFIX/usr/local/bin/simmer"
rm -f "$FAKE_STATE/unhealthy-$(id_of 31)"
ln -sfn "releases/$OLD_ID" "$BASE/current"
run_capture "$OUT" "$INSTALL" "$R"
assert_eq 0 "$RC" "the Simmer release installs over the old-name release"
assert_eq "$OLD_ID" "$(prev)" "previous records the old-name release"
assert_contains "$PREFIX/etc/systemd/system/simmer.service" "# release $(id_of 31)" "simmer.service is installed"
: > "$FAKE_STATE/systemctl.log"
run_capture "$OUT" "$ROLLBACK"
assert_eq 1 "$RC" "rollback to the old-name release is refused"
assert_contains "$OUT" "Moving an installation from the old name" "with a pointer to the manual procedure"
assert_eq "$(id_of 31)" "$(cur)" "current unchanged"
assert_not_contains "$FAKE_STATE/systemctl.log" "restart" "the service is not restarted"
run_capture "$OUT" "$ROLLBACK" --force "$OLD_ID"
assert_eq 1 "$RC" "--force does not override it"

t_begin "pruning"
new_env prune
export KEEP=2
for n in 21 22 23 24 25; do
  run_capture "$OUT" "$INSTALL" "$(make_artifact $n)"
  touch -d "@$((1700000000 + n))" "$BASE/releases/$(id_of $n)"  # deterministic ordering
done
assert_eq "$(id_of 25)" "$(cur)" "current is the newest"
assert_eq "$(id_of 24)" "$(prev)" "previous is the one before"
assert_eq 2 "$(find "$BASE/releases" -mindepth 1 -maxdepth 1 -type d | wc -l)" "only KEEP=2 releases kept"
run_capture "$OUT" "$ROLLBACK" "$(id_of 24)"
export KEEP=1
run_capture "$OUT" "$INSTALL" "$(make_artifact 26)"
assert_eq "$(id_of 24)" "$(prev)" "previous -> 24 (current before the install)"
assert_true "previous release is never pruned" test -d "$BASE/releases/$(id_of 24)"
assert_true "current release is never pruned" test -d "$BASE/releases/$(id_of 26)"

t_summary
