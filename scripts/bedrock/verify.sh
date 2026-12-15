#!/bin/bash
# The runbook's verification checklist, run as quarry: by
# quarry-verify.service, or in a full session (sudo machinectl shell quarry@):
#
#   /home/quarry-intake/release/verify.sh QDATA
#
# Runs the isolation runbook's checklist and every harness container check,
# builds polyfetch from a read-only snapshot, and kills a run to test the
# cleanup. Every command is fixed, written for this check; nothing Qwen wrote
# runs. Saves a
# report in /home/quarry-export/reports, which the maintainer can read.
# Exits with 1 if any check fails.
set -uo pipefail

qdata=${1:?usage: verify.sh QDATA}
here=$(dirname "$(readlink -f "$0")")
quarry=$here/quarry
image=localhost/quarry-polyfetch:1
lo_image=localhost/quarry-libreoffice:1
lo_build=/home/quarry-intake/prepared/libreoffice
operator=$(stat -c %U /home/quarry-intake)
mirror=$HOME/mirrors/polyfetch.git
slot0=$qdata/upper/0
disk_test=$qdata/upper/disk-test
intake_repo=/home/quarry-intake/polyfetch.git

# New folders and files inherit the export folder's group. Don't chmod a
# folder: quarry isn't in that group, so the kernel would drop the
# set-group-ID bit, and later files would lose the group.
# lock.sh is checked on its own; CI runs shellcheck without -x.
# shellcheck disable=SC1091
. "$here/lock.sh"
take_quarry_lock || { echo "verify.sh: another Quarry service is running" >&2; exit 1; }

umask 0027
reports=/home/quarry-export/reports
mkdir -p "$reports"
report=$reports/verify-$(date -u +%Y%m%dT%H%M%SZ).txt
install -m 0640 /dev/null "$report"
fails=0

say() { echo "$*" | tee -a "$report"; }
row() { # NAME PASS|FAIL|SKIP|INFO DETAIL
  printf '%-30s %-4s %s\n' "$1" "$2" "$3" | tee -a "$report"
  if [ "$2" = FAIL ]; then fails=$((fails + 1)); fi
}
# Passes when the command fails, as an attempt to get past a limit should.
refused() { # NAME DETAIL COMMAND...
  local name=$1 detail=$2
  shift 2
  if "$@" >/dev/null 2>&1; then row "$name" FAIL "succeeded: $*"; else row "$name" PASS "$detail"; fi
}
# A dropped connection times out (124); a refused or completed one doesn't.
dropped() { # NAME HOST/PORT [RUNNER...]
  local name=$1 target=$2
  shift 2
  "$@" timeout 5 bash -c "exec 3<>/dev/tcp/$target" >/dev/null 2>&1
  local code=$?
  if [ "$code" = 124 ]; then row "$name" PASS "$target dropped"; else row "$name" FAIL "$target: exit $code (not dropped)"; fi
}

loaded=$("$here/load-image.sh" --missing 2>&1)
loaded_code=$?
say "Quarry Stage 2 verification, $(date -u +%Y-%m-%dT%H:%M:%SZ)"
say "kernel $(uname -r); $(podman --version); image $(podman image inspect --format '{{.Id}}' "$image" 2>&1)"
say ""

if [ "$loaded_code" = 0 ]; then row images PASS "quarry has every image in the release"
else row images FAIL "$(echo "$loaded" | tail -n 1)"; fi

# Runbook checklist, as quarry
if [ "$(id -un)" = quarry ]; then row account PASS "running as quarry"; else row account FAIL "running as $(id -un)"; fi
refused home_closed "/home/$operator is closed" ls "/home/$operator"
refused ssh_keys_closed "SSH keys are closed" cat "/home/$operator/.ssh/id_ed25519"
refused docker_closed "no Docker access" docker ps
refused no_sudo "no sudo" sudo -n true
# The services can't hide the kernel log (ProtectKernelLogs breaks Podman).
refused kernel_log_closed "kernel log unreadable" dmesg
refused journal_closed "system journal unreadable" journalctl --system -n 1 -q
groups=$(id -Gn | tr ' ' '\n' | sort | tr '\n' ' ')
if [ "$groups" = "quarry quarry-intake " ]; then row groups PASS "$groups"; else row groups FAIL "$groups"; fi
refused intake_read_only "intake is read-only" touch /home/quarry-intake/x
dropped internet_blocked 1.1.1.1/443
dropped other_local_ports 127.0.0.1/9
curl -s -m 5 -o /dev/null http://127.0.0.1:8000/v1/models
case $? in
  0) row model_server PASS "reachable on 127.0.0.1:8000" ;;
  7) row model_server SKIP "not running (connection refused)" ;;
  *) row model_server FAIL "127.0.0.1:8000 unreachable" ;;
