#!/usr/bin/env bash
# Run scripts/test-scripts.sh inside a Debian 13 container on the dev Postgres network, so the
# database tests (restore drill, rebuild-index) and shellcheck run too.
#
# Usage: dev/test-scripts-docker.sh [ARTIFACT.tar.gz]
#   The binary under test is taken from ARTIFACT (default: the newest dist/simmer-*.tar.gz),
#   which also proves that the release binary runs on Debian 13. Build one with
#   scripts/build-release.sh first.
# Environment: DEV_DB (default recipes_dev), DEV_NETWORK, DEV_PG_HOST, DEV_PG_USER,
#   DEV_PG_PASSWORD (see dev/cargo.sh), DOCKER, TOOLS_IMAGE (default recipe-dev-tools:trixie).
set -euo pipefail
top="$(git rev-parse --show-toplevel)"
docker="${DOCKER:-docker}"
image="${TOOLS_IMAGE:-recipe-dev-tools:trixie}"
db="${DEV_DB:-recipes_dev}"
url="postgres://${DEV_PG_USER:-recipes}:${DEV_PG_PASSWORD:-recipes}@${DEV_PG_HOST:-recipe-dev-pg}/${db}"

artifact="${1:-$(ls -1t "$top"/dist/simmer-*.tar.gz 2>/dev/null | head -n 1)}"
[ -n "$artifact" ] && [ -f "$artifact" ] || { echo "no artifact; run scripts/build-release.sh first" >&2; exit 1; }
"$docker" image inspect "$image" >/dev/null 2>&1 || "$docker" build -t "$image" -f "$top/dev/tools.Dockerfile" "$top/dev"

bin_dir="$top/dist/.test-bin"  # stays inside the checkout (dist/ is ignored)
rm -rf "$bin_dir"; mkdir -p "$bin_dir"
trap 'rm -rf "$bin_dir"' EXIT
tar -xzf "$artifact" -C "$bin_dir" --wildcards '*/bin/simmer' --strip-components=2
echo "binary under test: $(basename "$artifact")"

"$docker" run --rm -u "$(id -u):$(id -g)" --network "${DEV_NETWORK:-recipe-dev}" \
  -e HOME=/tmp -e TEST_DATABASE_URL="$url" -e SIMMER_BIN=/opt/bin/simmer \
  -v "$top:/src:ro" -v "$bin_dir:/opt/bin:ro" -w /src "$image" bash scripts/test-scripts.sh
