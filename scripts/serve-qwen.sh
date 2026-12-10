#!/usr/bin/env bash
# Serve Qwen4-35B-A3B with vLLM on loopback, for model testing only.
# Measured trials use the root-managed unit described in the isolation runbook.
set -euo pipefail

NAME=quarry-vllm
MODELS=${QUARRY_MODELS:-$HOME/models}
PORT=${QUARRY_VLLM_PORT:-8000}
# vllm/vllm-openai:qwen4, pinned: Qwen4 needs vLLM >= 0.36, which is unreleased.
IMAGE=${QUARRY_VLLM_IMAGE:-vllm/vllm-openai@sha256:63a160daa7b2c7eac713d2097c6d84d52d4ccf9a935788acdd610a563d39d286}

usage() { echo "usage: $0 start [bf16|fp8] | stop | logs | status" >&2; exit 2; }

start() {
  local precision=$1 dir
  case $precision in
    bf16) dir=Qwen4-35B-A3B-BF16 ;;
    fp8) dir=Qwen4-35B-A3B-FP8 ;;
    *) usage ;;
  esac
  [[ -f $MODELS/$dir/config.json ]] || { echo "no model at $MODELS/$dir" >&2; exit 1; }

  # No --rm, so the logs of a failed start survive; `stop` removes the container.
  # The published port must stay on 127.0.0.1: Docker bypasses host input rules.
  docker run -d --name "$NAME" \
    --gpus all --shm-size=8g \
    --cap-drop=ALL --security-opt=no-new-privileges \
    -p "127.0.0.1:$PORT:8000" \
    -v "$MODELS/$dir:/model:ro" \
    -v quarry-vllm-cache:/root/.cache \
    -e HF_HUB_OFFLINE=1 -e VLLM_NO_USAGE_STATS=1 \
    -e VLLM_USE_RUST_FRONTEND=1 -e VLLM_ENGINE_READY_TIMEOUT_S=3600 \
    "$IMAGE" /model \
    --served-model-name "qwen4-$precision" \
    --trust-remote-code \
    --max-model-len auto --max-num-seqs 1 \
    --enable-prefix-caching \
    --disable-flashinfer-autotune \
    --enable-auto-tool-choice --tool-call-parser qwen4 --reasoning-parser qwen4
}

case ${1:-} in
  start) start "${2:-bf16}" ;;
  stop) docker rm -f "$NAME" ;;
  logs) docker logs -f "$NAME" ;;
  status) docker ps -a --filter "name=^$NAME\$" ;;
  *) usage ;;
esac
