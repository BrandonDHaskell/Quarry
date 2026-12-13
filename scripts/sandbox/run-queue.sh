#!/bin/bash
# Runs the task queue as quarry, up to JOBS agents at once (1 to 4).
# quarry-queue@JOBS.service starts it; nobody logs in.
#
#   run-queue.sh JOBS
#
# Runs every task folder in /home/quarry-intake/queue (see stage-task.sh
# --queue) in name order, and exits when all have run or the queue stops
# starting tasks. Progress: /home/quarry-export/queue/status.txt. Stop
# requests: /home/quarry-intake/control (see queue-stop.sh). Each run's log,
# diff and report are copied to /home/quarry-export/runs/NAME/RUN. QDATA,
# quarry's btrfs folder, comes from the service.
set -euo pipefail

jobs=${1:?usage: run-queue.sh JOBS}
qdata=${QDATA:?QDATA is not set}
here=$(dirname "$(readlink -f "$0")")
[[ $jobs =~ ^[1-4]$ ]] || { echo "run-queue.sh: JOBS must be 1 to 4, not $jobs" >&2; exit 1; }
cat "$here/release.txt"

# The harness takes the shared service lock itself (see lock.sh).
exec "$here/harness" queue run \
  --intake /home/quarry-intake/queue \
  --control /home/quarry-intake/control \
  --slots "$qdata/upper" \
  --jobs "$jobs" \
  --out "$HOME/.local/state/quarry/tasks" \
  --export /home/quarry-export/runs \
  --status /home/quarry-export/queue \
  --prepare "$here/prepare-task.sh"
