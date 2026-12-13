# shellcheck shell=bash
# Shared code for install-release.sh and rollback.sh. Sourced, not executed.
#
# Layout managed here (production values; every path and command can be overridden from the
# environment, which is how scripts/tests/ run all of this in a temp directory with fakes):
#
#   /opt/simmer/releases/<id>/       one directory per release (bin/, deploy/, scripts/, MANIFEST)
#   /opt/simmer/current  -> releases/<id>   the release systemd runs
#   /opt/simmer/previous -> releases/<id>   the release that ran before it (rollback target)
#   /usr/local/bin/simmer           -> /opt/simmer/current/bin/simmer
#   /usr/local/bin/simmer-mcp-stdio -> /opt/simmer/current/deploy/simmer-mcp-stdio
#   /usr/local/bin/simmer-admin     -> the same wrapper: runs a one-off command with the service's settings
#   /usr/local/sbin/simmer-{install-release,rollback,rebuild-index}
#                                          -> releases/<id>/scripts/<name>.sh of the current release,
#                                             or of the newest installed release that has the script
#                                             (an adopted legacy release has no scripts/)
#   /etc/systemd/system/simmer.service      copied from the active release's deploy/
#
# These scripts never build, never run git and never need the source tree.

PREFIX="${PREFIX:-}"
BASE="${BASE:-$PREFIX/opt/simmer}"
RELEASES="${RELEASES:-$BASE/releases}"
BIN_DIR="${BIN_DIR:-$PREFIX/usr/local/bin}"
SBIN_DIR="${SBIN_DIR:-$PREFIX/usr/local/sbin}"
UNIT_DIR="${UNIT_DIR:-$PREFIX/etc/systemd/system}"
SERVICE="${SERVICE:-simmer}"
SYSTEMCTL="${SYSTEMCTL:-systemctl}"
JOURNALCTL="${JOURNALCTL:-journalctl}"
CURL="${CURL:-curl}"
SLEEP="${SLEEP:-sleep}"
HEALTH_URL="${HEALTH_URL:-http://127.0.0.1:8080/health}"
READY_URL="${READY_URL:-${HEALTH_URL%/health}/ready}"
# Readiness wait: up to HEALTH_TIMEOUT seconds in total while the process answers but is not
# ready yet (long enough for the first full reindex after a schema change, and for the startup
# fetch retries while Forgejo restarts); give up after DOWN_TIMEOUT seconds in which the process
# does not answer at all, and at once when systemd reports the unit failed.
HEALTH_TIMEOUT="${HEALTH_TIMEOUT:-600}"
DOWN_TIMEOUT="${DOWN_TIMEOUT:-60}"
HEALTH_INTERVAL="${HEALTH_INTERVAL:-2}"
KEEP="${KEEP:-5}"
# The service's environment file: DATABASE_URL is read from it (never printed) to check the
# database schema before switching back to an older release.
ENV_FILE="${ENV_FILE:-$PREFIX/etc/simmer/env}"
# Optional command that prints the database schema version (tests); default: ask Postgres.
DB_SCHEMA_CMD="${DB_SCHEMA_CMD:-}"
LIB_DIR="$(dirname "${BASH_SOURCE[0]}")"

log() { printf '%s %s\n' "[$(date -u +%H:%M:%S)]" "$*" >&2; }
die() { printf 'ERROR: %s\n' "$*" >&2; exit 1; }
banner() {
  printf '\n!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!\n' >&2
  printf '!! %s\n' "$@" >&2
  printf '!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!\n\n' >&2
}

require_root() {
  if [ "$(id -u)" != 0 ] && [ -z "${ALLOW_NON_ROOT:-}" ]; then
    die "run as root (ALLOW_NON_ROOT=1 is for tests with PREFIX set)"
  fi
}

