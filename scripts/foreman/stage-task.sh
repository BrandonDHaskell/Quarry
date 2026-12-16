#!/bin/bash
# Puts one task in the intake folder, where quarry-task@NAME.service finds it,
# or with --queue in the queue folder, where quarry-queue@JOBS.service runs
# it. Run as the maintainer.
#
#   scripts/foreman/stage-task.sh TASK_FOLDER NAME [--queue [--attempts N] [--without-symbol]]
#
# TASK_FOLDER holds:
#   task.json    the task file; "@TASK_DIR@" in it becomes the task's intake
#                folder, so "hidden.dir" can be "@TASK_DIR@/hidden"
#   source       one line: an intake repo and a commit, such as
#                /home/quarry-intake/polyfetch.git 457336a..., or a prepared
#                build and its SHA-256, as stage-prepared.sh prints them
#   hidden/      the hidden test's files
#   symbol.tar   optional: the index for the `symbol` tool, from
#                `quarry task index`
#   replay.json  optional: scripted replies instead of the model, for checks
#
# Replaces /home/quarry-intake/tasks/NAME (or queue/NAME). It also makes
# /home/quarry-intake/control, where queue-stop.sh asks agents to stop. The
# queue skips a task it has already run under that name, so stage a rerun
# under a new name. --attempts N (1 to 8) asks the queue for N attempts at
# the task, each with its own seed and slot; `quarry queue results` lists
# the ones that passed. --without-symbol keeps the `symbol` tool from the
# agent, to compare (see stage-compare.sh). The task is copied into a hidden folder first and
# renamed into place, so a running queue never sees half of it. The hidden
# test is readable by
# quarry, which runs the final check, but never mounted into the agent's
# container.
set -euo pipefail

usage="usage: stage-task.sh TASK_FOLDER NAME [--queue [--attempts N] [--without-symbol]]"
from=${1:?$usage}
name=${2:?$usage}
shift 2
tasks=/home/quarry-intake/tasks
attempts=
without_symbol=
while [ $# -gt 0 ]; do
  case $1 in
    --queue) tasks=/home/quarry-intake/queue ;;
    --attempts)
      [ $# -ge 2 ] || { echo "$usage" >&2; exit 1; }
      attempts=$2
      shift ;;
    --without-symbol) without_symbol=1 ;;
    *) echo "$usage" >&2; exit 1 ;;
  esac
  shift
done
dest=$tasks/$name
staging=$tasks/.$name.staging

die() { echo "stage-task.sh: $*" >&2; exit 1; }
[[ $name =~ ^[a-z0-9][a-z0-9-]*$ ]] || die "NAME must be lowercase letters, digits and '-'"
if [ -n "$attempts" ]; then
  [ "$tasks" = /home/quarry-intake/queue ] || die "--attempts needs --queue"
  [[ $attempts =~ ^[1-8]$ ]] || die "--attempts must be 1 to 8"
fi
if [ -n "$without_symbol" ] && [ "$tasks" != /home/quarry-intake/queue ]; then
  die "--without-symbol needs --queue"
fi
[ -f "$from/task.json" ] || die "$from/task.json is missing"
[ -f "$from/source" ] || die "$from/source is missing"
[ -d "$from/hidden" ] || die "$from/hidden/ is missing"
read -r repo commit rest <"$from/source" || true
if [ -z "${repo:-}" ] || [ -z "${commit:-}" ] || [ -n "${rest:-}" ]; then
  die "source must be one line: REPO COMMIT"
fi
case $repo in
  "$(dirname "$tasks")"/*.git) ;;
  "$(dirname "$tasks")"/prepared/*.tar) ;;
  *) die "the source must be an intake repo or a prepared build, not $repo" ;;
esac
case $(basename "$repo") in
  quarry*) die "Quarry is never a target of its own agents" ;;
esac
case $repo in
  *.tar)
    [ "$(cat "${repo%.tar}.id" 2>/dev/null)" = "$commit" ] || die "$repo isn't staged with SHA-256 $commit"
    grep -qF "/snap/$commit\"" "$from/task.json" || die "task.json's source must end in /snap/$commit" ;;
  *) git --git-dir="$repo" cat-file -e "$commit^{commit}" 2>/dev/null || die "$repo has no commit $commit" ;;
esac

umask 0027
mkdir -p "$tasks" /home/quarry-intake/control
rm -rf "$staging"
mkdir "$staging" "$staging/hidden"
# The paths in task.json are where the folder ends up, not the staging copy.
sed "s|@TASK_DIR@|$dest|g" "$from/task.json" >"$staging/task.json"
cp "$from/source" "$staging/source"
cp "$from/hidden/"* "$staging/hidden/"
# Behaviour tests (assay), which the final check adds after its verdict.
[ -d "$from/assay" ] && cp -r "$from/assay" "$staging/assay"
[ -f "$from/replay.json" ] && cp "$from/replay.json" "$staging/replay.json"
[ -f "$from/symbol.tar" ] && cp "$from/symbol.tar" "$staging/symbol.tar"
[ -n "$without_symbol" ] && touch "$staging/without-symbol"
[ -n "$attempts" ] && echo "$attempts" >"$staging/attempts"
# From stage-recheck.sh: the diffs to recheck, and whether people wrote them.
[ -d "$from/rechecks" ] && cp -r "$from/rechecks" "$staging/rechecks"
[ -f "$from/known-diffs" ] && touch "$staging/known-diffs"
[ -f "$from/expected" ] && cp "$from/expected" "$staging/expected"
chmod -R u=rwX,g=rX,o= "$staging"

wrong=$(find "$staging" \( ! -group quarry-intake -o -perm /g+w,o+rwx \) -printf '%M %g %p\n')
[ -z "$wrong" ] || die "quarry can't read these, or could change them: $wrong"
rm -rf "$dest"
mv -T "$staging" "$dest"
find "$dest" -type f -printf '%M %g %p\n'
