#!/bin/bash
# Stages a comparison of runs with and without the `symbol` tool, for the
# queue. Run as the maintainer.
#
#   scripts/foreman/stage-compare.sh NAME ROUNDS TASK_FOLDER...
#   scripts/foreman/stage-compare.sh --without-only NAME ROUNDS TASK_FOLDER...
#
# The second form stages only the runs without the tool, to compare a new
# release with an earlier comparison's runs (compare.py --earlier).
#
# In each round, every task runs once with the tool and once without. Which
# goes first alternates, so nothing that changes during the night, such as the
# GPU's temperature, favours one side. Run the queue one at a time
# (quarry-queue@1), so runs don't slow each other. Then:
#
#   python3 -I scripts/foreman/compare.py NAME
#
# Runs are named NAME-rROUND-tTASK-ORDER-with or -without; the queue runs them
# in that order. A name can't be used twice.
set -euo pipefail

usage="usage: stage-compare.sh [--without-only] NAME ROUNDS TASK_FOLDER..."
die() { echo "stage-compare.sh: $*" >&2; exit 1; }
sides=2
if [ "${1:-}" = --without-only ]; then sides=1; shift; fi
name=${1:?$usage}
rounds=${2:?$usage}
shift 2
[ $# -ge 1 ] || die "$usage"
[[ $name =~ ^[a-z0-9]+$ ]] || die "NAME must be lowercase letters and digits"
[[ $rounds =~ ^[1-9][0-9]?$ ]] || die "ROUNDS must be 1 to 99"
[ $# -le 9 ] || die "at most 9 tasks"
here=$(dirname "$(readlink -f "$0")")
queue=${QUARRY_QUEUE:-/home/quarry-intake/queue}
stage=${QUARRY_STAGE_TASK:-$here/stage-task.sh}
for old in "$queue/$name"-r*; do
  [ ! -e "$old" ] || die "$name is already staged; use a new name"
done
for task in "$@"; do
  [ "$sides" = 1 ] || [ -f "$task/symbol.tar" ] || die "$task has no symbol.tar; make it with: quarry task index"
  [ ! -f "$task/replay.json" ] || die "$task is a replay, not a task for Qwen"
done

for ((round = 1; round <= rounds; round++)); do
  number=0
  for task in "$@"; do
    number=$((number + 1))
    # Alternates by round, and from task to task within one.
    order=(with without)
    if (((round + number) % 2)); then order=(without with); fi
    if [ "$sides" = 1 ]; then order=(without); fi
    for ((place = 0; place < sides; place++)); do
      side=${order[$place]}
      run=$(printf '%s-r%02d-t%d-%d-%s' "$name" "$round" "$number" "$((place + 1))" "$side")
      extra=()
      if [ "$side" = without ]; then extra=(--without-symbol); fi
      "$stage" "$task" "$run" --queue "${extra[@]}" >/dev/null
    done
  done
done
echo "staged $((rounds * $# * sides)) runs of $# task(s), named $name-r*"
