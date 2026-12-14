#!/bin/bash
# Finds which service settings stop rootless Podman from starting a container
# as quarry. Starts a container that runs only `true`, with no network and no
# capabilities, from the sandbox image: under the services' settings, then
# with each setting left out in turn.
#
#   sudo scripts/bedrock/probe-service.sh QDATA [IMAGE]
#
# Each try is a transient unit, so nothing is installed. Podman's pause
# process is ended before and after each try, so no try inherits another's
# mount namespace. A line ends PASS if the container ran.
set -uo pipefail

qdata=${1:?usage: probe-service.sh QDATA [IMAGE]}
image=${2:-localhost/quarry-polyfetch:1}
[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
uid=$(id -u quarry)
run=/run/user/$uid

# The services' settings, one per entry (scripts/bedrock/service/*.in).
settings=(
  "ProtectHome=tmpfs"
  "BindPaths=/home/quarry $run"
  "BindReadOnlyPaths=/home/quarry-intake"
  "ProtectSystem=strict"
  "ReadWritePaths=/home/quarry $qdata"
  "PrivateTmp=yes"
  "ProtectProc=invisible"
  "ProtectKernelModules=yes"
  "ProtectClock=yes"
  "RestrictRealtime=yes"
  "LockPersonality=yes"
  "UMask=0027"
)
# Settings that only work together with ProtectHome=tmpfs.
needs_home() { [[ $1 == BindPaths=* || $1 == BindReadOnlyPaths=* ]]; }

# Single quotes on purpose: this expands in the bash that systemd-run starts
# as quarry, not here.
# shellcheck disable=SC2016
script='
pidfile=$XDG_RUNTIME_DIR/libpod/tmp/pause.pid
end_pause() { [ -f "$pidfile" ] && kill "$(cat "$pidfile")" 2>/dev/null; sleep 0.3; }
end_pause
podman run --rm --network=none --cap-drop=ALL --security-opt=no-new-privileges "$1" true
status=$?
end_pause
exit $status'

try() { # LABEL SETTING...
  local label=$1 out
  shift
  local args=(--wait --pipe --quiet --collect -p User=quarry -p Group=quarry
    -p WorkingDirectory=/home/quarry -E HOME=/home/quarry -E "XDG_RUNTIME_DIR=$run"
    -E "DBUS_SESSION_BUS_ADDRESS=unix:path=$run/bus" -E PATH=/usr/bin:/bin)
  local s
  for s in "$@"; do args+=(-p "$s"); done
  if out=$(cd / && systemd-run "${args[@]}" bash -c "$script" probe "$image" 2>&1); then
    printf '%-44s PASS\n' "$label"
  else
    printf '%-44s FAIL %s\n' "$label" "$(echo "$out" | grep -iE 'error|denied|not permitted' | head -1 | cut -c1-110)"
  fi
}

try "no settings (plain User=quarry)"
try "all of the services' settings" "${settings[@]}"
for left_out in "${settings[@]}"; do
  rest=()
  for s in "${settings[@]}"; do
    [ "$s" = "$left_out" ] && continue
    # Leaving out ProtectHome leaves out the binds that depend on it.
    if [ "$left_out" = ProtectHome=tmpfs ] && needs_home "$s"; then continue; fi
    rest+=("$s")
  done
  try "all but ${left_out%%=*}" "${rest[@]}"
done
