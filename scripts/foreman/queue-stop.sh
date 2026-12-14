#!/bin/bash
# Asks the queue to stop one agent, or all of them. Run as the maintainer.
#
#   scripts/foreman/queue-stop.sh RUN    one run, as status.txt names it
#   scripts/foreman/queue-stop.sh all    every agent, and start nothing new
#
# The agent is told to stop and report where it got to, and gets two more
# requests to call finish. One still running ten minutes later is ended and
# its containers removed. Any diff it leaves still goes through the final
# check. To stop at once instead: sudo systemctl stop 'quarry-queue@*'.
set -euo pipefail

target=${1:?usage: queue-stop.sh RUN|all}
control=/home/quarry-intake/control
if [ "$target" != all ] && ! [[ $target =~ ^[0-9]{8}T[0-9]{6}Z-[0-9]+(-[0-9]+)?-s[0-3]$ ]]; then
  echo "queue-stop.sh: not a run ID: $target" >&2
  exit 1
fi
umask 0027
mkdir -p "$control"
# The queue compares the file's time with its own start, so touch it anew.
rm -f "$control/stop-$target"
touch "$control/stop-$target"
echo "asked: stop-$target (see /home/quarry-export/queue/status.txt)"
