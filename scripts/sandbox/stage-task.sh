#!/bin/bash
# Puts one task in the intake folder, where quarry-task@NAME.service finds it.
# Run as the maintainer.
#
#   scripts/sandbox/stage-task.sh TASK_FOLDER NAME
#
# TASK_FOLDER holds:
#   task.json    the task file; "@TASK_DIR@" in it becomes the task's intake
#                folder, so "hidden.dir" can be "@TASK_DIR@/hidden"
#   source       one line: an intake repo and a commit, such as
#                /home/quarry-intake/polyfetch.git 457336a...
#   hidden/      the hidden test's files
#   replay.json  optional: scripted replies instead of the model, for checks
#
# Replaces /home/quarry-intake/tasks/NAME. The hidden test is readable by
# quarry, which runs the final check, but never mounted into the agent's
# container.
set -euo pipefail

from=${1:?usage: stage-task.sh TASK_FOLDER NAME}
name=${2:?usage: stage-task.sh TASK_FOLDER NAME}
tasks=/home/quarry-intake/tasks
dest=$tasks/$name

die() { echo "stage-task.sh: $*" >&2; exit 1; }
[[ $name =~ ^[a-z0-9][a-z0-9-]*$ ]] || die "NAME must be lowercase letters, digits and '-'"
[ -f "$from/task.json" ] || die "$from/task.json is missing"
[ -f "$from/source" ] || die "$from/source is missing"
[ -d "$from/hidden" ] || die "$from/hidden/ is missing"
read -r repo commit rest <"$from/source" || true
if [ -z "${repo:-}" ] || [ -z "${commit:-}" ] || [ -n "${rest:-}" ]; then
  die "source must be one line: REPO COMMIT"
fi
case $repo in
  "$(dirname "$tasks")"/*.git) ;;
  *) die "the source repo must be an intake repo, not $repo" ;;
esac
case $(basename "$repo") in
  quarry*) die "Quarry is never a target of its own agents" ;;
esac
git --git-dir="$repo" cat-file -e "$commit^{commit}" 2>/dev/null || die "$repo has no commit $commit"

umask 0027
mkdir -p "$tasks"
rm -rf "$dest"
mkdir "$dest" "$dest/hidden"
sed "s|@TASK_DIR@|$dest|g" "$from/task.json" >"$dest/task.json"
cp "$from/source" "$dest/source"
cp "$from/hidden/"* "$dest/hidden/"
[ -f "$from/replay.json" ] && cp "$from/replay.json" "$dest/replay.json"
chmod -R u=rwX,g=rX,o= "$dest"

wrong=$(find "$dest" \( ! -group quarry-intake -o -perm /g+w,o+rwx \) -printf '%M %g %p\n')
[ -z "$wrong" ] || die "quarry can't read these, or could change them: $wrong"
find "$dest" -type f -printf '%M %g %p\n'
