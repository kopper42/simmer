#!/usr/bin/env bash
# Take the README's pictures (docs/screenshots/) from a throwaway container of the image.
# Usage: tests/ui/tools/readme-screenshots.sh [IMAGE [--out DIR]]   (default simmer:latest; DOCKER=podman works)
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ui="$(cd "$here/.." && pwd)"
docker="${DOCKER:-docker}"
image="${1:-simmer:latest}"
name="simmer-screenshots-$$"
password="screenshots-$$-$RANDOM"
if [ ! -d "$ui/node_modules/playwright" ]; then
  pw="$(command -v playwright)" || { echo "playwright not found: run 'npm install' in tests/ui" >&2; exit 2; }
  NODE_PATH="$(cd "$(dirname "$(readlink -f "$pw")")/.." && pwd)${NODE_PATH:+:$NODE_PATH}"; export NODE_PATH
fi
trap '"$docker" rm -f "$name" >/dev/null 2>&1 || true' EXIT
# No setup screen (SIMMER_SETUP=skip); a new, empty data directory inside the container; the
# shopping lists and the meal plan on, for their pictures.
"$docker" run -d --name "$name" -e SIMMER_SETUP=skip -e SIMMER_SHOPPING_ENABLED=true -e SIMMER_MEAL_PLAN_ENABLED=true -p 127.0.0.1::8080 "$image" >/dev/null
url="http://$("$docker" port "$name" 8080/tcp | head -n 1)"
for _ in $(seq 1 120); do
  [ "$(curl -s -o /dev/null -w '%{http_code}' --max-time 2 "$url/ready")" = 200 ] && break
  sleep 0.5
done
printf '%s\n' "$password" | "$docker" exec -i "$name" simmer set-admin-password >/dev/null
node "$here/readme-screenshots.cjs" --url "$url" --password "$password" "${@:2}"
