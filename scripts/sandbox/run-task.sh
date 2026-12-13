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
# Takes the task from /home/quarry-intake/tasks/NAME (see stage-task.sh):
# refreshes quarry's mirror of the task's intake repo, makes the read-only
# snapshot of its commit, loads the sandbox image if quarry doesn't have it,
# then runs the harness. The run's log, diff and report are copied to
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

read -r repo commit <"$task_dir/source"
case $repo in
  "$intake"/*.git) ;;
  *) die "the source repo must be an intake repo, not $repo" ;;
esac
case $(basename "$repo") in
  quarry*) die "Quarry is never a target of its own agents" ;;
esac

# The intake repo belongs to the maintainer, so Git refuses to serve it unless
# told it's safe; the setting must reach the process that serves it.
mirror=$HOME/mirrors/$(basename "$repo")
upload_pack="git -c safe.directory=$repo upload-pack"
if [ -d "$mirror" ]; then
  git -C "$mirror" fetch --quiet --prune --upload-pack "$upload_pack"
else
  mkdir -p "$(dirname "$mirror")"
  git clone --quiet --mirror --upload-pack "$upload_pack" "file://$repo" "$mirror"
fi
snap=$("$here/snapshot.sh" "$mirror" "$commit" "$qdata")
grep -qF "\"$snap\"" "$task_dir/task.json" || die "task.json's source must be $snap"
if [ "$slot" != 0 ]; then
  # The harness finds this copy itself, from the source and the slot.
  "$here/snapshot.sh" "$mirror" "$commit" "$qdata" "$((10001 + slot))" >/dev/null
fi

for id_file in "$here"/images/*.id; do
  want=$(cat "$id_file")
  if ! podman image exists "$want"; then
    "$here/load-image.sh" "$(basename "$id_file" .id)"
  fi
done

args=(task run --task "$task_dir/task.json" --slot "$qdata/upper/$slot" --slot-number "$slot"
  --out "$HOME/.local/state/quarry/tasks" --export /home/quarry-export/runs)
if [ -f "$task_dir/replay.json" ]; then
  echo "replay: scripted replies, not the model"
  args+=(--replay "$task_dir/replay.json")
fi
exec "$here/harness" "${args[@]}"
