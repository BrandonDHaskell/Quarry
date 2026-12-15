#!/bin/bash
# Stages a recheck: after you accept one diff and commit it, the waiting
# diffs for a task are checked again against that commit, each in a fresh
# container (quarry task recheck). Run as the maintainer.
#
#   scripts/foreman/stage-recheck.sh TASK_FOLDER NAME COMMIT [--known] [--expect FILE] DIFF...
#
# TASK_FOLDER is the task's private folder, as for stage-task.sh. COMMIT is
# the full ID of the commit with the accepted change; it must already be in
# the intake repo (stage-release.sh pushes your checkout's HEAD there). The
# copy's source and task.json are pointed at COMMIT, and the DIFFs (such as
# /home/quarry-export/runs/TASK/RUN/RUN.diff) go in its rechecks/ folder.
# --known says people wrote the diffs, not Qwen, so the session rules only
# record the desktop's state; without it, a recheck refuses to start while
# the desktop is up, as a run that uses Qwen does. --expect gives an answer
# key: each diff's file name and the verdict it must get (an answer key
# checks the checker, so its diffs are known ones). The recheck then fails
# on any other verdict.
#
# Then: sudo systemctl start quarry-task@NAME. Each diff's log, copy and
# report go to /home/quarry-export/runs/TASK/RUN, with "kind": "recheck".
# A diff that no longer applies gets does_not_apply; nothing is fixed
# automatically, so run its task again on the new commit.
set -euo pipefail

usage="usage: stage-recheck.sh TASK_FOLDER NAME COMMIT [--known] [--expect FILE] DIFF..."
from=${1:?$usage}
name=${2:?$usage}
commit=${3:?$usage}
shift 3
known=
expect=
while [ $# -gt 0 ]; do
  case $1 in
    --known) known=1 ;;
    --expect)
      [ $# -ge 2 ] || { echo "$usage" >&2; exit 1; }
      expect=$2
      shift ;;
    *) break ;;
  esac
  shift
done
[ $# -gt 0 ] || { echo "$usage" >&2; exit 1; }

die() { echo "stage-recheck.sh: $*" >&2; exit 1; }
[[ $commit =~ ^[0-9a-f]{40}$ ]] || die "COMMIT must be a full 40-character commit ID"
if [ ! -f "$from/task.json" ] || [ ! -f "$from/source" ]; then
  die "$from is not a task folder"
fi
read -r repo old rest <"$from/source" || true
if [ -z "${repo:-}" ] || [ -z "${old:-}" ] || [ -n "${rest:-}" ]; then
  die "$from/source must be one line: REPO COMMIT"
fi
[[ $old =~ ^[0-9a-f]{40}$ ]] || die "$from/source must name a full commit ID"
grep -qF "/snap/$old\"" "$from/task.json" || die "$from/task.json's source isn't the snapshot of $old"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$from/task.json" "$from/source" "$work/"
cp -r "$from/hidden" "$work/hidden"
[ -d "$from/assay" ] && cp -r "$from/assay" "$work/assay"
sed -i "s|/snap/$old\"|/snap/$commit\"|" "$work/task.json"
echo "$repo $commit" >"$work/source"
mkdir "$work/rechecks"
for diff in "$@"; do
  base=$(basename "$diff")
  [[ $base =~ ^[A-Za-z0-9][A-Za-z0-9._-]*\.diff$ ]] || die "not a diff file name: $base"
  [ -f "$diff" ] || die "no such file: $diff"
  [ ! -e "$work/rechecks/$base" ] || die "two diffs are named $base"
  cp "$diff" "$work/rechecks/$base"
done
[ -z "$known" ] || touch "$work/known-diffs"
if [ -n "$expect" ]; then
  [ -f "$expect" ] || die "no such answer key: $expect"
  cp "$expect" "$work/expected"
fi

"$(dirname "$(readlink -f "$0")")/stage-task.sh" "$work" "$name"
