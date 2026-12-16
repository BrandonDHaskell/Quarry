#!/usr/bin/env bash
# Opens tmux with what a run is doing. The first window has the queue, the
# model server, the hardware and the services' log, beside a free shell; the
# second has each agent's latest steps, a pane for each slot. Ctrl-b n moves
# between windows, and Ctrl-b z fills the screen with one pane. It only reads.
# Run it as yourself on the trial host, over SSH or not; running it again
# returns to the same view. Scrolling or dragging over a pane freezes it (tmux's
# copy mode); all but the log and the shell carry on after about 10 seconds.
#
#   scripts/foreman/watch.sh              open the view, or return to it
#   scripts/foreman/watch.sh stop         close the view; runs carry on
#   scripts/foreman/watch.sh queue|server|hardware|log   one part, here
#   scripts/foreman/watch.sh agent SLOT   one agent's steps (SLOT is 0 to 3)
#
# The log part needs sudo, so it asks for your password.
set -euo pipefail

SESSION=quarry-watch
STATUS=${QUARRY_STATUS:-/home/quarry-export/queue/status.txt}
METRICS=${QUARRY_METRICS:-http://127.0.0.1:8000/metrics}
self=$(readlink -f "$0")

usage() { sed -n '/^#   scripts/s/^# *//p' "$self" >&2; exit 2; }

# Text from a run may hold terminal control codes: keep plain characters only.
plain() { LC_ALL=C tr -cd '\n -~'; }

# A pane in copy mode shows a still picture while its program carries on, which
# looks as if nothing is happening. The mouse is enough to start it, so leave it
# after five looks in a row, 2 seconds apart: time enough to copy something.
frozen=0
unfreeze() {
  [ -n "${TMUX_PANE:-}" ] || return 0
  case $(tmux display-message -p -t "$TMUX_PANE" '#{pane_in_mode}' 2>/dev/null) in
    '' | 0) frozen=0 ;;
    *) frozen=$((frozen + 1)) ;;
  esac
  if [ "$frozen" -ge 5 ]; then
    tmux copy-mode -q -t "$TMUX_PANE" 2>/dev/null || true
    frozen=0
  fi
}

# Redraws what "$@" prints every 2 seconds, cut to the pane's size.
redraw() {
  local text cols
  while true; do
    unfreeze
    rows=$(tput lines) cols=$(tput cols)
    text=$("$@" 2>&1) || true
    tput clear
    head -n "$((rows - 1))" <<<"$text" | cut -c "1-$cols"
    sleep 2
  done
}

# How long each agent has been going and when it last did something, from the
# heading of its steps page: a run can take many minutes with no other sign.
agents_going() {
  local file head
  for file in "$(dirname "$STATUS")"/steps-[0-3].txt; do
    head=$(head -n 1 "$file" 2>/dev/null | plain) || continue
    if [[ $head =~ ^SLOT\ ([0-3])\ .*\ running\ (.+)$ ]]; then
      echo "  slot ${BASH_REMATCH[1]}: running ${BASH_REMATCH[2]}"
    fi
  done
}

