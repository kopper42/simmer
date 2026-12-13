#!/usr/bin/env bash
# Write the tree for the public repository into an empty directory: the files under version
# control at HEAD, without the paths listed in scripts/public-exclude.txt, and with no git
# history. Then check the result. Nothing is published: this script does not run `git init`,
# adds no remote and pushes nothing. docs/RELEASING.md, "Making a release", has
# the steps that follow.
#
# Usage: scripts/make-public-tree.sh [--strict] DEST
#
#   DEST       a directory that does not exist yet, or is empty
#   --strict   also fail when a file that is not a document (a code comment, a script) names
#              a path that was left out; without it such places are only listed
#
# Environment:
#   PUBLISHABLE_DENY_FILE   a file of extra patterns for scripts/check-publishable.sh (a site's
#                           own names, kept outside the repository)
#   PUBLIC_EXCLUDE_FILE     another list than scripts/public-exclude.txt
#
# Checks, all on the files in DEST:
#   1. scripts/check-publishable.sh --no-default-skips (with --deny-file when
#      PUBLISHABLE_DENY_FILE is set): no names or paths of one particular site.
#   2. Every relative link in a Markdown file points at a file or directory that exists.
#   3. No Markdown file names a path that was left out. Other files (code comments, scripts)
#      are listed, and refused with --strict. Two files name the left-out paths on purpose and
#      are not counted: scripts/check-publishable.sh and its test (see names_on_purpose below).
# The list of left-out paths itself is not copied: it would name them.
#
# The tree is made from HEAD: changes that are not committed are not in it (a warning says so).
# Exit status: 0 the tree is written and clean, 1 a check failed (the tree is left in DEST to
# look at), 2 usage or a tree that could not be written.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
me="make-public-tree"
die() { echo "$me: $*" >&2; exit 2; }

strict=no
dest=""
while [ $# -gt 0 ]; do
  case "$1" in
    --strict) strict=yes; shift ;;
    -h|--help) sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    -*) die "unknown argument: $1" ;;
    *) [ -z "$dest" ] || die "only one DEST"; dest="$1"; shift ;;
  esac
done
[ -n "$dest" ] || die "usage: scripts/make-public-tree.sh [--strict] DEST"

exclude_file="${PUBLIC_EXCLUDE_FILE:-$root/scripts/public-exclude.txt}"
[ -f "$exclude_file" ] || die "no list of left-out paths: $exclude_file"
git -C "$root" rev-parse --verify -q HEAD >/dev/null 2>&1 || die "$root is not a git checkout with a commit"
if [ -n "${PUBLISHABLE_DENY_FILE:-}" ] && [ ! -f "$PUBLISHABLE_DENY_FILE" ]; then
  die "PUBLISHABLE_DENY_FILE names no file: $PUBLISHABLE_DENY_FILE"
fi

if [ -e "$dest" ]; then
  [ -d "$dest" ] || die "DEST is not a directory: $dest"
  [ -z "$(ls -A "$dest")" ] || die "DEST is not empty: $dest"
else
  mkdir -p "$dest"
fi
dest="$(cd "$dest" && pwd)"

if [ -n "$(git -C "$root" status --porcelain 2>/dev/null)" ]; then
  echo "$me: WARNING: the checkout has changes that are not committed; the tree is made from HEAD without them" >&2
fi

# The left-out paths: one per line, without comments, empty lines, "./" and a trailing "/".
excluded=()
while IFS= read -r line; do
  line="${line%%#*}"
  line="$(printf '%s' "$line" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//; s|^\./||; s|/$||')"
  [ -n "$line" ] || continue
  case "$line" in /*|..|../*|*/../*|*/..) die "$exclude_file: not a path inside the repository: $line" ;; esac
  excluded+=("$line")
done < "$exclude_file"

git -C "$root" archive --format=tar HEAD | tar -x -C "$dest"

removed=0
for p in ${excluded[@]+"${excluded[@]}"}; do
  if [ -e "$dest/$p" ] || [ -L "$dest/$p" ]; then
    rm -rf -- "${dest:?}/$p"
    removed=$((removed + 1))
  else
    echo "$me: note: $p is in the list but not in HEAD" >&2
  fi
