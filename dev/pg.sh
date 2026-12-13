#!/usr/bin/env bash
# Throwaway Postgres for development and tests. Data lives in a tmpfs: `down` (or a reboot of the
# docker host) discards everything. Never point this at anything real.
#
# Usage: dev/pg.sh up                 start network + Postgres (idempotent)
#        dev/pg.sh createdb NAME      create database NAME (idempotent)
#        dev/pg.sh dropdb NAME        drop database NAME
#        dev/pg.sh psql [NAME]        interactive psql
#        dev/pg.sh down               stop and remove the container (and its data)
#
# Environment: DEV_NETWORK, DEV_PG_HOST, DEV_PG_USER, DEV_PG_PASSWORD (see dev/cargo.sh),
#              DEV_PG_IMAGE (default postgres:16-alpine), DOCKER (default docker).
set -euo pipefail
net="${DEV_NETWORK:-recipe-dev}"
pg="${DEV_PG_HOST:-recipe-dev-pg}"
user="${DEV_PG_USER:-recipes}"
pass="${DEV_PG_PASSWORD:-recipes}"
image="${DEV_PG_IMAGE:-postgres:16-alpine}"
docker="${DOCKER:-docker}"

valid_name() { [[ "$1" =~ ^[a-z_][a-z0-9_]*$ ]] || { echo "invalid database name: $1" >&2; exit 2; }; }
psql_in() { "$docker" exec -i "$pg" psql -v ON_ERROR_STOP=1 -U "$user" -d postgres -qAt "$@"; }

case "${1:-}" in
  up)
    "$docker" network inspect "$net" >/dev/null 2>&1 || "$docker" network create "$net" >/dev/null
    if ! "$docker" container inspect "$pg" >/dev/null 2>&1; then
      "$docker" run -d --name "$pg" --network "$net" --tmpfs /var/lib/postgresql/data \
        -e POSTGRES_USER="$user" -e POSTGRES_PASSWORD="$pass" -e POSTGRES_DB=recipes_dev "$image" >/dev/null
    else
      "$docker" start "$pg" >/dev/null
    fi
    for _ in $(seq 1 60); do
      "$docker" exec "$pg" pg_isready -U "$user" -q 2>/dev/null && { echo "dev Postgres ready: $pg on network $net"; exit 0; }
      sleep 1
    done
    echo "dev Postgres did not become ready" >&2; exit 1 ;;
  createdb)
    valid_name "${2:?database name}"
    if [ "$(psql_in -c "SELECT 1 FROM pg_database WHERE datname = '$2'")" != 1 ]; then
      psql_in -c "CREATE DATABASE \"$2\""
    fi
    echo "database $2 exists" ;;
  dropdb)
    valid_name "${2:?database name}"
    psql_in -c "DROP DATABASE IF EXISTS \"$2\" WITH (FORCE)" ;;
  psql)
    exec "$docker" exec -it "$pg" psql -U "$user" -d "${2:-recipes_dev}" ;;
  down)
    "$docker" rm -f "$pg" >/dev/null 2>&1 || true
    echo "removed $pg" ;;
  *)
    sed -n '2,12p' "$0"; exit 2 ;;
esac
