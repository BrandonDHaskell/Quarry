# shellcheck shell=bash
# Sourced by the scripts the Quarry services run as quarry. One lock keeps
# them apart: the task service, the queue, the checklist, and Stage 6's
# trials. Each service start ends quarry's Podman pause process, which every
# running container's Podman commands share, so two must never run at once.
# The queue takes the same lock itself (harness queue run).

QUARRY_LOCK=$HOME/.local/state/quarry/queue/queue.lock

# Takes the lock on file descriptor 9, which a program started with exec
# keeps until it ends. Returns 1 if another service holds it.
take_quarry_lock() {
  mkdir -p "$(dirname "$QUARRY_LOCK")"
  exec 9>>"$QUARRY_LOCK"
  flock -n 9
}
