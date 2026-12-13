#!/usr/bin/env bash
# CI job "image": build the container image (Dockerfile) so that it cannot rot, and start it
# once. Nothing is pushed or published.
#
# Usage: scripts/ci/image-build.sh            run from the repository root
# Needs: a docker CLI that reaches a docker daemon (`docker version` works), with BuildKit,
#   plus bash and git. In the workflow that is the docker:cli image with the runner's docker
#   socket mounted into the job container (docs/CI.md, "The image job").
# Environment:
#   DOCKER          container CLI (default docker)
#   CI_IMAGE_TAG    tag of the image built here (default simmer-ci:<commit>); removed at the end
#   CI_IMAGE_KEEP   1 keeps the image
#
# What it checks: the image builds for this machine's processor type; `--version` names the
# version in Cargo.toml and this commit; `check-config` runs and is valid with nothing set;
# the image carries the health check and does not run as root. These need no network path
# into the container, so they work from inside a job container. The full run-time checks
# (scripts/image-test.sh: volumes, restart, stop, other user ids, read-only) publish ports
# and mount folders of the docker host, which a job container cannot reach: run that script
# on a machine with docker before a release (docs/RELEASING.md).
set -euo pipefail
cd "$(dirname "$0")/../.."
docker="${DOCKER:-docker}"

command -v "$docker" >/dev/null 2>&1 || { echo "ci: no '$docker' command in this container" >&2; exit 2; }
if ! "$docker" version >/dev/null 2>&1; then
  echo "ci: '$docker version' fails: this job container cannot reach a docker daemon." >&2
  echo "ci: mount the runner's docker socket into job containers, or switch this job off (docs/CI.md, \"The image job\")." >&2
  exit 2
fi

sha="$(git rev-parse HEAD)"
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"
tag="${CI_IMAGE_TAG:-simmer-ci:$sha}"
cleanup() { [ "${CI_IMAGE_KEEP:-0}" = 1 ] || "$docker" image rm -f "$tag" >/dev/null 2>&1 || true; }
trap cleanup EXIT

DOCKER="$docker" scripts/build-image.sh -t "$tag"

fail=0
check() {  # message, then a command that must succeed
  local m="$1"; shift
  if "$@"; then echo "ci: ok   $m"; else echo "ci: FAIL $m"; fail=1; fi
}
out="$("$docker" run --rm "$tag" --version)"
echo "ci: $out"
check "--version names version $version" grep -q "^simmer $version " <<<"$out"
check "--version names commit ${sha:0:12}" grep -q "commit ${sha:0:12}" <<<"$out"
check "the binary is not marked dirty" sh -c '! grep -q dirty' <<<"$out"
check "the version label is $version" test "$("$docker" image inspect -f '{{index .Config.Labels "org.opencontainers.image.version"}}' "$tag")" = "$version"
check "the revision label is the commit" test "$("$docker" image inspect -f '{{index .Config.Labels "org.opencontainers.image.revision"}}' "$tag")" = "$sha"
check "check-config is valid with nothing set" sh -c "'$docker' run --rm '$tag' check-config >/dev/null"
check "the image does not run as root" test "$("$docker" image inspect -f '{{.Config.User}}' "$tag")" = "10001:10001"
check "the image carries the health check" sh -c "'$docker' image inspect -f '{{json .Config.Healthcheck}}' '$tag' | grep -q healthcheck"
check "the image lists its Debian packages (the source offer)" sh -c "'$docker' run --rm --entrypoint cat '$tag' /usr/share/doc/simmer/debian-packages.txt | grep -q '^git .* (source: git '"
check "the image carries its notices" sh -c "'$docker' run --rm --entrypoint grep '$tag' -q 'WRITTEN OFFER OF SOURCE CODE' /usr/share/doc/simmer/THIRD_PARTY_NOTICES.txt"
check "the image carries the notices of what deno contains" sh -c "'$docker' run --rm --entrypoint grep '$tag' -q '^PART B. RUST CRATES COMPILED INTO THE DENO BINARY' /usr/share/doc/simmer/THIRD_PARTY_NOTICES-deno.txt"
check "yt-dlp starts" sh -c "'$docker' run --rm --entrypoint yt-dlp '$tag' --version >/dev/null"
size="$("$docker" image inspect -f '{{.Size}}' "$tag")"
echo "ci: image: $((size / 1000000)) MB"
if [ "$fail" = 0 ]; then echo "ci: image build: passed"; else echo "ci: image build: FAILED"; fi
exit "$fail"
