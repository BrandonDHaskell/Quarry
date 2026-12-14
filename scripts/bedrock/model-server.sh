#!/bin/bash
# Installs the model server as system services, so starting it no longer
# needs the docker group (Stage 3, part 1). The container has no network:
# vLLM listens on a socket file, and a locked-down proxy passes
# 127.0.0.1:8000 to it.
#
#   sudo scripts/bedrock/model-server.sh check
#   sudo scripts/bedrock/model-server.sh install MODELS_DIR OPERATOR
#   sudo scripts/bedrock/model-server.sh uninstall
#
# MODELS_DIR holds Qwen4-35B-A3B-BF16 and -FP8. OPERATOR may then start and
# stop the server without a password, and nothing else: install writes
# /etc/sudoers.d/quarry-vllm, listing each command in full, because a sudoers
# wildcard also matches extra arguments (other units). Afterwards:
#   sudo systemctl start quarry-vllm@bf16.service
#     (or fp8, bf16-trial, fp8-trial, bf16-parallel, fp8-parallel)
#   sudo systemctl stop quarry-vllm@bf16.service
# or scripts/serve-qwen.sh, which calls these. Nothing starts at boot.
set -euo pipefail

action=${1:?usage: model-server.sh check|install MODELS_DIR OPERATOR|uninstall}
[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
here=$(dirname "$(readlink -f "$0")")/model-server
units=(quarry-vllm@.service quarry-vllm-proxy.socket quarry-vllm-proxy.service)
run=/usr/local/libexec/quarry-vllm-run
env=/etc/quarry/vllm.env
name=quarry-vllm
sudoers=/etc/sudoers.d/quarry-vllm
modes=(bf16 fp8 bf16-trial fp8-trial bf16-parallel fp8-parallel)

# One line per command; sudo matches each in full.
write_sudoers() { # OPERATOR FILE
  local mode verb
  {
    echo "# Written by Quarry's scripts/bedrock/model-server.sh: start and stop the model server."
    for mode in "${modes[@]}"; do
      for verb in start stop; do
        echo "$1 ALL=(root) NOPASSWD: /usr/bin/systemctl $verb quarry-vllm@$mode.service"
      done
    done
  } >"$2"
}

running_instance() {
  systemctl list-units --plain --no-legend --state=active 'quarry-vllm@*.service' | awk '{print $1}'
}

check() {
  local fails=0 unit instance listeners network
  pass() { echo "PASS $*"; }
  fail() { echo "FAIL $*"; fails=$((fails + 1)); }
  for unit in "${units[@]}"; do
    if cmp -s "$here/$unit" "/etc/systemd/system/$unit"; then pass "$unit is installed"
    else fail "$unit is missing or differs from the repo"; fi
  done
  if cmp -s "$here/quarry-vllm-run" "$run" && [ "$(stat -c '%U %a' "$run")" = "root 755" ]; then pass "$run is installed, root 755"
  else fail "$run is missing, differs from the repo, or isn't root 755"; fi
  if [ -f "$env" ] && grep -q '^QUARRY_MODELS=/' "$env"; then pass "$env sets QUARRY_MODELS"
  else fail "$env doesn't set QUARRY_MODELS"; fi
  if [ -f "$sudoers" ] && [ "$(stat -c '%U %a' "$sudoers")" = "root 440" ] && visudo -cqf "$sudoers" \
    && ! grep -v '^#' "$sudoers" | grep -qvE '^[a-z_][a-z0-9_-]* ALL=\(root\) NOPASSWD: /usr/bin/systemctl (start|stop) quarry-vllm@(bf16|fp8)(-trial|-parallel)?\.service$'
  then pass "$sudoers is valid and allows only starting and stopping the model server"
  else fail "$sudoers is missing, invalid, or allows more"; fi
  if [ -z "$(systemctl list-unit-files --state=enabled --no-legend 'quarry-vllm*')" ]; then pass "nothing starts at boot"
  else fail "a model server unit is enabled at boot"; fi

  listeners=$(ss -ltnH 'sport = :8000' | awk '{print $4}' | sort -u | tr '\n' ' ')
  case $listeners in
    "") echo "INFO nothing listens on port 8000" ;;
    "127.0.0.1:8000 ") pass "port 8000 listens on 127.0.0.1 only" ;;
    *) fail "port 8000 listens on: $listeners" ;;
  esac

  instance=$(running_instance)
  if [ -z "$instance" ]; then
    if [ -n "$listeners" ]; then fail "port 8000 is open with no model server behind it; stop quarry-vllm-proxy.socket"; fi
    echo "INFO no model server is running; start one and check again to test it"
    return "$fails"
  fi
  echo "INFO running: $instance"
  network=$(docker inspect --format '{{.HostConfig.NetworkMode}}' "$name" 2>/dev/null || true)
  if [ "$network" = none ]; then pass "the container has no network"
  else fail "the container's network is '${network:-unknown}'"; fi
  if docker exec "$name" python3 -c "import socket; socket.create_connection(('1.1.1.1', 443), 5)" >/dev/null 2>&1
  then fail "the container reached 1.1.1.1:443"
  else pass "the container can't reach the internet"; fi
  echo "INFO container CPUs: $(docker inspect --format '{{.HostConfig.CpusetCpus}}' "$name" 2>/dev/null)"
  if curl -s -f -m 10 -o /dev/null http://127.0.0.1:8000/v1/models; then pass "the API answers on 127.0.0.1:8000"
  else echo "INFO the API isn't answering yet; loading takes a few minutes"; fi
  return "$fails"
}

