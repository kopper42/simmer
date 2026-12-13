#!/usr/bin/env bash
# Check the Home Assistant destination against a real, throwaway Home Assistant
# (docs/SHOPPING_DESTINATIONS.md, "Checking it against a real Home Assistant").
#
# Starts the container simmer-ha-live (image ghcr.io/home-assistant/home-assistant:stable) on
# the dev network of dev/pg.sh, sets it up through its API (the onboarding user, then a Local
# To-do list "Groceries" through the config flow API), runs the ignored test
# tests/shopping_ha_live.rs with dev/cargo.sh, and removes the container and the token file.
#
# Usage: dev/ha-live.sh            run from inside a checkout or a git worktree
#   HA_IMAGE    the image                                  (default ghcr.io/home-assistant/home-assistant:stable)
#   DEV_NETWORK the docker network of the dev containers   (default recipe-dev)
#   HA_PORT     the port published on 127.0.0.1           (default 18123)
# Needs docker, curl and python3. Never point this at a household's Home Assistant.
set -euo pipefail

docker="${DOCKER:-docker}"
image="${HA_IMAGE:-ghcr.io/home-assistant/home-assistant:stable}"
net="${DEV_NETWORK:-recipe-dev}"
port="${HA_PORT:-18123}"
name=simmer-ha-live
top="$(git rev-parse --show-toplevel)"
envfile="$top/target/ha-live.env"
h="http://127.0.0.1:$port"
cid="$h/"

cleanup() {
  "$docker" rm -f "$name" >/dev/null 2>&1 || true
  rm -f "$envfile"
}
trap cleanup EXIT

"$docker" rm -f "$name" >/dev/null 2>&1 || true
"$docker" run -d --name "$name" --network "$net" -p "127.0.0.1:$port:8123" "$image" >/dev/null
echo "waiting for Home Assistant to start..."
for _ in $(seq 1 150); do
  curl -sf "$h/api/onboarding" >/dev/null && break
  sleep 2
done
json() { python3 -c "import sys, json; print(json.load(sys.stdin)$1)"; }

pass="throwaway-$(python3 -c 'import secrets; print(secrets.token_hex(8))')"
code=$(curl -sf -X POST "$h/api/onboarding/users" -H 'content-type: application/json' \
  -d "{\"client_id\": \"$cid\", \"name\": \"Test\", \"username\": \"test\", \"password\": \"$pass\", \"language\": \"en\"}" | json '["auth_code"]')
token=$(curl -sf -X POST "$h/auth/token" -d "grant_type=authorization_code&code=$code&client_id=$cid" | json '["access_token"]')
auth=(-H "authorization: Bearer $token" -H 'content-type: application/json')
curl -sf -X POST "$h/api/onboarding/core_config" "${auth[@]}" -d '{}' >/dev/null
flow=$(curl -sf -X POST "$h/api/config/config_entries/flow" "${auth[@]}" -d '{"handler": "local_todo"}' | json '["flow_id"]')
curl -sf -X POST "$h/api/config/config_entries/flow/$flow" "${auth[@]}" -d '{"todo_list_name": "Groceries"}' >/dev/null
for _ in $(seq 1 30); do
  curl -sf "$h/api/states/todo.groceries" "${auth[@]}" >/dev/null && break
  sleep 1
done
echo "Home Assistant $(curl -sf "$h/api/config" "${auth[@]}" | json '["version"]') is set up"

# the access token of the setup lasts 30 minutes, long enough for the check
mkdir -p "$(dirname "$envfile")"
umask 077
printf 'HA_LIVE_URL=http://%s:8123\nHA_LIVE_TOKEN=%s\n' "$name" "$token" >"$envfile"
cd "$top"
dev/cargo.sh test --test shopping_ha_live -- --ignored --nocapture --test-threads=1
