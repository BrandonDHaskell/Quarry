#!/bin/bash
# Creates the sandbox's four writable-layer slots, one per agent that can run
# at once (Stage 4): btrfs subvolumes with a
# size limit, owned by quarry (runbook Step 5). A full slot gives the agent a
# clean "no space" error instead of filling the disk.
#
#   sudo scripts/bedrock/quota-slots.sh check QDATA
#   sudo scripts/bedrock/quota-slots.sh apply QDATA [SIZE]   default SIZE: 64G
#   sudo scripts/bedrock/quota-slots.sh undo QDATA
#
# QDATA is quarry's folder on the btrfs filesystem. apply turns on simple
# quotas for the whole filesystem, which only accounts data written from then
# on, and creates QDATA/upper/0 to 3 plus QDATA/snap and QDATA/build. It also
# creates QDATA/upper/disk-test, limited to 1G, where the full-disk check
# fills a slot in seconds. undo deletes the slots and their contents but
# leaves quotas on; turn them off with "btrfs quota disable MOUNTPOINT" if
# nothing else uses them.
set -euo pipefail

action=${1:?usage: quota-slots.sh check|apply|undo QDATA [SIZE]}
qdata=${2:?usage: quota-slots.sh check|apply|undo QDATA [SIZE]}
size=${3:-64G}
[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
[ "$(stat -c %U "$qdata")" = quarry ] || { echo "$qdata must belong to quarry" >&2; exit 1; }
mountpoint=$(findmnt -no TARGET --target "$qdata")

slots=("$qdata/upper/0" "$qdata/upper/1" "$qdata/upper/2" "$qdata/upper/3" "$qdata/upper/disk-test")
slot_size() { if [ "$(basename "$1")" = disk-test ]; then echo 1G; else echo "$size"; fi; }

subvolume_id() {
  btrfs subvolume show "$1" 2>/dev/null | awk '/Subvolume ID:/ {print $3}'
}

check() {
  local fails=0 slot id limit
  if btrfs qgroup show "$mountpoint" >/dev/null 2>&1; then echo "PASS quotas are on for $mountpoint"
  else echo "FAIL quotas are off for $mountpoint"; fails=1; fi
  for slot in "${slots[@]}"; do
    id=$(subvolume_id "$slot")
    if [ -z "$id" ]; then echo "FAIL $slot is not a subvolume"; fails=1; continue; fi
    limit=$(btrfs qgroup show -re --raw "$mountpoint" 2>/dev/null | awk -v q="0/$id" '$1 == q {print $4}')
    if [ -n "$limit" ] && [ "$limit" != none ]; then echo "PASS $slot limited to $limit bytes"
    else echo "FAIL $slot has no size limit"; fails=1; fi
    if [ "$(stat -c '%U %a' "$slot")" = "quarry 700" ]; then echo "PASS $slot belongs to quarry, mode 700"
    else echo "FAIL $slot is $(stat -c '%U %a' "$slot")"; fails=1; fi
  done
  # Each agent runs as its own sub-UID; this folder keeps them out of each
  # other's slots.
  if [ "$(stat -c '%U %a' "$qdata/upper" 2>/dev/null)" = "quarry 700" ]; then echo "PASS $qdata/upper belongs to quarry, mode 700"
  else echo "FAIL $qdata/upper is missing or not quarry's with mode 700"; fails=1; fi
  for dir in "$qdata/snap" "$qdata/build"; do
    if [ "$(stat -c %U "$dir" 2>/dev/null)" = quarry ]; then echo "PASS $dir belongs to quarry"
    else echo "FAIL $dir is missing or not quarry's"; fails=1; fi
  done
  return "$fails"
}

case $action in
  check) check ;;
  apply)
    btrfs qgroup show "$mountpoint" >/dev/null 2>&1 || btrfs quota enable --simple "$mountpoint"
    install -d -o quarry -g quarry -m 700 "$qdata/upper" "$qdata/snap" "$qdata/build"
    for slot in "${slots[@]}"; do
      [ -n "$(subvolume_id "$slot")" ] || btrfs subvolume create "$slot"
      chown quarry:quarry "$slot"
      chmod 700 "$slot"
      btrfs qgroup limit "$(slot_size "$slot")" "$slot"
    done
    check
    ;;
  undo)
    for slot in "${slots[@]}"; do
      if [ -n "$(subvolume_id "$slot")" ]; then btrfs subvolume delete "$slot"; fi
    done
    rmdir "$qdata/upper" 2>/dev/null || true
    echo "slots deleted; quotas are still on for $mountpoint"
    ;;
  *) echo "usage: quota-slots.sh check|apply|undo QDATA [SIZE]" >&2; exit 1 ;;
esac
