#!/bin/bash
# Runs when a Quarry service stops, however it stopped: removes the containers
# of runs that ended (they belong to quarry's user manager, so stopping the
# service leaves them), then ends the Podman pause process so the next run
# starts clean.
here=$(dirname "$(readlink -f "$0")")
status=0
"$here/harness" sandbox clean || status=1
"$here/podman-fresh.sh" || status=1
exit "$status"
