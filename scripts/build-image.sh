#!/usr/bin/env bash
# Build the Simmer container image (Dockerfile) with the version, the commit and the build
# time filled in. Nothing is pushed.
#
# Usage: scripts/build-image.sh [-t TAG]... [--platform linux/amd64|linux/arm64] [-- extra build args]
#   scripts/build-image.sh                                  simmer:dev for this machine
#   scripts/build-image.sh -t simmer:1.2.3 -t simmer:1.2    several tags
#   scripts/build-image.sh --platform linux/arm64 -t simmer:arm64
#
# Environment:
#   DOCKER   container CLI (default docker; podman works)
#
# The version is read from Cargo.toml, its only home. The commit is the checkout's HEAD; a
# checkout with uncommitted changes is marked "dirty" in `simmer --version`. A build for the
# other processor type needs emulation on this machine for its last stage (see the Dockerfile).
set -euo pipefail
cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")/.."
docker="${DOCKER:-docker}"
tags=()
platform=""
extra=()
while [ $# -gt 0 ]; do
  case "$1" in
    -t|--tag) tags+=("${2:?$1 needs a value}"); shift 2 ;;
    --platform) platform="${2:?--platform needs a value}"; shift 2 ;;
    --) shift; extra=("$@"); break ;;
    -h|--help) sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "build-image.sh: unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ ${#tags[@]} -gt 0 ] || tags=(simmer:dev)

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"
[ -n "$version" ] || { echo "build-image.sh: no version in Cargo.toml" >&2; exit 1; }
sha="$(git rev-parse HEAD 2>/dev/null || true)"
dirty=""
if [ -n "$sha" ]; then
  if [ -n "$(git status --porcelain 2>/dev/null)" ]; then dirty=true; else dirty=false; fi
fi
built="$(date -u +%Y-%m-%dT%H:%M:%SZ)"

args=(build -f Dockerfile
  --build-arg "SIMMER_VERSION=$version"
  --build-arg "SIMMER_GIT_SHA=$sha"
  --build-arg "SIMMER_GIT_DIRTY=$dirty"
  --build-arg "SIMMER_BUILD_TIME=$built")
[ -n "$platform" ] && args+=(--platform "$platform")
# podman writes OCI images by default, which have no HEALTHCHECK; the docker format keeps it
# Docker's builder attaches a provenance attestation by default, which makes the image a list
# of two manifests; a release attaches none (docs/RELEASING.md), so the image is one manifest
case "$("$docker" --version 2>/dev/null)" in
  *podman*) args+=(--format docker) ;;
  *) args+=(--provenance=false) ;;
esac
for t in "${tags[@]}"; do args+=(-t "$t"); done
echo "==> $docker build: version $version, commit ${sha:-unknown}${dirty:+ (dirty: $dirty)}, tags ${tags[*]}${platform:+, platform $platform}"
exec "$docker" "${args[@]}" "${extra[@]}" .
