#!/usr/bin/env bash
# The images the build, the tests and the release run in are named by tag AND digest
# (rust:1.100.1-trixie@sha256:...), so a tag that is moved at the registry cannot change what
# builds or tests a release. This script keeps those references in order.
#
# Usage: scripts/ci/pin-images.sh --check      no network: every image in the files below
#                                              carries a digest, and one image has one digest
#        scripts/ci/pin-images.sh --outdated   needs docker with buildx and the network: fails
#                                              when a tag now names a newer digest
#        scripts/ci/pin-images.sh --refresh    the same, and writes the new digests
#
# The routine (docs/CI.md, "Pinned images"): the weekly audit workflow runs --outdated, so a
# digest that fell behind shows within a week; --refresh, the tests and a commit bring it up
# to date. docs/RELEASING.md asks for --outdated before a release.
#
# Not pinned, on purpose: the images in deploy/compose/ (an operator's installation follows
# its tag for patches) and the development helpers under dev/.
set -euo pipefail
cd "$(dirname "$0")/../.."
docker="${DOCKER:-docker}"

# Every file that names an image the build, the tests or the release run in.
FILES=(
  Dockerfile
  scripts/build-release.sh
  scripts/ci/audit.sh
  tests/ui/run-journey.sh
  .github/workflows/test.yml
  .github/workflows/image.yml
  .forgejo/workflows/test.yml
)
# The images, by name. A reference is NAME:TAG, pinned when @sha256:<64 hex> follows.
NAMES='rust|debian|postgres|docker|aquasec/trivy|mcr\.microsoft\.com/playwright'
REF="(^|[^A-Za-z0-9._/])(($NAMES):[A-Za-z0-9._-]+)(@sha256:[0-9a-f]{64})?"

# refs: "file<TAB>name:tag<TAB>digest-or-empty" for every reference outside a comment
refs() {
  local f
  for f in "${FILES[@]}"; do
    [ -f "$f" ] || { echo "pin-images: $f is missing" >&2; exit 2; }
    # a comment starts at a # that begins the line or follows a blank
    sed -E 's/(^|[[:space:]])#.*$//' "$f" | { grep -oE "$REF" || true; } | sed -E "s~$REF~\2\t\4~" \
      | sed -E 's/\t@/\t/' | while IFS=$'\t' read -r ref digest; do
        printf '%s\t%s\t%s\n' "$f" "$ref" "$digest"
      done
  done
}

check() {
  local bad=0 all
  all="$(refs)"
  [ -n "$all" ] || { echo "pin-images: no image reference found" >&2; exit 2; }
  while IFS=$'\t' read -r f ref digest; do
    if [ -z "$digest" ]; then echo "pin-images: $f names $ref without a digest"; bad=1; fi
  done <<< "$all"
  # one image, one digest, in every file
  local dup
  dup="$(printf '%s\n' "$all" | awk -F'\t' '$3 != "" { print $2 "\t" $3 }' | sort -u | cut -f1 | uniq -d)"
  if [ -n "$dup" ]; then
    while read -r ref; do echo "pin-images: $ref has more than one digest"; done <<< "$dup"
    bad=1
  fi
  [ "$bad" = 0 ] || { echo "pin-images: run scripts/ci/pin-images.sh --refresh"; exit 1; }
  echo "pin-images: $(printf '%s\n' "$all" | cut -f2 | sort -u | wc -l) images, each with one digest"
}

# the digest the registry gives for a tag today: the index of all platforms, so that the
# amd64 and the arm64 build read the same reference
current() {
  "$docker" buildx imagetools inspect "$1" --format '{{.Manifest.Digest}}' < /dev/null
}

compare() {
  local write="$1" behind=0 ref now f esc
  while read -r ref; do
    now="$(current "$ref")"
    case "$now" in sha256:????????????????????????????????????????????????????????????????) ;;
      *) echo "pin-images: no digest for $ref: $now" >&2; exit 2 ;; esac
    if refs | awk -F'\t' -v r="$ref" -v d="$now" '$2 == r && $3 != d { found = 1 } END { exit !found }'; then
      behind=1
      if [ "$write" = 1 ]; then
        esc="$(printf '%s' "$ref" | sed 's/[.[\*^$/]/\\&/g')"
        for f in "${FILES[@]}"; do
          # only where the reference stands before any #: comments keep the plain name
          sed -E -i "/^[^#]*(^|[^A-Za-z0-9._\/])$esc/ s/(^|[^A-Za-z0-9._\/])($esc)(@sha256:[0-9a-f]{64})?/\1\2@$now/" "$f"
        done
        echo "pin-images: $ref is now $now"
      else
        echo "pin-images: $ref is behind: the tag names $now"
      fi
    fi
  done < <(refs | cut -f2 | sort -u)
  if [ "$write" = 1 ]; then
    check
  elif [ "$behind" = 1 ]; then
    echo "pin-images: run scripts/ci/pin-images.sh --refresh, then the tests"; exit 1
  else
    echo "pin-images: every digest is the one its tag names today"
  fi
}

case "${1:-}" in
  --check) check ;;
  --outdated) compare 0 ;;
  --refresh) compare 1 ;;
  *) echo "usage: scripts/ci/pin-images.sh --check | --outdated | --refresh" >&2; exit 2 ;;
esac