check_layout() {
  [ -e "$BASE/.git" ] && die "$BASE is still a git checkout (old layout). Move it aside first: see docs/OPERATIONS.md, 'First-time migration'."
  mkdir -p "$RELEASES"
}

take_lock() {
  mkdir -p "$BASE"
  if command -v flock >/dev/null 2>&1; then
    exec 9>"$BASE/.lock"
    flock -n 9 || die "another install/rollback is running (lock $BASE/.lock)"
  fi
}

# manifest_get FILE KEY -> value (never sources the file)
manifest_get() { sed -n "s/^$2=//p" "$1" | head -n 1; }

is_sha() { [[ "$1" =~ ^[0-9a-f]{40}$ ]]; }

# link_target NAME -> release id the symlink $BASE/NAME points at, or empty
link_target() {
  local l="$BASE/$1"
  [ -L "$l" ] || return 0
  basename "$(readlink "$l")"
}

# atomic_link TARGET LINKPATH: replace LINKPATH by a symlink to TARGET in one rename
atomic_link() {
  local target="$1" link="$2" tmp
  mkdir -p "$(dirname "$link")"
  tmp="$(dirname "$link")/.$(basename "$link").tmp.$$"
  ln -sfn "$target" "$tmp"
  mv -Tf "$tmp" "$link"
}

set_pointer() { atomic_link "releases/$2" "$BASE/$1"; }  # set_pointer current|previous ID

release_commit() {  # expected commit for health checks, empty when unknown
  local m="$RELEASES/$1/MANIFEST" c
  [ -f "$m" ] || return 0
  c="$(manifest_get "$m" commit)"
  is_sha "$c" && echo "$c"
  return 0
}

# from_before_rename ID: is release ID one installed under the old name "recipe-server"? Such a
# release has bin/recipe-server and a recipe-server.service, so the entry points and the unit
# these scripts manage cannot start it. Going back to one is a manual procedure:
# docs/OPERATIONS.md, "Moving an installation from the old name".
from_before_rename() {
  [ ! -e "$RELEASES/$1/bin/$SERVICE" ] && [ -e "$RELEASES/$1/bin/recipe-server" ]
}
BEFORE_RENAME_HELP='it was installed under the old name "recipe-server" and these scripts cannot start it. Going back to it is a manual procedure: docs/OPERATIONS.md, "Moving an installation from the old name"'

