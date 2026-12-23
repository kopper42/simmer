#!/usr/bin/env bash
# Build a release artifact on the development machine (never on the production container).
#
# Usage: scripts/build-release.sh [--allow-dirty] [--out DIR]
#
# Produces, for the commit checked out (HEAD):
#   DIR/simmer-<shortsha>.tar.gz          the artifact
#   DIR/simmer-<shortsha>.tar.gz.sha256   its checksum (sha256sum format)
# with this layout inside the tarball:
#   simmer-<shortsha>/bin/simmer   the binary (static/ and migrations/ are embedded)
#   simmer-<shortsha>/migrations/         the SQL migrations, for review and comparison
#   simmer-<shortsha>/deploy/             systemd unit, mcp-stdio wrapper, examples
#   simmer-<shortsha>/scripts/            install-release.sh, rollback.sh, rebuild-index.sh, ...
#   simmer-<shortsha>/MANIFEST            KEY=VALUE: commit, build time, rustc, target, sha256,
#                                                schema (number of the highest migration; the
#                                                installer compares it with the database before
#                                                switching back to an older release)
#   simmer-<shortsha>/SHA256SUMS          checksums of every other file in the tarball
#
# A clean tree is built from `git archive HEAD`, so the artifact contains exactly the commit and
# nothing untracked. A dirty tree is refused; --allow-dirty builds the working tree (tracked and
# untracked, non-ignored files), marks it dirty everywhere and names it <shortsha>-dirty.
#
# The build runs in a pinned Debian 13 (trixie) Rust image so that glibc and OpenSSL match the
# production container (Debian 13, glibc 2.41, libssl3t64). A binary links against the glibc and
# libssl it was built with and needs at least those versions at run time, so building on the same
# Debian release is the simplest way to be sure. Change BUILD_IMAGE deliberately, together with the
# production OS.
#
# Environment (optional):
#   BUILD_IMAGE   default rust:1.100.1-trixie (rustc 1.100.1 on Debian 13)
#   DOCKER        default docker
#   CARGO_CACHE   host cargo registry cache (default ~/.cache/recipe-dev/cargo, shared with dev/cargo.sh)
#   SOURCE_DATE_EPOCH  if set, used as the build time (reproducible timestamps)
set -euo pipefail

BUILD_IMAGE="${BUILD_IMAGE:-rust:1.100.1-trixie@sha256:d8efef4176c256ac3b3a94cb964ce570e37906df5a818b4e8a0993a886b5932f}"
DOCKER="${DOCKER:-docker}"
CARGO_CACHE="${CARGO_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/recipe-dev/cargo}"
TARGET_TRIPLE=x86_64-unknown-linux-gnu

allow_dirty=0
out=""
while [ $# -gt 0 ]; do
  case "$1" in
    --allow-dirty) allow_dirty=1 ;;
    --out) out="${2:?--out needs a directory}"; shift ;;
    -h|--help) sed -n '2,32p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

die() { echo "build-release: $*" >&2; exit 1; }
command -v git >/dev/null || die "git is required on the build machine"
top="$(git rev-parse --show-toplevel)" || die "run inside the simmer checkout"
cd "$top"
out="${out:-$top/dist}"
mkdir -p "$out"
out="$(cd "$out" && pwd)"

commit="$(git rev-parse HEAD)"
short="${commit:0:12}"
status="$(git status --porcelain)"
if [ -n "$status" ]; then
  if [ "$allow_dirty" != 1 ]; then
    echo "$status" >&2
    die "the working tree is dirty; commit first (or pass --allow-dirty for a throwaway, non-deployable build)"
  fi
  dirty=true
  release_id="${short}-dirty"
else
  dirty=false
  release_id="$short"
fi
if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
  build_time="$(date -u -d "@$SOURCE_DATE_EPOCH" +%Y-%m-%dT%H:%M:%SZ)"
else
  build_time="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
fi
name="simmer-${release_id}"

