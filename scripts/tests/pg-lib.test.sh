#!/usr/bin/env bash
# Unit tests of scripts/lib/pg-lib.sh (URL parsing, env-file reading) and of the argument checks
# of rebuild-index.sh and restore-drill.sh that run before any database access.
set -euo pipefail
. "$(dirname "$0")/testlib.sh"
. "$SCRIPTS/lib/pg-lib.sh"

t_begin "pg_use_url"
pg_use_url 'postgres://recipes:s%40cr%3At@db.example:5433/recipes_dev?sslmode=require'
assert_eq recipes "$PGUSER" "user"
assert_eq 's@cr:t' "$PGPASSWORD" "percent-decoded password"
assert_eq db.example "$PGHOST" "host"
assert_eq 5433 "$PGPORT" "port"
assert_eq recipes_dev "$PG_DBNAME" "database"
assert_eq require "$PGSSLMODE" "sslmode"
assert_eq "" "${PGSSLROOTCERT:-}" "no authority file unless the address names one"
pg_use_url 'postgres://u@db.example/d?sslmode=verify-full&sslrootcert=%2Fetc%2Fsimmer%2Fca.crt'
assert_eq /etc/simmer/ca.crt "$PGSSLROOTCERT" "sslrootcert, percent-decoded"
pg_use_url 'postgres://u@db.example/d'
assert_eq "" "${PGSSLROOTCERT:-}" "the authority file of an earlier address is forgotten"
pg_use_url 'postgresql:///recipes?host=/run/postgresql'
assert_eq /run/postgresql "$PGHOST" "socket host from query"
assert_eq "" "${PGUSER:-}" "no user"
assert_eq recipes "$PG_DBNAME" "database with socket"
out="$( (pg_use_url 'mysql://u:hunter2@h/db') 2>&1 || true)"
assert_contains "$out" "not of the form" "rejects other schemes"
assert_not_contains "$out" "hunter2" "never prints the URL"

t_begin "read_env_file_var"
f="$TMP_ROOT/env"
printf 'MCP_TOKEN=x\nDATABASE_URL="postgres://a:b@c/d"\n' > "$f"
assert_eq "postgres://a:b@c/d" "$(read_env_file_var "$f" DATABASE_URL)" "quoted value"
assert_false "missing variable" read_env_file_var "$f" NOPE

t_begin "rebuild-index arguments"
OUT="$TMP_ROOT/out"
bin="$TMP_ROOT/fakebin"; printf '#!/bin/sh\nexit 0\n' > "$bin"; chmod +x "$bin"
run_capture "$OUT" env SYSTEMCTL=false "$SCRIPTS/rebuild-index.sh" --binary "$bin"
assert_eq 1 "$RC" "refuses without a database"
run_capture "$OUT" env SYSTEMCTL=false "$SCRIPTS/rebuild-index.sh" --binary "$bin" --database-url postgres://u:pw@h/proddb
assert_eq 1 "$RC" "refuses without --confirm"
assert_contains "$OUT" "--confirm proddb" "tells which name to confirm"
assert_not_contains "$OUT" "pw@" "does not print the URL"
run_capture "$OUT" env SYSTEMCTL=false "$SCRIPTS/rebuild-index.sh" --binary "$bin" --database-url postgres://u:pw@h/proddb --confirm other
assert_eq 1 "$RC" "refuses a mismatched --confirm"
fake_active="$TMP_ROOT/systemctl-active"; printf '#!/bin/sh\nexit 0\n' > "$fake_active"; chmod +x "$fake_active"
run_capture "$OUT" env SYSTEMCTL="$fake_active" "$SCRIPTS/rebuild-index.sh" --binary "$bin" --database-url postgres://u:pw@h/proddb --confirm proddb
assert_eq 1 "$RC" "refuses while the service is active"
assert_contains "$OUT" "stop it first" "says to stop the service"

t_begin "restore-drill arguments"
run_capture "$OUT" "$SCRIPTS/restore-drill.sh" --repo-url file:///x --database-url postgres://u:pw@h/recipes --confirm-disposable recipes --binary "$bin"
assert_eq 2 "$RC" "refuses the production database name"
assert_contains "$OUT" "protected" "explains the protection"
run_capture "$OUT" "$SCRIPTS/restore-drill.sh" --repo-url file:///x --database-url postgres://u:pw@h/drill --binary "$bin"
assert_eq 2 "$RC" "refuses without --confirm-disposable"

t_summary
