#!/bin/bash
# Runs one task as quarry. quarry-task@NAME.service starts it; nobody logs in.
#
#   run-task.sh NAME[:SLOT]
#
# SLOT is 0 (the default) to 3: the agent runs as container user 10001 + SLOT
# in QDATA/upper/SLOT, on its own copy of the source. Start one at a time:
# each service start ends quarry's Podman pause process, which every running
# container's Podman commands share. Stage 4's queue runs agents together.
#
# Takes the task from /home/quarry-intake/tasks/NAME (see stage-task.sh),
# or a recheck of waiting diffs staged by stage-recheck.sh,
# gets it ready with prepare-task.sh, then runs Quarry, holding the lock
# that keeps Quarry's services apart. The run's log, diff and report are copied to
# /home/quarry-export/runs/NAME/RUN. QDATA, quarry's btrfs folder, comes from
# the service.
set -euo pipefail

arg=${1:?usage: run-task.sh NAME[:SLOT]}
name=${arg%%:*}
slot=0
if [ "$name" != "$arg" ]; then slot=${arg#*:}; fi
qdata=${QDATA:?QDATA is not set}
here=$(dirname "$(readlink -f "$0")")
intake=/home/quarry-intake
task_dir=$intake/tasks/$name

die() { echo "run-task.sh: $*" >&2; exit 1; }
[[ $name =~ ^[a-z0-9][a-z0-9-]*$ ]] || die "bad task name: $name"
[[ $slot =~ ^[0-3]$ ]] || die "bad slot: $slot (0 to 3)"
[ -f "$task_dir/task.json" ] || die "no task $name in $intake/tasks"
cat "$here/release.txt"

# lock.sh is checked on its own; CI runs shellcheck without -x.
# shellcheck disable=SC1091
. "$here/lock.sh"
take_quarry_lock || die "another Quarry service (a task, the queue or the checklist) is running"
"$here/prepare-task.sh" "$task_dir" "$slot"

common=(--task "$task_dir/task.json" --slot "$qdata/upper/$slot" --slot-number "$slot"
  --out "$HOME/.local/state/quarry/tasks" --export /home/quarry-export/runs)
if [ -d "$task_dir/rechecks" ]; then
  # Staged by stage-recheck.sh: only the final check, for each waiting diff.
  args=(task recheck "${common[@]}")
  for diff in "$task_dir"/rechecks/*.diff; do
    [ -f "$diff" ] || die "no diffs in $task_dir/rechecks"
    args+=(--diff "$diff")
  done
  if [ -f "$task_dir/known-diffs" ]; then
    echo "recheck: diffs written by people, not Qwen"
    args+=(--known-diffs)
  fi
  if [ -f "$task_dir/expected" ]; then
    echo "recheck: an answer key; any other verdict fails the run"
    args+=(--expect "$task_dir/expected")
  fi
else
  args=(task run "${common[@]}")
  if [ -f "$task_dir/replay.json" ]; then
    echo "replay: scripted replies, not the model"
    args+=(--replay "$task_dir/replay.json")
  fi
fi
exec "$here/quarry" "${args[@]}"
