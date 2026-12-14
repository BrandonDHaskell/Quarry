#!/bin/bash
# Removes the maintainer's account from the docker group, whose members
# control a root daemon without a password (Stage 3, part 1). Docker itself
# stays; afterwards it needs sudo.
#
#   sudo scripts/bedrock/docker-group.sh check OPERATOR
#   sudo scripts/bedrock/docker-group.sh apply OPERATOR
#   sudo scripts/bedrock/docker-group.sh undo OPERATOR
#
# Sessions already open keep the old access, so reboot after apply.
set -euo pipefail

action=${1:?usage: docker-group.sh check|apply|undo OPERATOR}
operator=${2:?usage: docker-group.sh check|apply|undo OPERATOR}
[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
id "$operator" >/dev/null

check() {
  local fails=0 members
  members=$(getent group docker | cut -d: -f4)
  if id -nG "$operator" | tr ' ' '\n' | grep -qx docker; then echo "FAIL $operator is in the docker group"; fails=1
  else echo "PASS $operator isn't in the docker group"; fi
  if [ -z "$members" ]; then echo "PASS the docker group has no members"
  else echo "FAIL the docker group's members: $members"; fails=1; fi
  if [ "$(stat -c '%U:%G %a' /var/run/docker.sock)" = "root:docker 660" ]; then echo "PASS docker.sock is root:docker 660"
  else echo "FAIL docker.sock is $(stat -c '%U:%G %a' /var/run/docker.sock)"; fails=1; fi
  if runuser -u "$operator" -- docker ps >/dev/null 2>&1; then echo "FAIL $operator can use Docker without sudo"; fails=1
  else echo "PASS $operator can't use Docker without sudo (new sessions)"; fi
  return "$fails"
}

case $action in
  check) check ;;
  apply)
    gpasswd -d "$operator" docker || true
    check || true
    echo "reboot now: sessions already open keep the docker group"
    ;;
  undo)
    usermod -aG docker "$operator"
    echo "$operator is back in the docker group, from the next login"
    ;;
  *) echo "usage: docker-group.sh check|apply|undo OPERATOR" >&2; exit 1 ;;
esac
