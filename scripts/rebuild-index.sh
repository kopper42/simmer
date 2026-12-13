#!/usr/bin/env bash
# Drop the recipe index database schema and rebuild it from the recipes repository.
#
# Postgres is a projection of the Git repository, so dropping it and re-running a binary's
# migrations and a full sync recreates it. This is also the database half of a rollback to an
# older release whose migrations are behind the database (docs/OPERATIONS.md, "Rollback and the
# database").
#
# What is LOST or RESET, because it is not in the repository:
#   - operational state kept only in Postgres:
#       session_epochs: recreated with a new random global epoch, so EVERY user is logged out
#                       (fail-closed: per-user revocations cannot come back),
#       operations:     the idempotency cache; emptied, refilled from the commit trailers in
#                       Git on the next lookup (replays within the replay window still work),
#       repo_state:     the index marker and sync state; rebuilt by the full sync,
#   - (KEPT, not lost: schema user_state, the local accounts and the shopping lists. Only schema
#     public is dropped; user_state does not depend on it and survives. The number of accounts,
#     shopping lists and their lines is compared before and after. Its backup is
#     `simmer export-user-state`, docs/OPERATIONS.md section 10.)
#   - tags and categories that have no recipes ("database-only" definitions). They are exported to
#     db-only-tags.csv first; --reimport-db-only-tags puts them back after the rebuild. A release
#     that reads recipe-taxonomy.json from the repository gets definitions listed there back from
#     the file; the legacy binary ignores that file, so for a rollback to legacy use
#     --reimport-db-only-tags.
#
# Usage (on the server, with the service stopped):
#   rebuild-index.sh --confirm DBNAME (--env-file /etc/simmer/env | --database-url URL)
#                    [--run-as recipes] [--binary PATH] [--export-dir DIR]
#                    [--reimport-db-only-tags] [--allow-root-git]
#
#   --confirm DBNAME   required; must equal the database name in the URL
#   --env-file FILE    read DATABASE_URL from a systemd EnvironmentFile (preferred: the URL never
#                      appears on a command line)
#   --run-as USER      run the binary as USER (the service user owns the clone; never root)
#   --binary PATH      the binary whose migrations to run (default /usr/local/bin/simmer).
#                      For a rollback, the OLDER release's binary.
#   --export-dir DIR   where to write the exports (default ./recipe-index-export-<UTC time>)
#
# The binary reads REPO_URL, REPO_DIR, REPO_BRANCH, GIT_SSH_KEY, ... from this script's
# environment like the service does; the defaults match production. HOME defaults to
# /var/lib/simmer with --run-as.
# Overridable commands: PSQL, RUNUSER, SYSTEMCTL. Refuses to run while $SERVICE is active.
set -euo pipefail
here="$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")"
# shellcheck source=lib/pg-lib.sh
. "$here/lib/pg-lib.sh"

RUNUSER="${RUNUSER:-runuser}"
SYSTEMCTL="${SYSTEMCTL:-systemctl}"
SERVICE="${SERVICE:-simmer}"

confirm="" url="" env_file="" run_as="" binary="/usr/local/bin/simmer" export_dir=""
reimport=0 allow_root_git=0
while [ $# -gt 0 ]; do
  case "$1" in
    --confirm) confirm="${2:?}"; shift ;;
    --database-url) url="${2:?}"; shift ;;
    --env-file) env_file="${2:?}"; shift ;;
    --run-as) run_as="${2:?}"; shift ;;
    --binary) binary="${2:?}"; shift ;;
    --export-dir) export_dir="${2:?}"; shift ;;
    --reimport-db-only-tags) reimport=1 ;;
    --allow-root-git) allow_root_git=1 ;;
    -h|--help) sed -n '2,42p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
die() { echo "rebuild-index: $*" >&2; exit 1; }
say() { echo "rebuild-index: $*" >&2; }

if [ -n "$env_file" ]; then
  [ -z "$url" ] || die "give --env-file or --database-url, not both"
  url="$(read_env_file_var "$env_file" DATABASE_URL)" || die "no DATABASE_URL in $env_file"
fi
[ -n "$url" ] || die "a database must be given explicitly (--env-file or --database-url)"
pg_use_url "$url"
[ -n "$confirm" ] || die "refusing to drop anything without --confirm $PG_DBNAME"
[ "$confirm" = "$PG_DBNAME" ] || die "--confirm '$confirm' does not match the database in the URL"
[ -x "$binary" ] || die "binary $binary not found or not executable"
if [ "$(id -u)" = 0 ] && [ -z "$run_as" ] && [ "$allow_root_git" != 1 ]; then
  die "running as root: pass --run-as <service user> so the clone is only operated as that user"
fi
if command -v "$SYSTEMCTL" >/dev/null 2>&1 && "$SYSTEMCTL" is-active --quiet "$SERVICE" 2>/dev/null; then
  die "$SERVICE is running; stop it first (systemctl stop $SERVICE)"
fi
case "$(q -c 'SELECT 1')" in 1) ;; *) die "cannot connect to database $PG_DBNAME" ;; esac