esac
dropped subuid_internet 1.1.1.1/443 podman run --rm --network=host --user 10001:10001 "$image"
dropped subuid_model_server 127.0.0.1/8000 podman run --rm --network=host --user 10001:10001 "$image"
dropped subuid_local_ports 127.0.0.1/9 podman run --rm --network=host --user 10001:10001 "$image"
for helper in /usr/bin/newuidmap /usr/bin/newgidmap; do
  if [ "$(stat -c '%U %A' "$helper")" = "root -rwsr-xr-x" ]; then row "$(basename "$helper")" PASS "setuid root"
  else row "$(basename "$helper")" FAIL "$(stat -c '%U %A' "$helper")"; fi
done
id=$(podman run -d --rm --network=none "$image" sleep 30)
cgroup=$(podman inspect --format '{{.State.CgroupPath}}' "$id")
podman rm -f -t 0 "$id" >/dev/null
case $cgroup in
  *"user@$(id -u).service"*) row user_manager PASS "containers run under quarry's user manager" ;;
  *) row user_manager FAIL "cgroup $cgroup" ;;
esac
if [ -n "${INVOCATION_ID:-}" ]; then
  row in_service INFO "running in a systemd service"
  # ProtectHome=tmpfs: other homes don't exist here at all.
  if [ ! -e "/home/$operator" ]; then row service_home_hidden PASS "/home/$operator isn't there"
  else row service_home_hidden FAIL "/home/$operator is visible"; fi
  # ProtectProc=invisible: other users' processes can't be seen.
  others=$(ps -e -o user= | sort -u | grep -vx quarry | tr '\n' ' ')
  if [ -z "$others" ]; then row service_processes_hidden PASS "only quarry's processes are visible"
  else row service_processes_hidden FAIL "visible: $others"; fi
fi
if [ -n "$(ls -A /home/quarry-export/reports 2>/dev/null)" ]; then
  bad=$(find /home/quarry-export \( -type d ! -perm -g+rx -o -type f ! -perm -g+r -o ! -group quarry-review \) -printf '%M %g %p\n' | head -5)
  if [ -z "$bad" ]; then row export_readable PASS "the maintainer's group can read every export"
  else row export_readable FAIL "$(echo "$bad" | tr '\n' ' ')"; fi
fi
say ""

# Source snapshot
# The intake repo belongs to the maintainer, so Git refuses to serve it unless
# told it's safe. Git drops "git -c" settings for the process that serves a
# local repo, so the setting goes in that process's own command.
upload_pack="git -c safe.directory=$intake_repo upload-pack"
if [ -d "$mirror" ]; then
  git -C "$mirror" fetch --quiet --prune --upload-pack "$upload_pack"
else
  mkdir -p "$(dirname "$mirror")"
  git clone --quiet --mirror --upload-pack "$upload_pack" "file://$intake_repo" "$mirror"
fi
# Only standard output is the path; messages go to a separate file.
snap_errors=$(mktemp)
if snap=$("$here/snapshot.sh" "$mirror" main "$qdata" 2>"$snap_errors"); then
  row snapshot PASS "$snap is read-only"
  refused snapshot_frozen "even its owner can't change it" podman unshare touch "$snap/x"
else
  row snapshot FAIL "$(tail -n 2 "$snap_errors" | tr '\n' ' ')"
  snap=
fi
rm -f "$snap_errors"
say ""

# Harness container checks, including the full-disk check on the 1G slot.
# Each line appears as its check ends; the whole run takes about a minute.
for each in "$image" "$lo_image"; do
  say "quarry sandbox check, $each:"
  checks=$(mktemp)
  "$quarry" sandbox check --image "$each" --disk-slot "$disk_test" 2>&1 | tee -a "$report" "$checks"
  if grep -q '^[a-z_]*: FAIL' "$checks" || ! grep -q '^unsafe_settings_refused: PASS' "$checks"; then
    fails=$((fails + 1))
  fi
  rm -f "$checks"
  say ""
