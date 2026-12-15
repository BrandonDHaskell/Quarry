#!/bin/bash
# Gets one staged task ready to run in a slot, as quarry: refreshes quarry's
# mirror of the task's intake repo, makes the read-only snapshot of its
# commit, or of the task's prepared build (and the slot's own copy for slots 1 to 3), and loads the sandbox
# images quarry doesn't have. Called by run-task.sh and by the queue.
#
#   prepare-task.sh TASK_DIR SLOT
#
# TASK_DIR is a folder staged by stage-task.sh. QDATA, quarry's btrfs folder,
# comes from the service. Each step is named on standard error, and a step
# that fails says which it was: the queue puts these lines in its journal.
set -euo pipefail

task_dir=${1:?usage: prepare-task.sh TASK_DIR SLOT}
slot=${2:?usage: prepare-task.sh TASK_DIR SLOT}
qdata=${QDATA:?QDATA is not set}
here=$(dirname "$(readlink -f "$0")")
intake=/home/quarry-intake

die() { echo "prepare-task.sh: $*" >&2; exit 1; }
say() { echo "prepare-task.sh: $*" >&2; }
step="checking the task folder"
trap 'echo "prepare-task.sh: failed while $step" >&2' ERR
case $task_dir in
  "$intake"/tasks/* | "$intake"/queue/*) ;;
  *) die "the task must be in $intake/tasks or $intake/queue, not $task_dir" ;;
esac
[[ $(basename "$task_dir") =~ ^[a-z0-9][a-z0-9-]*$ ]] || die "bad task folder: $task_dir"
[[ $slot =~ ^[0-3]$ ]] || die "bad slot: $slot (0 to 3)"
[ -f "$task_dir/task.json" ] || die "no task.json in $task_dir"

read -r repo commit <"$task_dir/source"
case $repo in
  "$intake"/prepared/*.tar) ;;
  "$intake"/*.git) ;;
  *) die "the source must be an intake repo or a prepared build, not $repo" ;;
esac
case $(basename "$repo") in
  quarry*) die "Quarry is never a target of its own agents" ;;
esac

if [[ $repo == *.tar ]]; then
  source=$repo
else
  # The intake repo belongs to the maintainer, so Git refuses to serve it
  # unless told it's safe; the setting must reach the process that serves it.
  source=$HOME/mirrors/$(basename "$repo")
  upload_pack="git -c safe.directory=$repo upload-pack"
  if [ -d "$source" ]; then
    step="fetching $repo into $source"
    git -C "$source" fetch --quiet --prune --upload-pack "$upload_pack"
  else
    step="cloning $repo into $source"
    mkdir -p "$(dirname "$source")"
    git clone --quiet --mirror --upload-pack "$upload_pack" "file://$repo" "$source"
  fi
  say "mirror $source is up to date"
fi
step="making the snapshot of $commit"
snap=$("$here/snapshot.sh" "$source" "$commit" "$qdata")
grep -qF "\"$snap\"" "$task_dir/task.json" || die "task.json's source must be $snap"
if [ "$slot" != 0 ]; then
  # The harness finds this copy itself, from the source and the slot.
  step="making slot $slot's copy of $snap"
  "$here/snapshot.sh" "$source" "$commit" "$qdata" "$((10001 + slot))" >/dev/null
fi

step="loading the release's images"
"$here/load-image.sh" --missing >&2
say "$(basename "$task_dir") is ready for slot $slot"