export_dir="${export_dir:-$PWD/recipe-index-export-$(date -u +%Y%m%dT%H%M%SZ)}"
[[ "$export_dir" != *"'"* ]] || die "export directory must not contain a quote"
umask 077
mkdir -p "$export_dir"
say "exporting the current index to $export_dir"
if table_exists tags && table_exists recipe_tags; then
  q -c "\\copy (SELECT t.kind, t.name FROM tags t WHERE NOT EXISTS (SELECT 1 FROM recipe_tags rt WHERE rt.tag_id = t.id) ORDER BY t.kind, lower(t.name)) TO '$export_dir/db-only-tags.csv' CSV HEADER"
  q -c "\\copy (SELECT t.kind, t.name, count(rt.tag_id) AS recipes FROM tags t LEFT JOIN recipe_tags rt ON rt.tag_id = t.id GROUP BY t.kind, t.name ORDER BY t.kind, lower(t.name)) TO '$export_dir/taxonomy-before.csv' CSV HEADER"
  n_db_only=$(($(wc -l < "$export_dir/db-only-tags.csv") - 1))
  say "database-only tags/categories (not in the repository): $n_db_only, saved in $export_dir/db-only-tags.csv"
else
  say "no tags tables found; nothing to export"
  n_db_only=0
fi
before=""
if table_exists recipes; then
  q -c "\\copy (SELECT id, path, blob_sha FROM recipes ORDER BY path) TO '$export_dir/recipes-before.csv' CSV HEADER"
  before="$(q -c 'SELECT count(*) FROM recipes')"
fi

# user_state (the local accounts, migration 0011; the shopping lists, migration 0017) is not part
# of the index and is not dropped; count what is in it so a loss would be noticed
accounts_table_exists() { [ "$(q -c "SELECT to_regclass('user_state.accounts') IS NOT NULL")" = t ]; }
accounts_before=""
if accounts_table_exists; then
  accounts_before="$(q -c 'SELECT count(*) FROM user_state.accounts')"
  say "accounts (schema user_state; kept, only schema public is dropped): $accounts_before"
fi
# the shopping lists (migration 0017) live in user_state too: lists and lines counted the same way
shopping_count() { q -c "SELECT (SELECT count(*) FROM user_state.shopping_list) || ' lists, ' || (SELECT count(*) FROM user_state.shopping_item) || ' lines'"; }
shopping_before=""
if [ "$(q -c "SELECT to_regclass('user_state.shopping_item') IS NOT NULL")" = t ]; then
  shopping_before="$(shopping_count)"
  say "shopping lists (schema user_state; kept): $shopping_before"
fi

say "dropping schema public of database $PG_DBNAME"
q -c 'DROP SCHEMA public CASCADE' -c 'CREATE SCHEMA public'

say "running migrations and a full index with $binary"
export DATABASE_URL="$url"
export RUST_LOG="${RUST_LOG:-warn}"
if [ -n "$run_as" ]; then
  export HOME="${HOME_FOR_SERVICE:-/var/lib/simmer}"
  # -m keeps this environment (DATABASE_URL stays off the command line)
  (cd "$HOME" && "$RUNUSER" -u "$run_as" -m -- "$binary" sync --full) > "$export_dir/sync-report.json"
else
  "$binary" sync --full > "$export_dir/sync-report.json"
fi
unset DATABASE_URL

if [ "$reimport" = 1 ] && [ "$n_db_only" -gt 0 ]; then
  say "re-creating $n_db_only database-only tags/categories from the export"
  q -c 'CREATE TEMP TABLE import_tags (kind text, name text)' \
    -c "\\copy import_tags FROM '$export_dir/db-only-tags.csv' CSV HEADER" \
    -c 'INSERT INTO tags (name, kind, declared) SELECT name, kind, true FROM import_tags ON CONFLICT (kind, lower(name)) DO NOTHING'
fi

after="$(q -c 'SELECT count(*) FROM recipes')"
if table_exists tags; then
  q -c "\\copy (SELECT t.kind, t.name, count(rt.tag_id) AS recipes FROM tags t LEFT JOIN recipe_tags rt ON rt.tag_id = t.id GROUP BY t.kind, t.name ORDER BY t.kind, lower(t.name)) TO '$export_dir/taxonomy-after.csv' CSV HEADER"
fi
say "recipes before: ${before:-n/a}, after: $after"
if [ -f "$export_dir/taxonomy-before.csv" ] && [ -f "$export_dir/taxonomy-after.csv" ]; then
  if ! diff -u "$export_dir/taxonomy-before.csv" "$export_dir/taxonomy-after.csv" > "$export_dir/taxonomy.diff"; then
    say "taxonomy differs from before the rebuild (see $export_dir/taxonomy.diff)"
  else
    say "taxonomy identical to before the rebuild"
  fi
fi
user_state_lost=0
if [ -n "$accounts_before" ]; then
  accounts_after="$(q -c 'SELECT count(*) FROM user_state.accounts' 2>/dev/null || echo missing)"
  if [ "$accounts_after" = "$accounts_before" ]; then
    say "accounts before: $accounts_before, after: $accounts_after (kept)"
  else
    say "ERROR: accounts before: $accounts_before, after: $accounts_after; restore them with: simmer import-user-state <your export-user-state backup>"
    user_state_lost=1
  fi
fi
if [ -n "$shopping_before" ]; then
  shopping_after="$(shopping_count 2>/dev/null || echo missing)"
  if [ "$shopping_after" = "$shopping_before" ]; then
    say "shopping lists before: $shopping_before, after: $shopping_after (kept)"
  else
    say "ERROR: shopping lists before: $shopping_before, after: $shopping_after; restore them with: simmer import-user-state <your export-user-state backup>"
    user_state_lost=1
  fi
fi
say "sync report: $export_dir/sync-report.json"
[ "$user_state_lost" = 0 ] || exit 1
say "done. Start the service again: systemctl start $SERVICE"
