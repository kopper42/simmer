#!/usr/bin/env bash
# scripts/make-public-tree.sh on a throwaway repository: what goes into the tree, what is left
# out, and what its checks refuse. No network; needs git and tar.
set -euo pipefail
. "$(dirname "$0")/testlib.sh"
OUT="$TMP_ROOT/out"
R="$TMP_ROOT/repo"
if ! command -v git >/dev/null 2>&1; then
  echo "public-tree.test.sh: SKIP (no git)"
  exit 0
fi
# The words the publishable check looks for are put together here, so that this file passes it.
domain="home"; domain="$domain.arpa"

mkdir -p "$R/scripts" "$R/docs" "$R/src" "$R/internal/deep" "$R/.forgejo/workflows"
cp "$SCRIPTS/make-public-tree.sh" "$SCRIPTS/check-publishable.sh" "$SCRIPTS/publishable-deny.txt" "$R/scripts/"
cat > "$R/scripts/public-exclude.txt" <<'EOF'
# history of one installation
docs/HISTORY.md

internal/
EOF
printf '# Project\n\nSee [the guide](docs/GUIDE.md#start) and <https://example.org/x>.\n' > "$R/README.md"
printf '# Guide\n\n## Start\n\nBack to the [README](../README.md "the start"). [Top](#guide)\n' > "$R/docs/GUIDE.md"
echo "The server was nas.$domain." > "$R/docs/HISTORY.md"
echo "notes" > "$R/internal/deep/notes.txt"
echo 'fn main() {}' > "$R/src/main.rs"
echo 'on: push' > "$R/.forgejo/workflows/test.yml"
g() { git -C "$R" -c user.name=test -c user.email=test@example.org "$@"; }
g init -q
g add -A
g commit -q -m first
commit() { g add -A; g commit -q -m "$1"; }
n=0
tree() {  # [arguments]: run the script into a fresh DEST
  n=$((n + 1)); DEST="$TMP_ROOT/dest$n"
  run_capture "$OUT" env -u PUBLISHABLE_DENY_FILE -u PUBLIC_EXCLUDE_FILE -u PUBLISHABLE_SKIP bash "$R/scripts/make-public-tree.sh" "$@" "$DEST"
}

t_begin "the tree"
echo "not under version control" > "$R/untracked.txt"
tree
assert_eq 0 "$RC" "a clean repository gives a tree"
assert_true "a kept document is there" test -f "$DEST/docs/GUIDE.md"
assert_true "the scripts are there" test -f "$DEST/scripts/check-publishable.sh"
assert_true "the workflow file is kept" test -f "$DEST/.forgejo/workflows/test.yml"
assert_false "a listed file is left out" test -e "$DEST/docs/HISTORY.md"
assert_false "a listed directory is left out" test -e "$DEST/internal"
assert_false "the list itself is left out" test -e "$DEST/scripts/public-exclude.txt"
assert_false "there is no git history" test -e "$DEST/.git"
assert_false "a file that is not under version control is not copied" test -e "$DEST/untracked.txt"
assert_false "no temporary file is left behind" test -e "$DEST/.mentions.tmp"
assert_contains "$OUT" "nothing was published" "says that nothing was published"
assert_contains "$OUT" "not committed" "warns about changes that are not committed"
rm "$R/untracked.txt"
echo "// changed, not committed" >> "$R/src/main.rs"
tree
assert_eq 0 "$RC" "a change that is not committed does not stop it"
assert_not_contains "$DEST/src/main.rs" "not committed" "the tree is made from HEAD"
g checkout -q -- src/main.rs

t_begin "DEST"
run_capture "$OUT" bash "$R/scripts/make-public-tree.sh"
assert_eq 2 "$RC" "no DEST is a usage error"
mkdir "$TMP_ROOT/full"; echo x > "$TMP_ROOT/full/file"
run_capture "$OUT" bash "$R/scripts/make-public-tree.sh" "$TMP_ROOT/full"
assert_eq 2 "$RC" "a DEST that is not empty is refused"
assert_true "and left alone" test -f "$TMP_ROOT/full/file"
mkdir "$TMP_ROOT/empty"
run_capture "$OUT" bash "$R/scripts/make-public-tree.sh" "$TMP_ROOT/empty"
assert_eq 0 "$RC" "an empty DEST that exists is used"
run_capture "$OUT" bash "$R/scripts/make-public-tree.sh" --frobnicate "$TMP_ROOT/other"
assert_eq 2 "$RC" "an unknown argument is an error"

