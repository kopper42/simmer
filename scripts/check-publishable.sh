#!/usr/bin/env bash
# Fails when the files of the repository contain text of one particular site or machine: names
# of a home network, absolute paths of somebody's home directory, or anything listed in the
# deny file. Run before publishing and by scripts/test-scripts.sh.
#
# Usage: scripts/check-publishable.sh [--skip PATH]... [--no-default-skips] [--deny-file FILE]
#
#   --skip PATH          leave out a file, or a directory and everything below it (path from the
#                        repository root; may be repeated). PUBLISHABLE_SKIP adds more, separated
#                        by spaces or colons.
#   --no-default-skips   check the files listed in DEFAULT_SKIPS below too
#   --deny-file FILE     extra patterns (default scripts/publishable-deny.txt, also settable as
#                        PUBLISHABLE_DENY_FILE). One extended regular expression per line, matched
#                        without regard to case; empty lines and lines starting with # are ignored.
#                        The file in the repository holds no patterns: a site keeps its own names
#                        in a file outside the repository and passes it here.
#
# Checked: the files under version control (in a directory that is not a git checkout: every
# file below it except .git, target, dist and node_modules). Binary files are not read.
# Exit status: 0 clean, 1 something found (each place is printed as file:line:text), 2 usage.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"

# Built-in patterns (extended regular expressions, case-insensitive). Keep them generic.
PATTERNS=(
  'home\.arpa'               # the special-use domain of home networks (RFC 8375)
  '/home/[a-z0-9_]'          # an absolute path of somebody's home directory
)

# Files that contain such text on purpose: the history of one installation and of internal
# reviews. They are left out of the public tree (scripts/public-exclude.txt lists them and
# says why), so this list holds only paths from that list.
DEFAULT_SKIPS=(
  docs/DEPLOYMENT_RUNBOOK.md
  docs/SITE_NOTES.md
  docs/BASELINE_VERIFICATION.md
  docs/FIX_VERIFICATION.md
  docs/PLAN_STATUS.md
  docs/REVIEW_CORRECTNESS.md
  docs/REVIEW_SECURITY.md
  docs/PARSER_EVALUATION.md
  docs/UI_NOTES.md
  docs/reviews
  docs/PUBLISH_CHECKLIST.md
)

skips=()
default_skips=yes
deny_file="${PUBLISHABLE_DENY_FILE:-$root/scripts/publishable-deny.txt}"
while [ $# -gt 0 ]; do
  case "$1" in
    --skip) [ $# -ge 2 ] || { echo "check-publishable: --skip needs a path" >&2; exit 2; }; skips+=("$2"); shift 2 ;;
    --no-default-skips) default_skips=no; shift ;;
    --deny-file) [ $# -ge 2 ] || { echo "check-publishable: --deny-file needs a file" >&2; exit 2; }; deny_file="$2"; shift 2 ;;
    -h|--help) sed -n '2,21p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "check-publishable: unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ "$default_skips" = no ] || skips+=("${DEFAULT_SKIPS[@]}")
if [ -n "${PUBLISHABLE_SKIP:-}" ]; then
  IFS=' :' read -r -a more <<< "$PUBLISHABLE_SKIP"
  skips+=("${more[@]}")
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/check-publishable.XXXXXX")"
trap 'rm -rf "$work"' EXIT
printf '%s\n' "${PATTERNS[@]}" > "$work/patterns"
if [ -f "$deny_file" ]; then
  grep -v -E '^[[:space:]]*(#|$)' "$deny_file" >> "$work/patterns" || true
elif [ "$deny_file" != "$root/scripts/publishable-deny.txt" ]; then
  echo "check-publishable: deny file not found: $deny_file" >&2; exit 2
fi

cd "$root"
if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
  git ls-files -z > "$work/all"
else
  find . \( -name .git -o -name target -o -name dist -o -name node_modules \) -prune -o -type f -print0 \
    | sed -z 's|^\./||' > "$work/all"
fi

skipped() {  # path: is it one of the skips or below one?
  local s
  for s in ${skips[@]+"${skips[@]}"}; do
    s="${s#./}"; s="${s%/}"
    [ -n "$s" ] || continue
    case "$1" in "$s"|"$s"/*) return 0 ;; esac
  done
  return 1
}
: > "$work/files"
count=0
while IFS= read -r -d '' f; do
  skipped "$f" && continue
  [ -f "$f" ] || continue   # deleted in the working tree, or a submodule
  printf '%s\0' "$f" >> "$work/files"
  count=$((count + 1))
done < "$work/all"

rc=0
xargs -0 -r grep -n -I -i -E -f "$work/patterns" -- < "$work/files" > "$work/found" || rc=$?
# grep: 0 found, 1 nothing found; xargs turns any other failure into 123 and above.
if [ -s "$work/found" ]; then
  cat "$work/found"
  echo "check-publishable: FAILED: $(wc -l < "$work/found") place(s) with text of one particular site (patterns: $0 and $deny_file)" >&2
  exit 1
fi
case "$rc" in
  0|1|123) ;;
  *) echo "check-publishable: grep failed (status $rc)" >&2; exit 2 ;;
esac
echo "check-publishable: clean ($count files; skipped: ${skips[*]:-nothing})"
