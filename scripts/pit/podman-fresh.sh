#!/bin/bash
# Ends quarry's rootless Podman "pause" process, if any. Run as quarry, at the
# start and end of every service run.
#
# Every podman command joins the pause process's namespaces, and it outlives
# the service that started it. A pause process left from an earlier run
# keeps that run's mount namespace: its private /tmp and its settings, such
# as a read-only /proc/sys. Ending it makes the next podman command start a
# fresh one in the current run. Run only between runs: one run at a time.
# Refuses (exit 1) while another Quarry service holds the shared lock, so a
# second service can't start beside a running one. after-run.sh, which
# already holds the lock, sets QUARRY_LOCK_HELD.
set -euo pipefail

here=$(dirname "$(readlink -f "$0")")
# lock.sh is checked on its own; CI runs shellcheck without -x.
# shellcheck disable=SC1091
. "$here/lock.sh"
if [ -z "${QUARRY_LOCK_HELD:-}" ] && ! take_quarry_lock; then
  echo "podman-fresh.sh: another Quarry service is running; not starting beside it" >&2
  exit 1
fi

pidfile=${XDG_RUNTIME_DIR:?XDG_RUNTIME_DIR is not set}/libpod/tmp/pause.pid
[ -f "$pidfile" ] || exit 0
pid=$(cat "$pidfile")
[[ $pid =~ ^[0-9]+$ ]] || { echo "podman-fresh.sh: ignoring $pidfile: not a process ID" >&2; exit 0; }
# Only quarry's own pause process: check what the ID names before ending it.
# The file can outlive its process; then there's nothing to end.
owner=$(ps -o user= -p "$pid" 2>/dev/null | tr -d ' ' || true)
command=$(ps -o comm= -p "$pid" 2>/dev/null | tr -d ' ' || true)
case $command in
  catatonit | podman) ;;
  *) exit 0 ;; # gone, or the ID was reused
esac
if [ "$owner" = "$(id -un)" ]; then
  kill "$pid"
  echo "ended the Podman pause process $pid"
fi
