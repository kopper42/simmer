#!/usr/bin/env bash
# Tests of backup-recipes-repo.sh against a throwaway bare repository.
set -euo pipefail
. "$(dirname "$0")/testlib.sh"

W="$TMP_ROOT/backup"
mkdir -p "$W"
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
git init -q --bare -b main "$W/origin.git"
git clone -q "$W/origin.git" "$W/work" 2>/dev/null
commit() { echo "$1" > "$W/work/$1.cook"; git -C "$W/work" add -A; git -C "$W/work" commit -qm "add $1"; git -C "$W/work" push -q origin HEAD:main 2>/dev/null; }
commit garlic-pasta
# a binary picture file (docs/IMAGES.md) travels in the backup byte for byte
mkdir -p "$W/work/images/ab" && cp "$REPO_ROOT/tests/fixtures/images/a.jpg" "$W/work/images/ab/picture.jpg"
git -C "$W/work" add -A && git -C "$W/work" commit -qm "add a picture" && git -C "$W/work" push -q origin HEAD:main 2>/dev/null
BACKUP="$SCRIPTS/backup-recipes-repo.sh"
DEST="$W/dest"
OUT="$W/out"
nbundles() { find "$DEST/bundles" -name '*.bundle' | wc -l; }

t_begin "arguments"
run_capture "$OUT" "$BACKUP" --dest "$DEST"
assert_eq 1 "$RC" "refuses without --repo-url"
run_capture "$OUT" "$BACKUP" --repo-url "file://$W/origin.git" --dest "$DEST" --ssh-key /nonexistent
assert_eq 1 "$RC" "refuses an ssh key without a pinned known_hosts file"

t_begin "first run"
run_capture "$OUT" "$BACKUP" --repo-url "file://$W/origin.git" --dest "$DEST" --keep 2
assert_eq 0 "$RC" "backup succeeds"
assert_true "mirror created" test -d "$DEST/mirror.git"
assert_eq 1 "$(nbundles)" "one bundle"
b="$(find "$DEST/bundles" -name '*.bundle')"
assert_true "bundle checksum file valid" bash -c "cd '$DEST/bundles' && sha256sum --quiet -c '$(basename "$b").sha256'"
git clone -q "$b" "$W/restored" 2>/dev/null
assert_eq "$(git -C "$W/work" rev-parse HEAD)" "$(git -C "$W/restored" rev-parse HEAD)" "clone from the bundle has the same head"
assert_true "restored files present" test -f "$W/restored/garlic-pasta.cook"
assert_true "picture restored byte for byte" cmp -s "$REPO_ROOT/tests/fixtures/images/a.jpg" "$W/restored/images/ab/picture.jpg"
assert_true "LAST_OK written" test -s "$DEST/LAST_OK"

t_begin "unchanged"
run_capture "$OUT" "$BACKUP" --repo-url "file://$W/origin.git" --dest "$DEST" --keep 2
assert_eq 0 "$RC" "second run succeeds"
assert_contains "$OUT" "unchanged" "no new bundle when nothing changed"
assert_eq 1 "$(nbundles)" "still one bundle"

t_begin "rotation"
commit timer-test
sleep 1
run_capture "$OUT" "$BACKUP" --repo-url "file://$W/origin.git" --dest "$DEST" --keep 2
assert_eq 2 "$(nbundles)" "new commit -> second bundle"
commit countdown-test
sleep 1
run_capture "$OUT" "$BACKUP" --repo-url "file://$W/origin.git" --dest "$DEST" --keep 2
assert_eq 0 "$RC" "third run succeeds"
assert_eq 2 "$(nbundles)" "rotation keeps 2 bundles"
assert_eq 2 "$(find "$DEST/bundles" -name '*.sha256' | wc -l)" "sidecar files rotated too"
newest="$(find "$DEST/bundles" -name '*.bundle' | sort | tail -n 1)"
rm -rf "$W/restored2"; git clone -q "$newest" "$W/restored2" 2>/dev/null
assert_true "newest bundle has the newest recipe" test -f "$W/restored2/countdown-test.cook"
assert_eq "$(git -C "$W/work" rev-parse HEAD)" "$(git -C "$DEST/mirror.git" rev-parse main)" "mirror is up to date"

t_begin "history rewrite"
git -C "$W/work" reset -q --hard HEAD~1
git -C "$W/work" push -q -f origin HEAD:main 2>/dev/null
sleep 1
run_capture "$OUT" "$BACKUP" --repo-url "file://$W/origin.git" --dest "$DEST" --keep 3
assert_eq 0 "$RC" "backup after a force-push succeeds"
prev_bundle="$(find "$DEST/bundles" -name '*.bundle' | sort | tail -n 2 | head -n 1)"
rm -rf "$W/restored3"; git clone -q "$prev_bundle" "$W/restored3" 2>/dev/null
assert_true "the bundle before the rewrite still has the removed commit" test -f "$W/restored3/countdown-test.cook"

t_begin "unreachable"
run_capture "$OUT" "$BACKUP" --repo-url "file://$W/missing.git" --dest "$W/dest2"
assert_false "fails when the repository is unreachable" test "$RC" = 0

t_summary
