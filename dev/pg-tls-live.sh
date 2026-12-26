#!/usr/bin/env bash
# The check of encrypted connections to PostgreSQL (docs/OPERATIONS.md, "Encrypted connections
# to PostgreSQL"): makes a throwaway certificate authority and a server certificate, starts a
# throwaway PostgreSQL with ssl=on in an ordinary container on the dev network, runs
# tests/db_tls.rs against it, and removes the container and the certificates again.
#
# Usage: dev/pg-tls-live.sh            run from inside a checkout or a git worktree
#        KEEP=1 dev/pg-tls-live.sh     leave the container and the certificates afterwards
#
# The certificates go to target/pg-tls-live/ (the checkout's build directory, which dev/cargo.sh
# mounts into its container); tests/db_tls.rs finds them there, or in the directory named by
# SIMMER_PG_TLS_TEST. Without either the TLS part of that test says "skipped". The server is
# reached as simmer-pg-tls-live (the name in its certificate) and as simmer-pg-tls-other (a
# second name of the same container that the certificate does not carry), on the network of
# dev/pg.sh (DEV_NETWORK, default recipe-dev). The dev Postgres of dev/pg.sh is used too, for the
# part about a server without TLS: start it first (dev/pg.sh up; dev/pg.sh createdb $DEV_DB).
set -euo pipefail

docker=${DOCKER:-docker}
net=${DEV_NETWORK:-recipe-dev}
image=${DEV_PG_IMAGE:-postgres:16-alpine}
name=simmer-pg-tls-live
here=$(cd "$(dirname "$0")" && pwd)
top=$(git rev-parse --show-toplevel)

# dev/cargo.sh makes target/ a link to the checkout's build directory; make sure it exists first.
"$here/cargo.sh" --version >/dev/null
dir="$top/target/pg-tls-live"

cleanup() {
  if [ "${KEEP:-0}" != 1 ]; then
    "$docker" rm -f "$name" >/dev/null 2>&1 || true
    rm -rf "$dir"
  fi
}
trap cleanup EXIT

"$docker" rm -f "$name" >/dev/null 2>&1 || true
rm -rf "$dir"
mkdir -p "$dir"

# A certificate authority for the server, a second one that signed nothing here (the "wrong CA"),
# and the server's certificate for the name simmer-pg-tls-live only.
gen_ca() {
  openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=$2" \
    -keyout "$dir/$1.key" -out "$dir/$1.crt" 2>/dev/null
}
gen_ca ca "Simmer TLS check CA"
gen_ca other-ca "Simmer TLS check other CA"
openssl req -newkey rsa:2048 -nodes -subj "/CN=$name" \
  -keyout "$dir/server.key" -out "$dir/server.csr" 2>/dev/null
printf 'subjectAltName=DNS:%s\n' "$name" > "$dir/server.ext"
openssl x509 -req -in "$dir/server.csr" -CA "$dir/ca.crt" -CAkey "$dir/ca.key" -CAcreateserial \
  -days 2 -extfile "$dir/server.ext" -out "$dir/server.crt" 2>/dev/null
chmod 0644 "$dir"/*.crt "$dir"/*.key

"$docker" network inspect "$net" >/dev/null 2>&1 || "$docker" network create "$net" >/dev/null
# PostgreSQL wants its key owned by its own user and not readable by others, so the files are
# copied into the container's own disk before the server starts. Plain connections stay allowed
# (the image's pg_hba.conf takes both), so sslmode=disable can be checked against it as well.
"$docker" run -d --name "$name" --network "$net" --network-alias simmer-pg-tls-other \
  --tmpfs /var/lib/postgresql/data -v "$dir:/certs:ro" \
  -e POSTGRES_USER=recipes -e POSTGRES_PASSWORD=tls-check-password -e POSTGRES_DB=tls_check \
  --entrypoint sh "$image" -c '
set -e
install -d -o postgres -g postgres -m 0700 /tls
install -o postgres -g postgres -m 0600 /certs/server.key /tls/server.key
install -o postgres -g postgres -m 0644 /certs/server.crt /tls/server.crt
exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/tls/server.crt -c ssl_key_file=/tls/server.key
' >/dev/null

echo "waiting for the TLS PostgreSQL..."
ready=0
for _ in $(seq 1 60); do
  # pg_isready answers during the image's first-start initialisation too; ask for a real query
  if "$docker" exec "$name" psql -U recipes -d tls_check -qAtc 'show ssl' 2>/dev/null | grep -qx on; then ready=1; break; fi
  sleep 1
done
[ "$ready" = 1 ] || { echo "the TLS PostgreSQL did not start" >&2; "$docker" logs "$name" >&2; exit 1; }
# the image restarts the server once after initialising; wait for the final one
sleep 2
"$docker" exec "$name" psql -U recipes -d tls_check -qAtc 'show ssl' | grep -qx on

printf '%s\n' "$name" > "$dir/host"
printf '%s\n' simmer-pg-tls-other > "$dir/other-host"
"$here/cargo.sh" test --test db_tls -- --nocapture --test-threads=1
