#!/usr/bin/env bash
# scripts/release-tags.sh (which image tags a release gets) and scripts/release-version.sh
# (one version everywhere), on this repository and on a throwaway copy.
set -euo pipefail
. "$(dirname "$0")/testlib.sh"
tags() { bash "$SCRIPTS/release-tags.sh" "$@" | tr '\n' ' ' | sed 's/ $//'; }

t_begin "release-tags"
assert_eq "exact 1.5.0-rc.1" "$(tags 1.5.0-rc.1 1.4.2)" "a prerelease gets its exact tag only"
assert_eq "exact 1.5.0 promote 1.5 promote latest" "$(tags 1.5.0 1.4.2 1.5.0-rc.1)" "the newest stable version gets X.Y and latest"
assert_eq "exact 1.4.3 promote 1.4" "$(tags 1.4.3 1.5.0 1.4.2)" "a patch on an older minor line gets X.Y, not latest"
assert_eq "exact 1.4.1" "$(tags 1.4.1 1.4.2 1.5.0)" "an older patch than one published moves nothing"
assert_eq "exact 0.1.0 promote 0.1 promote latest" "$(tags 0.1.0)" "the first release gets all three"
assert_eq "exact 1.10.0 promote 1.10 promote latest" "$(tags 1.10.0 1.9.0 1.2.0)" "versions compare as numbers, not text"
set +e; bash "$SCRIPTS/release-tags.sh" v1.0.0 >/dev/null 2>&1; rc=$?; set -e
assert_eq 2 "$rc" "a version with v in front is refused"

t_begin "release-version"
R="$TMP_ROOT/repo"
mkdir -p "$R/scripts" "$R/docs" "$R/deploy/compose/single"
cp "$SCRIPTS/release-version.sh" "$R/scripts/"
printf '[package]\nname = "simmer"\nversion = "0.1.0"\n' > "$R/Cargo.toml"
printf '[[package]]\nname = "simmer"\nversion = "0.1.0"\n' > "$R/Cargo.lock"
printf 'This is release **0.1.0**.\ncurl https://raw.githubusercontent.com/kopper42/simmer/v0.1.0/deploy/x\ngit clone --branch v0.1.0 x\nfrom the tag `v0.1.0`, so\nUpgrade: kopper42/simmer/v<new version>/\n' > "$R/docs/INSTALL.md"
printf 'image: ${SIMMER_IMAGE:-ghcr.io/kopper42/simmer:0.1.0}\n' > "$R/deploy/compose/single/compose.yaml"
(cd "$R" && git init -q && git add -A)
run_capture "$TMP_ROOT/out" bash "$R/scripts/release-version.sh" --check v0.1.0
assert_eq 0 "$RC" "consistent: passes with the matching tag"
run_capture "$TMP_ROOT/out" bash "$R/scripts/release-version.sh" --check v0.1.1
assert_eq 1 "$RC" "another tag fails"
sed -i 's/simmer:0.1.0/simmer:0.0.9/' "$R/deploy/compose/single/compose.yaml"
run_capture "$TMP_ROOT/out" bash "$R/scripts/release-version.sh" --check
assert_eq 1 "$RC" "a compose file naming another image fails"
assert_contains "$TMP_ROOT/out" "compose.yaml:1: names 0.0.9" "names the file and line"
run_capture "$TMP_ROOT/out" bash "$R/scripts/release-version.sh" --set 0.2.0-rc.1
assert_eq 0 "$RC" "--set writes every place"
assert_contains "$R/docs/INSTALL.md" "release **0.2.0-rc.1**" "the guide's version"
assert_contains "$R/docs/INSTALL.md" "--branch v0.2.0-rc.1" "the clone"
assert_contains "$R/docs/INSTALL.md" 'the tag `v0.2.0-rc.1`' "the tag in prose"
assert_contains "$R/docs/INSTALL.md" "v<new version>" "placeholders stay"
assert_contains "$R/Cargo.lock" 'version = "0.2.0-rc.1"' "Cargo.lock"
assert_contains "$R/deploy/compose/single/compose.yaml" "simmer:0.2.0-rc.1" "the compose default image"

t_begin "this repository"
run_capture "$TMP_ROOT/out" bash "$SCRIPTS/release-version.sh" --check
assert_eq 0 "$RC" "every place names the version in Cargo.toml"

echo "release-tags.test.sh: $T_PASS passed, $T_FAIL failed"
[ "$T_FAIL" = 0 ]