# One line on whether the queue is working, from its service and the table of
# runs in $1. The table alone can't say: it stays as it was when the queue ends.
queue_state() {
  local active going waiting finished why when
  active=$(systemctl list-units --plain --no-legend --state=active,activating,deactivating 'quarry-queue@*') || true
  going=$(awk '$2 == "running"' <<<"$1" | wc -l)
  waiting=$(awk '$2 == "pending"' <<<"$1" | wc -l)
  # Finished runs from the same batch: names that start like the ones left.
  finished=$(awk '
    { start = $1; sub(/[-.].*/, "", start) }
    $2 == "running" || $2 == "pending" { left[start] = 1 }
    $2 == "done" || $2 == "stopped" || $2 == "failed" { over[start]++ }
    END { for (s in left) n += over[s]; print n + 0 }' <<<"$1")
  why=$(sed -n 's/^STOPPED STARTING TASKS: //p' <<<"$1")
  when=$(date -d "@$(stat -c %Y "$STATUS")" '+%a %H:%M')
  if [ -n "$active" ]; then
    echo "RUNNING: $finished of $((finished + going + waiting)) finished, $going going, $waiting waiting${why:+; starting no more: $why}"
    agents_going
  elif [ "$going" != 0 ]; then
    echo "NOT RUNNING since $when: $finished of $((finished + going + waiting)) finished; start the queue again to go on"
  elif [ -n "$why" ] || [ "$waiting" != 0 ]; then
    echo "STOPPED at $when, $waiting waiting: ${why:-the queue ended early}"
  else
    echo "FINISHED at $when: nothing is running"
  fi
}

# Runs not finished yet, then the newest finished ones.
queue() {
  local text
  echo "QUEUE  $(date +%T)"
  if ! text=$(plain <"$STATUS"); then
    echo "can't read $STATUS: has a queue run, and are you in quarry-review?"
    return
  fi
  queue_state "$text"
  echo
  # A queue that halted puts its reason above the table; queue_state shows it.
  text=$(sed -n '/^TASK /,$p' <<<"$text")
  head -n 1 <<<"$text"
  awk 'NR > 1 && NF && $2 != "done" && $2 != "stopped"' <<<"$text"
  echo
  # A finished run's fourth field is its ID, which starts with its UTC time.
  awk 'NR > 1 && ($2 == "done" || $2 == "stopped")' <<<"$text" | sort -r -k 4,4
}

# The two heading lines of an agent's page, then as many of its newest steps
# as fit in the pane.
agent() {
  local text
  if ! text=$(plain 2>/dev/null <"$(dirname "$STATUS")/steps-$1.txt"); then
    echo "SLOT $1  no agent yet"
    return
  fi
  head -n 2 <<<"$text"
  tail -n +3 <<<"$text" | tail -n "$((rows > 4 ? rows - 4 : 1))"
}

server() {
  local text now code=0
  echo "MODEL SERVER  $(date +%T)"
  text=$(curl --silent --fail --max-time 2 "$METRICS" | plain) || code=$?
  if [ "$code" != 0 ]; then
    # 7: nothing listens on the port, so the server is off.
    if [ "$code" = 7 ]; then
      echo "off; start it with scripts/serve-qwen.sh start"
      echo "(replayed tasks don't need it)"
    else
      echo "on, but not answering; loading takes a few minutes"
    fi
    last_time=""
    return
  fi
  now=$(date +%s.%N)
  # Sums each metric over its labels. A metric the server lacks shows as "-".
  read -r running waiting cache preempted hits queries prompt reply < <(awk '
    /^vllm:/ { name = $1; sub(/\{.*/, "", name); sum[name] += $NF; seen[name] = 1 }
    function get(n) { return (n in seen) ? sum[n] : "-" }
    END {
      print get("vllm:num_requests_running"), get("vllm:num_requests_waiting"),
        get("vllm:kv_cache_usage_perc"), get("vllm:num_preemptions_total"),
        get("vllm:prefix_cache_hits_total"), get("vllm:prefix_cache_queries_total"),
        get("vllm:prompt_tokens_total"), get("vllm:generation_tokens_total")
    }' <<<"$text")
  awk -v running="$running" -v waiting="$waiting" -v cache="$cache" -v preempted="$preempted" \
    -v hits="$hits" -v queries="$queries" 'BEGIN {
      if (running == "0" && waiting == "0") print "requests     none: the model is idle"
      else printf "requests     %s running, %s waiting\n", running, waiting
      printf "cache used   %s\n", (cache == "-" ? "-" : sprintf("%.1f%%", cache * 100))
      printf "cache hits   %s\n", (queries + 0 > 0 ? sprintf("%.0f%% since start", 100 * hits / queries) : "-")
      printf "preemptions  %s since start\n", preempted
    }'
  if [ -n "${last_time:-}" ] && [ "$reply" != - ] && [ "$prompt" != - ]; then
    awk -v s="$now" -v s0="$last_time" -v r="$reply" -v r0="$last_reply" -v p="$prompt" -v p0="$last_prompt" '
      BEGIN { if (s > s0 && r >= r0 && p >= p0)
        printf "tokens/s     %.0f written, %.0f read\n", (r - r0) / (s - s0), (p - p0) / (s - s0) }'
  fi
  last_time=$now last_reply=$reply last_prompt=$prompt
}

hardware() {
  echo "HARDWARE  $(date +%T)"
  nvidia-smi --format=csv,noheader,nounits \
    --query-gpu=utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw |
    awk -F ', *' '{ printf "GPU     %s%% busy, %.1f of %.1f GiB, %s C, %.0f W\n", $1, $2 / 1024, $3 / 1024, $4, $5 }' ||
    echo "GPU     nvidia-smi failed"
  free -m | awk '/^Mem:/ { printf "RAM     %.1f GiB free of %.1f\n", $7 / 1024, $2 / 1024 }
                 /^Swap:/ { printf "swap    %.1f GiB used\n", $3 / 1024 }'
  echo "load    $(cut -d ' ' -f 1-3 /proc/loadavg) on $(nproc) CPUs"
}

# server compares each reading with the one before, so it can't run in the
# subshell redraw uses: it writes to a file instead.
server_loop() {
  local out cols
  out=$(mktemp)
  # shellcheck disable=SC2064 # the file's name is wanted now
  trap "rm -f -- '$out'" EXIT
  while true; do
    unfreeze
    server >"$out" 2>&1 || true
    cols=$(tput cols)
    tput clear
    cut -c "1-$cols" "$out"
    sleep 2
  done
}

# The model server logs every request, and the server pane makes one every 2
# seconds, which would bury everything else: leave those lines out. They can hold
# colour codes between any two words, which journalctl doesn't show.
log() {
  local show
  show=(sudo journalctl --quiet --no-pager --output short --grep '^(?!.*GET.*/metrics)'
    --unit 'quarry-queue@*' --unit 'quarry-task@*' --unit quarry-verify.service --unit 'quarry-vllm@*')
  while true; do
    # --follow with --grep shows no earlier lines, so print those first. With
    # --grep, --lines gives the newest first.
    "${show[@]}" --lines 30 | tac || true
    "${show[@]}" --follow --lines 0 || true
    read -r -p "the log stopped; press Enter to follow it again " || exit 0
  done
}

open() {
  local top left right slot version
  command -v tmux >/dev/null || { echo "watch.sh: tmux isn't installed" >&2; exit 1; }
  # A terminal this host has no definition for would stop tmux from starting.
  if ! infocmp "${TERM:-}" >/dev/null 2>&1; then export TERM=xterm-256color; fi
  version=$(sha256sum "$self" | cut -d ' ' -f 1)
  if tmux has-session -t "=$SESSION" 2>/dev/null; then
    # Its panes still run the script as it was when the view was opened.
    if [ "$(tmux show-options -qv -t "=$SESSION:" @quarry-watch-version)" != "$version" ]; then
      echo "watch.sh has changed since this view was opened, and the view still runs the old one."
      echo "To update it, run: scripts/foreman/watch.sh stop, then watch.sh again."
      echo "Runs carry on, but stop closes the view's shell and anything running in it."
      read -r -p "Press Enter to open the old view, or Ctrl-C to leave " || exit 1
    fi
  else
    # Queue and log on the left; server, hardware and a shell on the right.
    top=$(tmux new-session -d -P -F '#{pane_id}' -s "$SESSION" -x 200 -y 50 "exec '$self' queue")
    right=$(tmux split-window -h -l 38% -P -F '#{pane_id}' -t "$top" "exec '$self' server")
    left=$(tmux split-window -v -l 50% -P -F '#{pane_id}' -t "$top" "exec '$self' log")
    right=$(tmux split-window -v -l 80% -P -F '#{pane_id}' -t "$right" "exec '$self' hardware")
    right=$(tmux split-window -v -l 80% -P -F '#{pane_id}' -t "$right" -c "$(readlink -f "$(dirname "$self")/../..")")
    tmux set-option -t "=$SESSION:" @quarry-watch-version "$version"
    tmux rename-window -t "$top" run
    right=$(tmux new-window -d -P -F '#{pane_id}' -t "=$SESSION:" -n agents "exec '$self' agent 0")
    for slot in 1 2 3; do
      right=$(tmux split-window -d -P -F '#{pane_id}' -t "$right" "exec '$self' agent $slot")
      tmux select-layout -t "$right" tiled >/dev/null
    done
    # Start in the log, which may be waiting for a password.
    tmux select-pane -t "$left"
  fi
  if [ -n "${TMUX:-}" ]; then tmux switch-client -t "=$SESSION"
  else exec tmux attach-session -t "=$SESSION"; fi
}

if [ "${1:-}" = agent ]; then
  [[ $# = 2 && $2 =~ ^[0-3]$ ]] || usage
else
  [ $# -le 1 ] || usage
fi
case ${1:-open} in
  open) open ;;
  stop) tmux kill-session -t "=$SESSION" ;;
  queue | hardware) redraw "$1" ;;
  agent) redraw agent "$2" ;;
  server) server_loop ;;
  log) log ;;
  *) usage ;;
esac