# releases_newest_first: installed release ids, most recently activated first
releases_newest_first() {
  local d
  # shellcheck disable=SC2045  # release ids are [A-Za-z0-9._-]; ls sorts by time
  for d in $(ls -1td "$RELEASES"/*/ 2>/dev/null); do basename "$d"; done
}

# helper_script NAME -> absolute path of scripts/NAME.sh in the current release if it has one,
# else in the newest installed release that has it; empty when none has it. Any release's helper
# scripts work with any other release's binary (they take --binary and read this layout).
helper_script() {
  local name="$1" id
  for id in $(link_target current) $(releases_newest_first); do
    if [ -f "$RELEASES/$id/scripts/$name.sh" ]; then
      printf '%s\n' "$RELEASES/$id/scripts/$name.sh"
      return 0
    fi
  done
}

# link_helpers: point /usr/local/sbin/simmer-<name> at `helper_script <name>`, so the
# links never dangle (e.g. after a rollback to an adopted legacy release, or after pruning).
link_helpers() {
  local s path
  for s in install-release rollback rebuild-index; do
    path="$(helper_script "$s")"
    if [ -n "$path" ]; then
      atomic_link "$path" "$SBIN_DIR/simmer-$s"
    fi
  done
}

# Point the stable entry points at `current` (idempotent) and install the release's unit file.
install_entry_points() {
  local id="$1" rel="$RELEASES/$1" unit_src
  atomic_link "$BASE/current/bin/simmer" "$BIN_DIR/simmer"
  if [ -f "$rel/deploy/simmer-mcp-stdio" ]; then
    atomic_link "$BASE/current/deploy/simmer-mcp-stdio" "$BIN_DIR/simmer-mcp-stdio"
    # the same wrapper under the name people use for one-off commands (set-admin-password, ...)
    atomic_link "$BASE/current/deploy/simmer-mcp-stdio" "$BIN_DIR/simmer-admin"
  fi
  link_helpers
  unit_src="$rel/deploy/$SERVICE.service"
  if [ -f "$unit_src" ]; then
    mkdir -p "$UNIT_DIR"
    if ! cmp -s "$unit_src" "$UNIT_DIR/$SERVICE.service"; then
      log "installing $SERVICE.service from release $id"
      install -m 0644 "$unit_src" "$UNIT_DIR/$SERVICE.service"
    fi
  fi
  "$SYSTEMCTL" daemon-reload
}

# probe URL: one GET; sets P_CODE (HTTP status, 000 when nothing answered) and P_BODY.
probe() {
  local out
  if out="$("$CURL" -sS --max-time 5 -w '\n%{http_code}' "$1" 2>/dev/null)"; then
    P_CODE="${out##*$'\n'}"
    P_BODY="${out%$'\n'*}"
  else
    P_CODE=000
    P_BODY="(no response)"
  fi
}

# healthy_once EXPECTED_COMMIT: one check. Healthy means
#   * READY_URL (GET /ready) answers 200 with "ready":true -- the process is up AND its database,
#     clone and index are usable (a release that cannot reach Postgres answers 503 there while
#     its /health still says ok), and
#   * the running build is the expected commit: from the /ready body ("commit"), or, when /ready
#     carries none, from HEALTH_URL (/health: 200, "status":"ok" and "commit").
# A release from before /ready existed answers 404 there; for it (a rollback target) /health
# alone decides, as before. Sets LAST (what was seen) for the log, READY_CODE and READY_BODY.
healthy_once() {
  local expected="$1" legacy=0
  probe "$READY_URL"
  READY_CODE="$P_CODE"
  READY_BODY="$P_BODY"
  LAST="ready: $P_CODE $P_BODY"
  case "$P_CODE" in
    200) [[ "$P_BODY" == *'"ready":true'* ]] || return 1 ;;
    404) legacy=1 ;;
    *) return 1 ;;
  esac
  if [ "$legacy" = 0 ] && [[ "$P_BODY" == *'"commit":"'* ]]; then
    [ -z "$expected" ] || [[ "$P_BODY" == *"\"commit\":\"$expected\""* ]]
    return
  fi
  probe "$HEALTH_URL"
  LAST="$LAST; health: $P_CODE $P_BODY"
  [ "$P_CODE" = 200 ] && [[ "$P_BODY" == *'"status":"ok"'* ]] || return 1
  [ -z "$expected" ] || [[ "$P_BODY" == *"\"commit\":\"$expected\""* ]]
}

# progress_of BODY -> one line describing a /ready answer that is not ready (yet)
progress_of() {
  local b="$1" st su err
  st="$(sed -n 's/.*"status":"\([^"]*\)".*/\1/p' <<<"$b" | head -n 1)"
  su="$(sed -n 's/.*"startup":{"state":"\([^"]*\)".*/\1/p' <<<"$b" | head -n 1)"
  err="$(sed -n 's/.*"remote":{[^}]*"error":"\([^"]*\)".*/\1/p' <<<"$b" | head -n 1)"
  printf 'status=%s%s%s' "${st:-unknown}" "${su:+ startup=$su}" "${err:+ remote_error=$err}"
}

# wait_healthy EXPECTED_COMMIT: poll healthy_once until it passes. While the process answers but
# is not ready yet (still indexing, or retrying an unreachable Forgejo), keep waiting up to
# HEALTH_TIMEOUT seconds and log every change of its progress. Give up early when the process
# does not answer for more than DOWN_TIMEOUT seconds, and at once when systemd reports the unit
# failed. Sets WAIT_RESULT: ready | not_ready (up, timed out) | down (not answering) | failed.
wait_healthy() {
  local expected="$1" waited=0 down=0 seen="" now state
  LAST=""
  WAIT_RESULT=""
  log "waiting up to ${HEALTH_TIMEOUT}s for $READY_URL to be ready${expected:+ and report commit $expected}"
  while :; do
    if healthy_once "$expected"; then
      log "healthy: $LAST"
      if [[ "$READY_BODY" == *'"degraded":true'* ]]; then
        log "NOTE: ready but DEGRADED ($(progress_of "$READY_BODY")): it serves the last fetched recipes; saving fails until Forgejo is reachable again (it keeps retrying)."
      fi
      WAIT_RESULT=ready
      return 0
    fi
    if [ "$READY_CODE" = 000 ]; then
      state="$("$SYSTEMCTL" is-active "$SERVICE" 2>/dev/null || true)"
      if [ "$state" = failed ]; then
        log "the service process failed (systemctl is-active: failed); last response: $LAST"
        WAIT_RESULT=failed
        return 1
      fi
      down=$((down + HEALTH_INTERVAL))
      if [ "$down" -gt "$DOWN_TIMEOUT" ]; then
        log "the service has not answered for ${down}s (DOWN_TIMEOUT=${DOWN_TIMEOUT}s, systemctl: ${state:-unknown}); giving up"
        WAIT_RESULT=down
        return 1
      fi
    else
      down=0
      now="$(progress_of "$READY_BODY")"
      if [ "$now" != "$seen" ]; then
        log "process is up, not ready yet after ${waited}s: $now"
        seen="$now"
      fi
    fi
    if [ "$waited" -ge "$HEALTH_TIMEOUT" ]; then
      log "not healthy after ${waited}s (HEALTH_TIMEOUT=${HEALTH_TIMEOUT}s); last response: $LAST"
      if [ "$READY_CODE" = 000 ]; then WAIT_RESULT=down; else WAIT_RESULT=not_ready; fi
      return 1
    fi
    "$SLEEP" "$HEALTH_INTERVAL"
    waited=$((waited + HEALTH_INTERVAL))
  done
}

show_failure_context() {
  "$SYSTEMCTL" --no-pager --lines=0 status "$SERVICE" >&2 2>&1 || true
  "$JOURNALCTL" -u "$SERVICE" -n 40 --no-pager >&2 2>&1 || true
}

# start_release ID: make ID current, restart, verify. Does not touch `previous`.
start_release() {
  local id="$1" expected
  expected="$(release_commit "$id")"
  set_pointer current "$id"
  touch "$RELEASES/$id"
  install_entry_points "$id"
  log "restarting $SERVICE on release $id"
  "$SYSTEMCTL" reset-failed "$SERVICE" >/dev/null 2>&1 || true  # clear a start-limit hit
  "$SYSTEMCTL" restart "$SERVICE" || log "systemctl restart returned an error"
  wait_healthy "$expected"
}

# migrations_added OLD NEW -> names of migration files NEW has and OLD does not
migrations_added() {
  local old="$RELEASES/$1/migrations" new="$RELEASES/$2/migrations" f
  [ -d "$new" ] || return 0
  for f in "$new"/*.sql; do
    [ -e "$f" ] || continue
    [ -e "$old/$(basename "$f")" ] || basename "$f"
  done
}

# release_schema ID -> the highest database migration release ID knows: `schema=` in its
# MANIFEST (written by build-release.sh), else the highest number among its migrations/*.sql;
# empty when unknown (an adopted legacy release without --legacy-source).
release_schema() {
  local rel="$RELEASES/$1" v f n max=""
  if [ -f "$rel/MANIFEST" ]; then
    v="$(manifest_get "$rel/MANIFEST" schema)"
    if [[ "$v" =~ ^[0-9]+$ ]]; then echo "$v"; return 0; fi
  fi
  for f in "$rel"/migrations/*.sql; do
    [ -e "$f" ] || continue
    n="$(basename "$f")"
    n="${n%%_*}"
    [[ "$n" =~ ^[0-9]+$ ]] || continue
    n=$((10#$n))
    if [ -z "$max" ] || [ "$n" -gt "$max" ]; then max="$n"; fi
  done
  echo "$max"
}

# db_url_from_env_file -> DATABASE_URL from ENV_FILE (callers never print it)
db_url_from_env_file() {
  [ -r "$ENV_FILE" ] || return 1
  # shellcheck source=pg-lib.sh
  ( . "$LIB_DIR/pg-lib.sh"; read_env_file_var "$ENV_FILE" DATABASE_URL )
}

# db_name -> the database name from ENV_FILE, or "<database name>" when it cannot be read
db_name() {
  local url name=""
  if url="$(db_url_from_env_file)" && [ -n "$url" ]; then
    # shellcheck source=pg-lib.sh
    name="$( . "$LIB_DIR/pg-lib.sh"; pg_use_url "$url" >/dev/null 2>&1 && printf '%s' "$PG_DBNAME" )" || name=""
  fi
  printf '%s\n' "${name:-<database name>}"
}

# db_schema_version -> the highest migration applied to the service's database (0 for an empty
# database), or empty when it cannot be determined (no psql, env file not readable, database
# unreachable). The password reaches psql through PG* variables, never on a command line.
db_schema_version() {
  if [ -n "$DB_SCHEMA_CMD" ]; then
    bash -c "$DB_SCHEMA_CMD" 2>/dev/null | head -n 1
    return 0
  fi
  local url
  url="$(db_url_from_env_file)" || return 0
  [ -n "$url" ] || return 0
  (
    # shellcheck source=pg-lib.sh
    . "$LIB_DIR/pg-lib.sh"
    command -v "$PSQL" >/dev/null 2>&1 || exit 0
    pg_use_url "$url" >/dev/null 2>&1 || exit 0
    if [ "$(q -c "SELECT to_regclass('public._sqlx_migrations') IS NOT NULL" 2>/dev/null)" = t ]; then
      q -c 'SELECT COALESCE(max(version), 0) FROM _sqlx_migrations WHERE success' 2>/dev/null
    elif [ "$(q -c 'SELECT 1' 2>/dev/null)" = 1 ]; then
      echo 0
    fi
  ) | head -n 1
}

# can_run_on_db ID [NEWER_ID]: can release ID start against the database as it is now? (A
# binary refuses a database that has migrations it does not know.) Sets CAN_RUN (yes | no |
# unknown) and SCHEMA_NOTE. NEWER_ID is the release that ran last: when the database version
# cannot be read, ID is safe only if NEWER_ID knows no migration beyond ID's.
can_run_on_db() {
  local id="$1" newer="${2:-}" have want newer_schema=""
  want="$(release_schema "$id")"
  have="$(db_schema_version)"
  if [[ "$have" =~ ^[0-9]+$ ]] && [[ "$want" =~ ^[0-9]+$ ]]; then
    if [ "$have" -le "$want" ]; then
      CAN_RUN=yes
      SCHEMA_NOTE="the database is at schema $have and release $id knows migrations up to $want"
    else
      CAN_RUN=no
      SCHEMA_NOTE="the database is at schema $have, newer than release $id understands (up to $want)"
    fi
    return 0
  fi
  [ -n "$newer" ] && newer_schema="$(release_schema "$newer")"
  if [[ "$want" =~ ^[0-9]+$ ]] && [[ "$newer_schema" =~ ^[0-9]+$ ]] && [ "$newer_schema" -le "$want" ]; then
    CAN_RUN=yes
    SCHEMA_NOTE="the database schema could not be read, but release $newer knows no migration beyond release $id's ($want)"
    return 0
  fi
  CAN_RUN=unknown
  SCHEMA_NOTE="the database schema could not be read${have:+ (got '$have')} and release ${newer:-?} (schema ${newer_schema:-unknown}) may have migrated it beyond what release $id knows (${want:-unknown})"
}

# rebuild_command OLD_ID -> the command line that rebuilds the index for release OLD_ID, using
# a rebuild-index.sh that exists (an adopted legacy release has no scripts/)
rebuild_command() {
  local old="$1" script
  script="$(helper_script rebuild-index)"
  printf '%s --env-file %s --run-as recipes --confirm %s --binary %s\n' \
    "${script:-rebuild-index.sh}" "$ENV_FILE" "$(db_name)" "$RELEASES/$old/bin/simmer"
}

# db_rollback_help ID [LAST_COMMAND]: how to run release ID against a database migrated by a
# newer release; LAST_COMMAND starts it afterwards (default: systemctl start, for when ID is
# already current). Command lines are indented by exactly four spaces (scripts/tests run them).
db_rollback_help() {
  local id="$1" last="${2:-systemctl start $SERVICE}"
  cat >&2 <<EOF
Database note: each release runs its migrations when it starts, and an older binary refuses to
start against a database that has migrations it does not know. If that is why release $id is
unhealthy, rebuild the index with release $id's binary (Postgres is only an index), then start it:
    systemctl stop $SERVICE
    $(rebuild_command "$id")
    $last
Add --reimport-db-only-tags to the rebuild when release $id does not read recipe-taxonomy.json
(an adopted legacy release). The rebuild logs every web user out and empties the operation cache.
See OPERATIONS.md, "Rollback and the database".
EOF
}

# not_switching_back_help NEW OLD: NEW stays current because OLD cannot run on the database as
# it is now (or that cannot be determined). Command lines are indented by exactly four spaces.
not_switching_back_help() {
  local new="$1" old="$2" rb
  rb="$(helper_script rollback)"
  cat >&2 <<EOF
Release $new is still current and its process keeps running; it may still become ready on its
own (a long first reindex, or Forgejo coming back: it retries the fetch every few seconds).
1. See what it is doing ("status", "startup" and "checks" in the answer):
    curl -s $READY_URL
    journalctl -u $SERVICE -n 100 --no-pager
   "indexing", or a "remote" error, means: wait and look again. Once /ready answers "ready":true
   the service is fine; then record the rollback target for later:
    ln -sfn releases/$old $BASE/previous
2. If it fails for a reason you can fix (configuration, Postgres down), fix it, then:
    systemctl restart $SERVICE
3. To go back to $old instead: rebuild the index with $old's binary (Postgres is only an index;
   the rebuild logs every web user out), then switch:
    systemctl stop $SERVICE
    $(rebuild_command "$old")
    ${rb:-rollback.sh} $old
   Add --reimport-db-only-tags to the rebuild if $old does not read recipe-taxonomy.json (an
   adopted legacy release). See OPERATIONS.md, "Rollback and the database".
EOF
}

# switch_to NEW OLD: start NEW; on failure go back to OLD (if any), but only when OLD can run
# against the database as it is now. Returns 0 on success, 1 if NEW failed and OLD is running
# again, 3 if the service is left unhealthy (NEW failed and OLD cannot run on the database or
# failed too).
switch_to() {
  local new="$1" old="$2" added
  if [ -n "$old" ]; then
    added="$(migrations_added "$old" "$new")"
    if [ -n "$added" ]; then
      log "WARNING: release $new adds database migrations not in $old:"
      # shellcheck disable=SC2086
      printf '    %s\n' $added >&2
      log "WARNING: after this, $old can only run again after a database rebuild (rebuild-index.sh)."
    fi
  fi
  if start_release "$new"; then
    return 0
  fi
  show_failure_context
  if [ -z "$old" ]; then
    banner "Release $new did not become healthy ($WAIT_RESULT) and there is no previous release to return to." \
      "The service is NOT healthy. Investigate with: journalctl -u $SERVICE"
    return 3
  fi
  if from_before_rename "$old"; then
    banner "Release $new did not become healthy ($WAIT_RESULT). NOT switching back to $old:" \
      "$BEFORE_RENAME_HELP." \
      "current -> $new (left in place). The service is NOT healthy yet." \
      "Investigate with: journalctl -u $SERVICE -n 100 --no-pager"
    return 3
  fi
  can_run_on_db "$old" "$new"
  log "can release $old run on the database now? $CAN_RUN: $SCHEMA_NOTE"
  if [ "$CAN_RUN" != yes ]; then
    banner "Release $new did not become healthy ($WAIT_RESULT). NOT switching back to $old:" \
      "$SCHEMA_NOTE, so $old would refuse to start." \
      "current -> $new (left in place). The service is NOT healthy yet."
    not_switching_back_help "$new" "$old"
    return 3
  fi
  banner "Release $new did not become healthy ($WAIT_RESULT). Switching back to $old."
  if start_release "$old"; then
    banner "Release $new FAILED; $old is running again and healthy." \
      "current -> $old (unchanged 'previous' pointer)."
    return 1
  fi
  show_failure_context
  banner "Release $new FAILED and switching back to $old ALSO FAILED." \
    "The service is NOT healthy. current -> $old."
  db_rollback_help "$old"
  return 3
}

# prune: keep the KEEP most recently activated releases, plus current and previous; then make
# sure the helper links point at a release that is still installed.
prune_releases() {
  local cur prev n=0 id
  cur="$(link_target current)"
  prev="$(link_target previous)"
  for id in $(releases_newest_first); do
    n=$((n + 1))
    if [ "$id" = "$cur" ] || [ "$id" = "$prev" ] || [ "$n" -le "$KEEP" ]; then
      continue
    fi
    log "pruning old release $id"
    rm -rf -- "${RELEASES:?}/$id"
  done
  link_helpers
}

# schema_status: the database schema and what each installed release knows (read-only)
schema_status() {
  local have id cur prev mark want
  have="$(db_schema_version)"
  printf 'database schema: %s\n' "${have:-unknown (cannot read $ENV_FILE, no psql, or database unreachable)}"
  cur="$(link_target current)"
  prev="$(link_target previous)"
  for id in $(releases_newest_first); do
    mark="        "
    [ "$id" = "$prev" ] && mark="previous"
    [ "$id" = "$cur" ] && mark="current "
    want="$(release_schema "$id")"
    if [[ "$have" =~ ^[0-9]+$ ]] && [[ "$want" =~ ^[0-9]+$ ]]; then
      if [ "$have" -le "$want" ]; then
        printf '%s %-24s schema=%-4s can run on this database\n' "$mark" "$id" "$want"
      else
        printf '%s %-24s schema=%-4s CANNOT run on this database without a rebuild\n' "$mark" "$id" "$want"
      fi
    else
      printf '%s %-24s schema=%s\n' "$mark" "$id" "${want:-unknown}"
    fi
  done
}

list_releases() {
  local cur prev id mark m
  cur="$(link_target current)"
  prev="$(link_target previous)"
  for id in $(releases_newest_first); do
    mark="        "
    [ "$id" = "$prev" ] && mark="previous"
    [ "$id" = "$cur" ] && mark="current "
    m="$RELEASES/$id/MANIFEST"
    if [ -f "$m" ]; then
      printf '%s %-24s commit=%s built=%s schema=%s\n' "$mark" "$id" "$(manifest_get "$m" commit)" "$(manifest_get "$m" build_time)" "$(release_schema "$id")"
    else
      printf '%s %-24s (no manifest)\n' "$mark" "$id"
    fi
  done
}