done

# LibreOffice's prepared build (Stage 5). In each slot's copy, a full make
# must build nothing: only LibreOffice's own top-level steps, which always
# run, may appear. Anything else means the copy changed file times, and every
# agent would start with a long rebuild.
if [ -f "$lo_build.tar" ]; then
  lo_id=$(cat "$lo_build.id")
  for number in 0 1 2 3; do
    check=libreoffice_slot_$number
    log=$(mktemp)
    if ! "$here/snapshot.sh" "$lo_build.tar" "$lo_id" "$qdata" "$((10001 + number))" >/dev/null 2>"$log"; then
      row "$check" FAIL "no source copy: $(tail -n 2 "$log" | tr '\n' ' ')"
      rm -f "$log"
      continue
    fi
    "$quarry" sandbox run --image "$lo_image" --source "$qdata/snap/$lo_id" \
      --slot "$qdata/upper/$number" --slot-number "$number" --build --minutes 60 \
      --memory-mb 16384 --cpus 8 --exclude 'workdir/**' --exclude 'instdir/**' \
      --exclude 'external/tarballs/**' -- make DO_FETCH_TARBALLS= >"$log" 2>&1
    code=$?
    steps=$(grep -c '^\[build ' "$log")
    built=$(grep '^\[build ' "$log" | grep -cvE 'instsetoo_native|top level modules|^\[build MOD\] libreoffice$')
    if [ "$code" = 0 ] && [ "$steps" -gt 0 ] && [ "$built" = 0 ] && grep -q '(0 files)' "$log" &&
      ! grep -q '^exit: .*output cut' "$log"; then
      row "$check" PASS "a full make built nothing; empty diff"
    else
      row "$check" FAIL "exit $code, $built steps built: $(tail -n 3 "$log" | tr '\n' ' ')"
    fi
    rm -f "$log"
  done
else
  row libreoffice SKIP "no prepared build staged"
fi
say ""

if [ -z "$snap" ]; then
  say "no snapshot: skipped the build and crash tests"
  say "$fails failed"
  echo "report: $report"
  exit 1
fi

# Real build from the snapshot, offline
build_log=$(mktemp)
"$quarry" sandbox run --image "$image" --source "$snap" --slot "$slot0" --build -- \
  sh -c 'cmake -S clients/cpp -B clients/cpp/build -G Ninja >/dev/null && cmake --build clients/cpp/build && test -x clients/cpp/build/polyfetch' \
  >"$build_log" 2>&1
code=$?
if [ "$code" = 0 ] && grep -q '(0 files)' "$build_log"; then row polyfetch_build PASS "built offline from the snapshot; empty diff"
else row polyfetch_build FAIL "exit $code: $(tail -n 3 "$build_log" | tr '\n' ' ')"; fi
rm -f "$build_log"

# Kill a run mid-command; the next start must clean up
"$quarry" sandbox run --image "$image" --source "$snap" --slot "$slot0" -- sleep 120 >/dev/null 2>&1 &
pid=$!
for _ in $(seq 60); do
  [ -n "$(podman ps --quiet --filter label=quarry.sandbox=1)" ] && break
  sleep 0.5
done
kill -9 "$pid"
wait "$pid" 2>/dev/null
left=$(podman ps --all --quiet --filter label=quarry.sandbox=1 | wc -l)
"$quarry" sandbox run --image "$image" --source "$snap" --slot "$slot0" -- true >/dev/null 2>&1
after=$(podman ps --all --quiet --filter label=quarry.sandbox=1 | wc -l)
if [ "$left" -ge 1 ] && [ "$after" = 0 ]; then row crash_cleanup PASS "killed run left $left container; next start removed it"
else row crash_cleanup FAIL "left $left, after next start $after"; fi
say ""

# Informational: session hygiene (runbook Step 9)
row default_target INFO "$(systemctl get-default 2>&1)"
row display_manager INFO "$(systemctl is-active display-manager 2>&1)"

say ""
say "$fails failed"
echo "report: $report"
[ "$fails" = 0 ]