done
# The list itself names what was left out.
case "$exclude_file" in "$root"/*) rm -f -- "$dest/${exclude_file#"$root"/}" ;; esac
[ ! -e "$dest/.git" ] || die "a .git entry ended up in $dest"

failed=0
cd "$dest"

echo "== no names or paths of one particular site"
check=(bash "$dest/scripts/check-publishable.sh" --no-default-skips)
[ -z "${PUBLISHABLE_DENY_FILE:-}" ] || check+=(--deny-file "$PUBLISHABLE_DENY_FILE")
if [ -f "$dest/scripts/check-publishable.sh" ]; then
  # DEST may lie inside a git checkout (a build directory of this one, say). The check reads
  # "the files under version control" when it finds a checkout, which would then be none of
  # the files in DEST: stop git from looking above DEST, so that every file is read.
  env -u PUBLISHABLE_SKIP GIT_CEILING_DIRECTORIES="$(dirname "$dest")" "${check[@]}" | tee "$dest/.check.tmp" || failed=1
  if grep -q 'clean (0 files' "$dest/.check.tmp"; then
    echo "$me: FAILED: the publishable check read no file" >&2; failed=1
  fi
  rm -f "$dest/.check.tmp"
else
  echo "$me: FAILED: scripts/check-publishable.sh is not in the tree" >&2; failed=1
fi

echo "== links in the documents"
broken=0
while IFS= read -r -d '' md; do
  md="${md#./}"
  dir="$(dirname "$md")"
  while IFS= read -r target; do
    target="${target#](}"; target="${target%)}"
    target="${target%% *}"                       # drop a link title
    target="${target#<}"; target="${target%>}"
    case "$target" in ""|\#*|*://*|mailto:*) continue ;; esac
    path="${target%%#*}"; path="${path%%\?*}"
    [ -n "$path" ] || continue
    case "$path" in /*) continue ;; esac          # not a file of the repository
    if [ ! -e "$dir/$path" ]; then
      echo "$md: link to a file that is not in the public tree: $target"
      broken=$((broken + 1))
    fi
  done < <(grep -o ']([^)]*)' "$md" || true)
done < <(find . -name '*.md' -type f -print0)
if [ "$broken" -gt 0 ]; then
  echo "$me: FAILED: $broken link(s) in Markdown files point at nothing" >&2; failed=1
else
  echo "links: clean"
fi

echo "== no mention of a left-out path"
: > "$dest/.mentions.tmp"
for p in ${excluded[@]+"${excluded[@]}"}; do
  grep -r -n -I -F -e "$p" . --exclude=.mentions.tmp >> "$dest/.mentions.tmp" 2>/dev/null || true
  case "$p" in
    *.md) b="$(basename "$p")"
          # the bare file name too, as documents name each other; lines already found are skipped
          grep -r -n -I -F -w -e "$b" . --exclude=.mentions.tmp 2>/dev/null | grep -v -F -e "$p" >> "$dest/.mentions.tmp" || true ;;
  esac
done
# Files that name the left-out paths on purpose: the publishable check lists them as the paths
# it skips in this repository, and its test moves a file to one of them.
names_on_purpose=(scripts/check-publishable.sh scripts/tests/publishable.test.sh)
sort -u "$dest/.mentions.tmp" | sed 's|^\./||' > "$dest/.mentions.all.tmp"
: > "$dest/.mentions.sorted.tmp"
while IFS= read -r line; do
  skip=no
  for f in "${names_on_purpose[@]}"; do
    case "$line" in "$f":*) skip=yes ;; esac
  done
  [ "$skip" = yes ] || printf '%s\n' "$line" >> "$dest/.mentions.sorted.tmp"
done < "$dest/.mentions.all.tmp"
in_docs="$(grep -c -E '^[^:]*\.md:' "$dest/.mentions.sorted.tmp" || true)"
elsewhere="$(grep -c -v -E '^[^:]*\.md:' "$dest/.mentions.sorted.tmp" || true)"
if [ "$in_docs" -gt 0 ]; then
  grep -E '^[^:]*\.md:' "$dest/.mentions.sorted.tmp" | cut -c1-200
  echo "$me: FAILED: $in_docs place(s) in Markdown files name a path that is left out" >&2; failed=1
fi
if [ "$elsewhere" -gt 0 ]; then
  if [ "$strict" = yes ]; then
    grep -v -E '^[^:]*\.md:' "$dest/.mentions.sorted.tmp" | cut -c1-200
    echo "$me: FAILED (--strict): $elsewhere place(s) in other files name a path that is left out" >&2; failed=1
  else
    echo "note: $elsewhere place(s) in files that are not documents (comments in code, scripts) name a left-out path:"
    grep -v -E '^[^:]*\.md:' "$dest/.mentions.sorted.tmp" | cut -d: -f1 | sort | uniq -c | sed 's/^/    /'
    echo "note: --strict lists each place and fails on them"
  fi
fi
[ "$in_docs" -gt 0 ] || [ "$elsewhere" -gt 0 ] || echo "mentions: none"
rm -f "$dest/.mentions.tmp" "$dest/.mentions.all.tmp" "$dest/.mentions.sorted.tmp"

files="$(find . -type f | wc -l)"
if [ "$failed" != 0 ]; then
  echo "$me: FAILED: the tree in $dest is not ready to publish (see above)" >&2
  exit 1
fi
echo "$me: wrote $files files to $dest from commit $(git -C "$root" rev-parse --short=12 HEAD) ($removed listed path(s) left out)"
echo "$me: nothing was published. Next: docs/RELEASING.md, \"Making a release\", step 3."
