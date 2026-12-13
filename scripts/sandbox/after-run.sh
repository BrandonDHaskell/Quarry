#!/bin/bash
# Runs when a Quarry service stops, however it stopped: removes the containers
# of runs that ended (they belong to quarry's user manager, so stopping the
# service leaves them), then ends the Podman pause process so the next run
# starts clean.
here=$(dirname "$(readlink -f "$0")")
# lock.sh is checked on its own; CI runs shellcheck without -x.
# shellcheck disable=SC1091
. "$here/lock.sh"
# A service that failed to start beside a running one must leave that one's
# containers and pause process alone.
if ! take_quarry_lock; then
  echo "after-run.sh: another Quarry service is running; leaving its containers" >&2
  exit 0
fi
export QUARRY_LOCK_HELD=1
status=0
"$here/harness" sandbox clean || status=1
"$here/podman-fresh.sh" || status=1
exit "$status"
