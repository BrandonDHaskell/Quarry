#!/usr/bin/env bash
# Serve Qwen4-35B-A3B with vLLM on loopback, for model testing only.
# Measured trials use the root-managed unit described in the isolation runbook.
set -euo pipefail

NAME=quarry-vllm
MODELS=${QUARRY_MODELS:-$HOME/models}
PORT=${QUARRY_VLLM_PORT:-8000}
# vllm/vllm-openai:qwen4, pinned: Qwen4 needs vLLM >= 0.36, which is unreleased.
IMAGE=${QUARRY_VLLM_IMAGE:-vllm/vllm-openai@sha256:63a160daa7b2c7eac713d2097c6d84d52d4ccf9a935788acdd610a563d39d286}

usage() { echo "usage: $0 start [bf16|fp8] [--trial] | stop | logs | status" >&2; exit 2; }

state() { docker inspect --format '{{.State.Status}}' "$NAME" 2>/dev/null || true; }

# Loading takes minutes, and until it finishes Docker accepts connections on the
# port and then resets them, so wait for the API itself to answer.
wait_ready() {
  local deadline=$((SECONDS + 3600)) now
  echo "waiting for the model server to load (Ctrl-C stops waiting, not the server)" >&2
  until curl --silent --fail --max-time 5 --output /dev/null "http://127.0.0.1:$PORT/v1/models"; do
    now=$(state)
    if [[ $now != running ]]; then
      echo "the model server stopped (${now:-removed}); see: $0 logs" >&2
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
  local precision=bf16 dir arg
  # Chat: all the context that fits, up to the model's 1M tokens.
  local context=(--max-model-len auto)
  for arg in "$@"; do
    case $arg in
      bf16 | fp8) precision=$arg ;;
      # Trials: 256K tokens, with a 6 GiB KV cache (256K needs about 5.3 GiB).
      --trial) context=(--max-model-len 262144 --kv-cache-memory-bytes 6G) ;;
      *) usage ;;
    esac
  done
  case $precision in
    bf16) dir=Qwen4-35B-A3B-BF16 ;;
    fp8) dir=Qwen4-35B-A3B-FP8 ;;
  esac
  [[ -f $MODELS/$dir/config.json ]] || { echo "no model at $MODELS/$dir" >&2; exit 1; }

  case $(state) in
    "") ;;
    running) echo "$NAME is already running; use: $0 stop" >&2; exit 1 ;;
    # A stopped container from an earlier start would block the name. Its logs
    # are kept until this point so a failed start can still be read.
    *) docker rm "$NAME" >/dev/null ;;
  esac

  # No --rm, so the logs of a failed start survive until the next start or stop.
  # PYTORCH_ALLOC_CONF stops PyTorch rounding the 38 GB host-memory n-gram table
  # up to 64 GB (it rounds pinned allocations to a power of two by default).
  # The published port must stay on 127.0.0.1: Docker bypasses host input rules.
  docker run -d --name "$NAME" \
    --gpus all --shm-size=8g \
    --cap-drop=ALL --security-opt=no-new-privileges \
    -p "127.0.0.1:$PORT:8000" \
    -v "$MODELS/$dir:/model:ro" \
    -v quarry-vllm-cache:/root/.cache \
    -e HF_HUB_OFFLINE=1 -e VLLM_NO_USAGE_STATS=1 \
    -e PYTORCH_ALLOC_CONF=pinned_max_round_threshold_mb:1024 \
    -e VLLM_USE_RUST_FRONTEND=1 -e VLLM_ENGINE_READY_TIMEOUT_S=3600 \
    "$IMAGE" /model \
    --served-model-name "qwen4-$precision" \
    --trust-remote-code \
    "${context[@]}" --max-num-seqs 1 \
    --enable-prefix-caching \
    --disable-flashinfer-autotune \
    --enable-auto-tool-choice --tool-call-parser qwen4 --reasoning-parser qwen4
  wait_ready
}

case ${1:-} in
  start) shift; start "$@" ;;
  stop) docker rm -f "$NAME" ;;
  logs) docker logs -f "$NAME" ;;
  status) docker ps -a --filter "name=^$NAME\$" ;;
  *) usage ;;
esac