t_begin "links and mentions"
printf '\nThe [history](HISTORY.md) has more.\n' >> "$R/docs/GUIDE.md"; commit "link to a left-out file"
tree
assert_eq 1 "$RC" "a document that links to a left-out file fails"
assert_contains "$OUT" "docs/GUIDE.md: link to a file that is not in the public tree: HISTORY.md" "names the document and the link"
g reset -q --hard HEAD~1
printf '\nSee docs/HISTORY.md for more.\n' >> "$R/README.md"; commit "mention of a left-out file"
tree
assert_eq 1 "$RC" "a document that names a left-out file without a link fails"
assert_contains "$OUT" "README.md:" "names the document"
g reset -q --hard HEAD~1
printf '\nThe [missing page](docs/NOPE.md).\n' >> "$R/README.md"; commit "broken link"
tree
assert_eq 1 "$RC" "a link to a file that does not exist fails"
assert_contains "$OUT" "docs/NOPE.md" "names the link"
g reset -q --hard HEAD~1
echo '// see docs/HISTORY.md, finding 3' >> "$R/src/main.rs"; commit "comment names a left-out file"
tree
assert_eq 0 "$RC" "a code comment that names a left-out file is listed, not refused"
assert_contains "$OUT" "src/main.rs" "the file is listed"
tree --strict
assert_eq 1 "$RC" "--strict refuses it"
assert_contains "$OUT" "src/main.rs:" "and names the place"
g reset -q --hard HEAD~1
echo '# skipped in this repository: docs/HISTORY.md' >> "$R/scripts/check-publishable.sh"; commit "the check lists a left-out file"
tree --strict
assert_eq 0 "$RC" "--strict does not count the file that lists the left-out paths on purpose"
assert_false "no temporary file is left behind" test -e "$DEST/.mentions.all.tmp"
g reset -q --hard HEAD~1

t_begin "this repository"
# The tree is made from HEAD, so this needs the checkout the scripts are in; an extracted
# release artifact has none.
REPO="$(cd "$SCRIPTS/.." && pwd)"
if git -C "$REPO" rev-parse --verify -q HEAD >/dev/null 2>&1 && [ -f "$SCRIPTS/public-exclude.txt" ]; then
  n=$((n + 1)); DEST="$TMP_ROOT/dest$n"
  run_capture "$OUT" env -u PUBLISHABLE_DENY_FILE -u PUBLIC_EXCLUDE_FILE -u PUBLISHABLE_SKIP bash "$SCRIPTS/make-public-tree.sh" --strict "$DEST"
  assert_eq 0 "$RC" "--strict passes on the repository itself (at HEAD)"
  assert_contains "$OUT" "mentions: none" "no file names a left-out path"
else
  echo "  (skipped: the scripts are not in a git checkout)"
fi

t_begin "site text"
echo "host = \"nas.$domain\"" > "$R/src/site.conf"; commit "site text"
tree
assert_eq 1 "$RC" "site text in a file of the tree fails"
assert_contains "$OUT" "src/site.conf:1:" "names file and line"
assert_true "the tree is left to look at" test -f "$DEST/README.md"
DEST="$R/build/public"
run_capture "$OUT" env -u PUBLISHABLE_DENY_FILE -u PUBLIC_EXCLUDE_FILE -u PUBLISHABLE_SKIP bash "$R/scripts/make-public-tree.sh" "$DEST"
assert_eq 1 "$RC" "and is found in a DEST that lies inside a git checkout"
assert_contains "$OUT" "src/site.conf:1:" "names file and line there too"
rm -rf "$R/build"
g reset -q --hard HEAD~1
echo 'server = "Bigbox-7"' > "$R/src/c.toml"; commit "a site's own name"
tree
assert_eq 0 "$RC" "a site's own name passes without a pattern for it"
printf 'bigbox-[0-9]+\n' > "$TMP_ROOT/deny"
n=$((n + 1)); DEST="$TMP_ROOT/dest$n"
run_capture "$OUT" env PUBLISHABLE_DENY_FILE="$TMP_ROOT/deny" bash "$R/scripts/make-public-tree.sh" "$DEST"
assert_eq 1 "$RC" "PUBLISHABLE_DENY_FILE: the pattern is found"
assert_contains "$OUT" "src/c.toml:1:" "names file and line"
n=$((n + 1)); DEST="$TMP_ROOT/dest$n"
run_capture "$OUT" env PUBLISHABLE_DENY_FILE="$TMP_ROOT/missing" bash "$R/scripts/make-public-tree.sh" "$DEST"
assert_eq 2 "$RC" "a deny file that does not exist is an error"

t_summary
