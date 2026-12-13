#!/usr/bin/env bash
# The image tags a release gets, in two steps (docs/RELEASING.md).
#
# Usage: scripts/release-tags.sh VERSION [PUBLISHED_VERSION...]
#   VERSION             the version being released, without "v" (0.1.0, 1.5.0-rc.1)
#   PUBLISHED_VERSION   every version already published (from the git tags, without "v");
#                       VERSION itself may be among them
#
# Prints lines "exact TAG" and "promote TAG":
#   exact     the tag the release workflow publishes: always VERSION, only VERSION
#   promote   the moving tags of the separate promotion step: X.Y when VERSION is the newest
#             stable version of its minor line, and latest when it is the newest stable
#             version of all. A prerelease (a version with "-") is never promoted.
# Exit status 2 for a version that is not X.Y.Z or X.Y.Z-PRERELEASE.
set -euo pipefail

valid() { [[ "$1" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z.-]+)?$ ]]; }

version="${1:?usage: scripts/release-tags.sh VERSION [PUBLISHED_VERSION...]}"
shift
valid "$version" || { echo "release-tags: '$version' is not a version (X.Y.Z or X.Y.Z-pre)" >&2; exit 2; }

echo "exact $version"
case "$version" in *-*) exit 0 ;; esac

# The stable versions known, the new one included, newest first.
stable="$( { printf '%s\n' "$version"; for v in "$@"; do if valid "$v" && [[ "$v" != *-* ]]; then printf "%s\n" "$v"; fi; done; } | sort -u -t. -k1,1nr -k2,2nr -k3,3nr)"
minor="${version%.*}"          # X.Y of X.Y.Z (no prerelease part here)
newest_in_minor="$(printf '%s\n' "$stable" | grep -E "^${minor//./\\.}\\.[0-9]+$" | head -n 1)"
newest="$(printf '%s\n' "$stable" | head -n 1)"
[ "$newest_in_minor" = "$version" ] && echo "promote $minor"
[ "$newest" = "$version" ] && echo "promote latest"
exit 0
