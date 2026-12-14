#!/usr/bin/env bash
# Starts and stops the model server, Qwen4-35B-A3B under vLLM. It runs as the
# system service quarry-vllm@MODE, installed by scripts/bedrock/model-server.sh:
# a container with no network, reached on 127.0.0.1:8000 only. Starting and
# stopping use sudo, which model-server.sh allows without a password; logs
# need sudo; status doesn't.
set -euo pipefail

PORT=8000

usage() { echo "usage: $0 start [bf16|fp8] [--trial|--parallel] | stop | logs | status" >&2; exit 2; }

running() {
  systemctl list-units --plain --no-legend --state=active 'quarry-vllm@*.service' | awk '{print $1}'
}

# Loading takes minutes, and until it finishes the port accepts connections
# and then closes them, so wait for the API itself to answer.
wait_ready() {
  local unit=$1 deadline=$((SECONDS + 3600))
  echo "waiting for the model server to load (Ctrl-C stops waiting, not the server)" >&2
  until curl --silent --fail --max-time 5 --output /dev/null "http://127.0.0.1:$PORT/v1/models"; do
    if ! systemctl is-active --quiet "$unit"; then
      echo "the model server stopped; see: $0 logs" >&2
      exit 1
    fi
    if ((SECONDS >= deadline)); then
      echo "the model server is not ready after an hour; see: $0 logs" >&2
      exit 1
    fi
    sleep 5
  done
  echo "ready at http://127.0.0.1:$PORT/v1" >&2
}

start() {
  local precision=bf16 suffix="" arg unit now
  for arg in "$@"; do
    case $arg in
      bf16 | fp8) precision=$arg ;;
      # Trials: 256K tokens and a small KV cache. Chat: all the context that fits.
      --trial) [[ -z $suffix ]] || usage; suffix=-trial ;;
      # Stage 4's agents: four requests at once, 256K tokens each.
      --parallel) [[ -z $suffix ]] || usage; suffix=-parallel ;;
      *) usage ;;
    esac
  done
  unit=quarry-vllm@$precision$suffix.service
  now=$(running)
  if [[ -n $now ]]; then
    echo "$now is already running; use: $0 stop" >&2
    exit 1
  fi
  sudo systemctl start "$unit"
  wait_ready "$unit"
}

case ${1:-} in
  start) shift; start "$@" ;;
  stop)
    # One unit at a time, by full name: the sudo rule allows nothing broader.
    for unit in $(running); do sudo systemctl stop "$unit"; done
    ;;
  logs) sudo journalctl --follow --unit 'quarry-vllm@*.service' ;;
  status)
    systemctl list-units --all --no-pager 'quarry-vllm@*.service' 'quarry-vllm-proxy.*'
    if curl --silent --fail --max-time 5 --output /dev/null "http://127.0.0.1:$PORT/v1/models"; then
      echo "API: answering on 127.0.0.1:$PORT"
    else
      echo "API: not answering on 127.0.0.1:$PORT"
    fi
    ;;
  *) usage ;;
esac