work="$out/.build"
src="$work/src"
# the cache is named after the tag alone, so a refreshed digest keeps it
target="$work/target-$(echo "${BUILD_IMAGE%@*}" | tr -c 'A-Za-z0-9._-' '_')"
stage="$work/stage/$name"
rm -rf "$src" "$work/stage"
mkdir -p "$src" "$target" "$stage" "$CARGO_CACHE"

echo "==> exporting source of $commit (dirty=$dirty)"
if [ "$dirty" = false ]; then
  git archive --format=tar "$commit" | tar -x -C "$src"
else
  git ls-files -z --cached --others --exclude-standard | while IFS= read -r -d '' f; do
    [ -e "$f" ] && printf '%s\0' "$f"
  done | tar --null -T - -cf - | tar -x -C "$src"
fi

echo "==> building in $BUILD_IMAGE"
# The package is always rebuilt (`cargo clean -p`), so stale fingerprints from an earlier export
# can never leak into the artifact; dependencies stay cached in the target directory.
"$DOCKER" run --rm -u "$(id -u):$(id -g)" \
  -e CARGO_HOME=/cargo -e HOME=/tmp -e CARGO_TARGET_DIR=/target \
  -e SIMMER_GIT_SHA="$commit" -e SIMMER_GIT_DIRTY="$dirty" \
  -e SIMMER_BUILD_TIME="$build_time" \
  -v "$CARGO_CACHE:/cargo" -v "$src:/src:ro" -v "$target:/target" -w /src \
  "$BUILD_IMAGE" bash -euc "
    cargo clean --release -p simmer >/dev/null 2>&1 || true
    cargo build --release --locked --target $TARGET_TRIPLE
    rustc --version > /target/rustc-version
  "

bin="$target/$TARGET_TRIPLE/release/simmer"
[ -x "$bin" ] || die "build produced no binary at $bin"

echo "==> assembling $name"
mkdir -p "$stage/bin"
install -m 0755 "$bin" "$stage/bin/simmer"
cp -R "$src/migrations" "$stage/migrations"
cp -R "$src/deploy" "$stage/deploy"
mkdir -p "$stage/scripts/lib"
for s in install-release.sh rollback.sh rebuild-index.sh restore-drill.sh backup-recipes-repo.sh migrate-from-recipe-server.sh; do
  install -m 0755 "$src/scripts/$s" "$stage/scripts/$s"
done
for l in "$src"/scripts/lib/*.sh; do
  install -m 0644 "$l" "$stage/scripts/lib/$(basename "$l")"
done
[ -f "$src/docs/OPERATIONS.md" ] && install -m 0644 "$src/docs/OPERATIONS.md" "$stage/OPERATIONS.md"

bin_sha="$(sha256sum "$stage/bin/simmer" | cut -d' ' -f1)"
pkg_version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$src/Cargo.toml" | head -1)"
schema="$(find "$stage/migrations" -maxdepth 1 -name '*.sql' -printf '%f\n' | sed -n 's/^0*\([0-9][0-9]*\)_.*/\1/p' | sort -n | tail -n 1)"
[ -n "$schema" ] || die "no migrations found in $src/migrations"
cat > "$stage/MANIFEST" <<EOF
format=1
name=simmer
release=$release_id
version=$pkg_version
commit=$commit
commit_short=$short
dirty=$dirty
build_time=$build_time
rustc=$(cat "$target/rustc-version")
target=$TARGET_TRIPLE
schema=$schema
build_image=$BUILD_IMAGE
binary_sha256=$bin_sha
EOF
(cd "$stage" && find . -type f ! -name SHA256SUMS -printf '%P\n' | LC_ALL=C sort | xargs -d '\n' sha256sum > SHA256SUMS)

tarball="$out/$name.tar.gz"
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="$build_time" \
  -C "$work/stage" -czf "$tarball" "$name"
(cd "$out" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
rm -rf "$src" "$work/stage"

echo "==> done"
echo "artifact: $tarball ($(du -h "$tarball" | cut -f1))"
echo "checksum: $tarball.sha256"
sed 's/^/  /' <(tar -xzOf "$tarball" "$name/MANIFEST")