case $action in
  check) check ;;
  install)
    models=${2:?usage: model-server.sh install MODELS_DIR OPERATOR}
    operator=${3:?usage: model-server.sh install MODELS_DIR OPERATOR}
    id "$operator" >/dev/null
    models=$(readlink -f "$models")
    [ -f "$models/Qwen4-35B-A3B-BF16/config.json" ] || { echo "no BF16 model in $models" >&2; exit 1; }
    # The old script's container publishes port 8000, which the socket needs.
    if [ -z "$(running_instance)" ] && [ "$(docker inspect --format '{{.State.Status}}' "$name" 2>/dev/null)" = running ]; then
      echo "$name is running outside the service; stop it first: sudo docker rm -f $name" >&2
      exit 1
    fi
    install -d -m 755 /etc/quarry /usr/local/libexec
    install -m 755 -o root -g root "$here/quarry-vllm-run" "$run"
    for unit in "${units[@]}"; do
      install -m 644 -o root -g root "$here/$unit" "/etc/systemd/system/$unit"
    done
    printf 'QUARRY_MODELS=%s\nQUARRY_VLLM_CPUS=0-3,16-19\n' "$models" >"$env"
    chmod 644 "$env"
    # Checked before it goes in place: a broken sudoers file can lock out sudo.
    staged=$(mktemp)
    write_sudoers "$operator" "$staged"
    visudo -cqf "$staged" || { rm -f "$staged"; echo "the sudoers rule failed visudo; nothing written" >&2; exit 1; }
    install -m 440 -o root -g root "$staged" "$sudoers"
    rm -f "$staged"
    systemctl daemon-reload
    check || true
    ;;
  uninstall)
    systemctl stop 'quarry-vllm@*.service' quarry-vllm-proxy.socket quarry-vllm-proxy.service 2>/dev/null || true
    for unit in "${units[@]}"; do rm -f "/etc/systemd/system/$unit"; done
    rm -f "$run" "$env" "$sudoers"
    systemctl daemon-reload
    echo "removed; the quarry-vllm-cache Docker volume is kept"
    ;;
  *) echo "usage: model-server.sh check|install MODELS_DIR OPERATOR|uninstall" >&2; exit 1 ;;
esac
