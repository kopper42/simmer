#!/usr/bin/env bash
# The real-server check of the CalDAV shopping list destination (docs/SHOPPING_DESTINATIONS.md,
# "Checking against a real server"): starts a throwaway Radicale in a container on the dev
# network, runs the ignored test `live_caldav_server` of tests/shopping_caldav.rs against it, and
# removes the container again. Never point it at a real household server.
#
# Usage: dev/caldav-live.sh            run from inside a checkout or a git worktree
#        KEEP=1 dev/caldav-live.sh     leave the container running afterwards (port 52320 on
#                                      127.0.0.1, user simmer, password live-check-password)
#
# Needs docker and network access for `pip install radicale` each time (the image is
# python:3-slim). The test reaches the server as http://simmer-caldav-live:5232/ on the network
# of dev/pg.sh (DEV_NETWORK, default recipe-dev); those are the test's defaults, so nothing
# else has to be passed.
set -euo pipefail

docker=${DOCKER:-docker}
net=${DEV_NETWORK:-recipe-dev}
name=simmer-caldav-live
here=$(cd "$(dirname "$0")" && pwd)

"$docker" rm -f "$name" >/dev/null 2>&1 || true
"$docker" network inspect "$net" >/dev/null 2>&1 || "$docker" network create "$net" >/dev/null

"$docker" run -d --name "$name" --network "$net" -p 127.0.0.1:52320:5232 python:3-slim sh -c '
set -e
pip install -q --root-user-action=ignore radicale
mkdir -p /srv/radicale
printf "simmer:live-check-password\n" > /srv/radicale/users
cat > /srv/radicale/config <<EOF
[server]
hosts = 0.0.0.0:5232
[auth]
type = htpasswd
htpasswd_filename = /srv/radicale/users
htpasswd_encryption = plain
[rights]
type = owner_only
[storage]
filesystem_folder = /srv/radicale/collections
EOF
exec python -m radicale --config /srv/radicale/config
' >/dev/null

cleanup() {
  if [ "${KEEP:-0}" != 1 ]; then
    "$docker" rm -f "$name" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

echo "waiting for Radicale..."
for _ in $(seq 1 120); do
  if curl -fsS -o /dev/null -u simmer:live-check-password http://127.0.0.1:52320/.web/ 2>/dev/null; then
    break
  fi
  sleep 1
done
"$docker" exec "$name" python -m radicale --version

"$here/cargo.sh" test --test shopping_caldav live_caldav_server -- --ignored --nocapture --test-threads=1
