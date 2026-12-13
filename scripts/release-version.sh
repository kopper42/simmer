#!/usr/bin/env bash
# One version everywhere a release names it: Cargo.toml, Cargo.lock, the compose files'
# default image, and the install instructions (README.md, docs/, deploy/).
#
# Usage: scripts/release-version.sh --check [TAG]   every place names the version in Cargo.toml;
#                                                   with TAG (v0.1.0) the tag names it too
#        scripts/release-version.sh --set VERSION   write VERSION into every place, then --check
#
# What counts as a place, besides Cargo.toml and the simmer entry of Cargo.lock:
#   ghcr.io/kopper42/simmer:<version>                     the image
#   kopper42/simmer/v<version>/ and --branch v<version>   files and clones of the tag
#   release **<version>**, the tag `v<version>`            the version a guide belongs to
# Placeholders such as <new version> are not versions and are left alone.
# Exit status: 0 consistent, 1 a place disagrees (each one is printed), 2 usage.
set -euo pipefail
cd "$(dirname "$0")/.."

ver_re='[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?'
files() { git ls-files -- README.md docs deploy | grep -E '\.(md|yaml|yml|example|toml)$|Caddyfile$'; }
cargo_version() { sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1; }

check() {
  local want tag bad=0 lock
  want="$(cargo_version)"
  tag="${1:-}"
  if [ -n "$tag" ] && [ "$tag" != "v$want" ]; then
    echo "release-version: the tag is $tag, Cargo.toml says $want (tag v$want expected)"; bad=1
  fi
  lock="$(awk '$0 == "name = \"simmer\"" { getline; gsub(/version = |"/, ""); print; exit }' Cargo.lock)"
  [ "$lock" = "$want" ] || { echo "release-version: Cargo.lock says simmer $lock, Cargo.toml $want"; bad=1; }
  local f hit v mismatches=""
  while IFS= read -r f; do
    while IFS= read -r hit; do
      [ -n "$hit" ] || continue
      v="$(printf '%s' "$hit" | grep -oE "$ver_re" | tail -n 1)"
      [ "$v" = "$want" ] || mismatches+="release-version: $f:${hit%%:*}: names $v, not $want"$'\n'
    done < <(grep -noE "ghcr\.io/kopper42/simmer:$ver_re|kopper42/simmer/v$ver_re/|--branch v$ver_re|release \*\*$ver_re\*\*|tag \`v$ver_re\`" "$f" || true)
  done < <(files)
  if [ -n "$mismatches" ]; then printf '%s' "$mismatches"; bad=1; fi
  if [ "$bad" = 0 ]; then echo "release-version: every place names $want"; fi
  return "$bad"
}

set_version() {
  local new="$1" f
  [[ "$new" =~ ^$ver_re$ ]] || { echo "release-version: '$new' is not a version" >&2; exit 2; }
  sed -i -E "0,/^version = \".*\"$/s//version = \"$new\"/" Cargo.toml
  awk -v v="$new" '{ print } $0 == "name = \"simmer\"" { getline; print "version = \"" v "\"" }' Cargo.lock > Cargo.lock.new && mv Cargo.lock.new Cargo.lock
  while IFS= read -r f; do
    sed -i -E \
      -e "s#(ghcr\.io/kopper42/simmer:)$ver_re#\1$new#g" \
      -e "s#(kopper42/simmer/v)$ver_re/#\1$new/#g" \
      -e "s#(--branch v)$ver_re#\1$new#g" \
      -e "s#(release \*\*)$ver_re(\*\*)#\1$new\3#g" \
      -e "s#(tag \`v)$ver_re(\`)#\1$new\3#g" "$f"
  done < <(files)
  check
}

case "${1:-}" in
  --check) shift; check "${1:-}" ;;
  --set) set_version "${2:?usage: scripts/release-version.sh --set VERSION}" ;;
  *) echo "usage: scripts/release-version.sh --check [TAG] | --set VERSION" >&2; exit 2 ;;
esac
