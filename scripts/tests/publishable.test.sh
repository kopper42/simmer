#!/usr/bin/env bash
# scripts/check-publishable.sh on a throwaway directory: what it finds, what it skips, the deny
# file, and that only files under version control are read. The check of this repository itself
# is a separate step of scripts/test-scripts.sh.
set -euo pipefail
. "$(dirname "$0")/testlib.sh"
OUT="$TMP_ROOT/out"
R="$TMP_ROOT/repo"
mkdir -p "$R/scripts" "$R/src" "$R/docs/deep"
cp "$SCRIPTS/check-publishable.sh" "$SCRIPTS/publishable-deny.txt" "$R/scripts/"
check() { run_capture "$OUT" env -u PUBLISHABLE_SKIP -u PUBLISHABLE_DENY_FILE bash "$R/scripts/check-publishable.sh" "$@"; }
# The words the check looks for are put together here, so that this file passes the check.
domain="home"; domain="$domain.arpa"
homedir="/home"; homedir="$homedir/someone/project"

t_begin "plain directory"
echo 'let host = "recipes.example.org";' > "$R/src/a.rs"
check --no-default-skips
assert_eq 0 "$RC" "clean files pass"
assert_contains "$OUT" "clean (" "says clean"
echo "url = http://nas.$domain:8080" > "$R/src/b.conf"
check --no-default-skips
assert_eq 1 "$RC" "a home-network name fails"
assert_contains "$OUT" "src/b.conf:1:" "names file and line"
check --no-default-skips --skip src/b.conf
assert_eq 0 "$RC" "--skip of that file passes"
rm "$R/src/b.conf"
echo "cd $homedir" > "$R/docs/deep/notes.md"
check --no-default-skips
assert_eq 1 "$RC" "a home directory path fails"
check --no-default-skips --skip docs/
assert_eq 0 "$RC" "--skip of a directory covers what is below it"
mkdir "$R/docs/kept" && mv "$R/docs/deep/notes.md" "$R/docs/SITE_NOTES.md"
check
assert_eq 0 "$RC" "a document that is left out of the public tree is skipped by default"
mv "$R/docs/SITE_NOTES.md" "$R/docs/kept/notes.md"
check
assert_eq 1 "$RC" "another document under docs is not"
run_capture "$OUT" env PUBLISHABLE_SKIP="other:docs" bash "$R/scripts/check-publishable.sh" --no-default-skips
assert_eq 0 "$RC" "PUBLISHABLE_SKIP adds skips"
rm -r "$R/docs"

t_begin "deny file"
echo 'server = "Bigbox-7"' > "$R/src/c.toml"
check --no-default-skips
assert_eq 0 "$RC" "a site's own name passes without a pattern for it"
printf '# a comment\n\nbigbox-[0-9]+\n' > "$TMP_ROOT/deny"
check --no-default-skips --deny-file "$TMP_ROOT/deny"
assert_eq 1 "$RC" "--deny-file: the pattern is found, whatever the case"
assert_contains "$OUT" "src/c.toml:1:" "names file and line"
check --no-default-skips --deny-file "$TMP_ROOT/missing"
assert_eq 2 "$RC" "a deny file that does not exist is an error"
check --frobnicate
assert_eq 2 "$RC" "an unknown argument is an error"
rm "$R/src/c.toml"

t_begin "git checkout"
if command -v git >/dev/null 2>&1; then
  git -C "$R" init -q
  git -C "$R" add -A
  echo "see nas.$domain" > "$R/untracked.txt"
  check --no-default-skips
  assert_eq 0 "$RC" "a file that is not under version control is not read"
  git -C "$R" add untracked.txt
  check --no-default-skips
  assert_eq 1 "$RC" "once added, it is"
else
  echo "  skip git checkout: no git"
fi

t_summary
