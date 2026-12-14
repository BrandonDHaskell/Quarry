#!/bin/bash
# Installs the system services that run Quarry's work as quarry, so nobody
# logs in as quarry (Stage 3, part 4).
#
#   sudo scripts/bedrock/task-service.sh check QDATA
#   sudo scripts/bedrock/task-service.sh install QDATA
#   sudo scripts/bedrock/task-service.sh containers   quarry's sandbox containers
#   sudo scripts/bedrock/task-service.sh uninstall
#
# QDATA is quarry's btrfs folder. install writes quarry-task@.service (one
# start runs one task: sudo systemctl start quarry-task@NAME),
# quarry-queue@.service (the task queue, JOBS agents at once: sudo systemctl
# start quarry-queue@JOBS) and quarry-verify.service (the runbook's
# checklist) from the templates in scripts/bedrock/service/. None starts at
# boot, and a shared lock keeps them from running together. Both run what
# scripts/bedrock/stage-release.sh put in /home/quarry-intake/release.
set -euo pipefail

action=${1:?usage: task-service.sh check|install QDATA | containers | uninstall}
[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
here=$(dirname "$(readlink -f "$0")")/service
units=(quarry-task@.service quarry-queue@.service quarry-verify.service)
release=/home/quarry-intake/release
uid=$(id -u quarry)

render() { # UNIT QDATA
  sed -e "s|@QUARRY_UID@|$uid|g" -e "s|@QDATA@|$2|g" "$here/$1.in"
}

check() {
  local qdata=$1 fails=0 unit
  pass() { echo "PASS $*"; }
  fail() { echo "FAIL $*"; fails=$((fails + 1)); }
  for unit in "${units[@]}"; do
    if render "$unit" "$qdata" | cmp -s - "/etc/systemd/system/$unit"; then pass "$unit is installed"
    else fail "$unit is missing or differs from the repo"; fi
  done
  if [ -z "$(systemctl list-unit-files --state=enabled --no-legend 'quarry-task@*' 'quarry-queue@*' 'quarry-verify*')" ]; then
    pass "nothing starts at boot"
  else fail "a Quarry service is enabled at boot"; fi
  if systemd-analyze verify /etc/systemd/system/quarry-verify.service >/dev/null 2>&1; then
    pass "systemd accepts the units"
  else fail "systemd-analyze verify: $(systemd-analyze verify /etc/systemd/system/quarry-verify.service 2>&1 | head -3 | tr '\n' ' ')"; fi
  if [ "$(systemctl show -P User quarry-verify.service)" = quarry ]; then pass "the services run as quarry"
  else fail "the services don't run as quarry"; fi
  if [ "$(loginctl show-user quarry -P Linger 2>/dev/null)" = yes ]; then pass "quarry's user manager stays up (linger)"
  else fail "quarry isn't lingering, so its user manager may be missing"; fi
  if [ -x "$release/quarry" ] && [ -f "$release/release.txt" ]; then
    pass "release: $(head -2 "$release/release.txt" | tr '\n' ' ')"
  else fail "no release in $release; run scripts/bedrock/stage-release.sh"; fi
  echo "INFO exposure: $(systemd-analyze security quarry-verify.service 2>/dev/null | tail -1)"
  return "$fails"
}

case $action in
  check) check "${2:?usage: task-service.sh check QDATA}" ;;
  install)
    qdata=${2:?usage: task-service.sh install QDATA}
    [ "$(stat -c %U "$qdata")" = quarry ] || { echo "$qdata must belong to quarry" >&2; exit 1; }
    for unit in "${units[@]}"; do
      render "$unit" "$qdata" >"/etc/systemd/system/$unit"
      chmod 644 "/etc/systemd/system/$unit"
    done
    systemctl daemon-reload
    check "$qdata" || true
    ;;
  containers)
    # As quarry, without a login session, from a folder quarry can enter.
    cd /
    runuser -u quarry -- env XDG_RUNTIME_DIR="/run/user/$uid" \
      podman ps --all --filter label=quarry.sandbox=1 --format '{{.Names}} {{.Status}}'
    ;;
  uninstall)
    systemctl stop 'quarry-task@*.service' 'quarry-queue@*.service' quarry-verify.service 2>/dev/null || true
    for unit in "${units[@]}"; do rm -f "/etc/systemd/system/$unit"; done
    systemctl daemon-reload
    echo "removed; the release in $release and quarry's files are kept"
    ;;
  *) echo "usage: task-service.sh check|install QDATA | containers | uninstall" >&2; exit 1 ;;
esac
