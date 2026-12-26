# shellcheck shell=bash
# Postgres helpers for rebuild-index.sh and restore-drill.sh. Sourced, not executed.
#
# The database URL is turned into libpq PG* environment variables, so the password never
# appears on a command line (visible in `ps`) or in output. Supported form:
#   postgres[ql]://[user[:password]@][host][:port]/dbname[?host=..&port=..&sslmode=..&sslrootcert=..]

# shellcheck disable=SC2034  # PG_DBNAME is used by the scripts that source this file
PSQL="${PSQL:-psql}"

urldecode() { local s="${1//+/ }"; printf '%b' "${s//%/\\x}"; }

# pg_use_url URL: export PGHOST/PGPORT/PGUSER/PGPASSWORD/PGDATABASE/PGSSLMODE from URL and set
# PG_DBNAME. Exits on an unparseable URL (without printing it).
pg_use_url() {
  local url="$1" re='^postgres(ql)?://(([^:@/]*)(:([^@/]*))?@)?([^:/?]*)(:([0-9]+))?/([^?]+)(\?(.*))?$'
  if ! [[ "$url" =~ $re ]]; then
    echo "ERROR: database URL is not of the form postgres://user:password@host:port/dbname" >&2
    exit 2
  fi
  unset PGHOST PGPORT PGUSER PGPASSWORD PGDATABASE PGSSLMODE PGSSLROOTCERT
  local m3="${BASH_REMATCH[3]}" m5="${BASH_REMATCH[5]}" m6="${BASH_REMATCH[6]}" m8="${BASH_REMATCH[8]}"
  local m9="${BASH_REMATCH[9]}" query="${BASH_REMATCH[11]}" kv k v
  if [ -n "$m3" ]; then PGUSER="$(urldecode "$m3")"; export PGUSER; fi
  if [ -n "$m5" ]; then PGPASSWORD="$(urldecode "$m5")"; export PGPASSWORD; fi
  if [ -n "$m6" ]; then PGHOST="$(urldecode "$m6")"; export PGHOST; fi
  if [ -n "$m8" ]; then PGPORT="$m8"; export PGPORT; fi
  export PGDATABASE
  PGDATABASE="$(urldecode "$m9")"
  if [ -n "$query" ]; then
    IFS='&' read -r -a kvs <<<"$query"
    for kv in "${kvs[@]}"; do
      k="${kv%%=*}"; v="$(urldecode "${kv#*=}")"
      case "$k" in
        host) export PGHOST="$v" ;;
        port) export PGPORT="$v" ;;
        sslmode) export PGSSLMODE="$v" ;;
        sslrootcert) export PGSSLROOTCERT="$v" ;;
        user) export PGUSER="$v" ;;
        password) export PGPASSWORD="$v" ;;
      esac
    done
  fi
  PG_DBNAME="$PGDATABASE"
}

# q SQL...: run SQL, unaligned tab-separated output without headers
q() { PGOPTIONS="${PGOPTIONS:-} -c client_min_messages=warning" "$PSQL" -X -v ON_ERROR_STOP=1 -qAt -F $'\t' "$@"; }

table_exists() { [ "$(q -c "SELECT to_regclass('public.$1') IS NOT NULL")" = t ]; }

# read_env_file_var FILE NAME: value of NAME=... in a systemd EnvironmentFile (not sourced)
read_env_file_var() {
  local line
  line="$(grep -E "^[[:space:]]*(export[[:space:]]+)?$2=" "$1" | tail -n 1)" || return 1
  line="${line#*=}"
  line="${line%\"}"; line="${line#\"}"; line="${line%\'}"; line="${line#\'}"
  printf '%s' "$line"
}
