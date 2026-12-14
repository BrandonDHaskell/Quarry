#!/bin/bash
# Adds the user_subvol_rm_allowed mount option to Quarry's btrfs filesystem,
# so quarry can delete the subvolumes it creates (runbook Step 5).
#
#   sudo scripts/bedrock/scratch-options.sh check MOUNTPOINT
#   sudo scripts/bedrock/scratch-options.sh apply MOUNTPOINT
#   sudo scripts/bedrock/scratch-options.sh undo MOUNTPOINT
#
# apply backs up /etc/fstab, adds the option to MOUNTPOINT's line, checks the
# new file with findmnt --verify, and remounts. undo takes the option out of
# /etc/fstab; the running mount keeps it until the next reboot, because btrfs
# has no option to turn it off.
set -euo pipefail

action=${1:?usage: scratch-options.sh check|apply|undo MOUNTPOINT}
mountpoint=${2:?usage: scratch-options.sh check|apply|undo MOUNTPOINT}
option=user_subvol_rm_allowed
[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }

fstab_options() {
  awk -v mp="$mountpoint" '$1 !~ /^#/ && $2 == mp {print $4}' /etc/fstab
}

check() {
  local mounted listed
  mounted=$(findmnt -no FSTYPE,OPTIONS --mountpoint "$mountpoint" || true)
  listed=$(fstab_options)
  echo "mounted: ${mounted:-not mounted}"
  echo "fstab:   ${listed:-no line}"
  case $mounted in btrfs*) ;; *) echo "FAIL $mountpoint is not a mounted btrfs filesystem"; return 1 ;; esac
  case ",$mounted," in *",$option,"*) echo "PASS mounted with $option" ;; *) echo "FAIL not mounted with $option"; return 1 ;; esac
  case ",$listed," in *",$option,"*) echo "PASS /etc/fstab has $option" ;; *) echo "FAIL /etc/fstab lacks $option"; return 1 ;; esac
}

rewrite_fstab() { # AWK_PROGRAM
  local new
  new=$(mktemp /etc/fstab.quarry-new.XXXXXX)
  cp -p /etc/fstab "/etc/fstab.quarry-backup-$(date -u +%Y%m%dT%H%M%SZ)"
  awk -v mp="$mountpoint" -v opt="$option" "$1" /etc/fstab >"$new"
  chmod 644 "$new"
  # Refuse a new file with more errors than the current one.
  local before after
  before=$(findmnt --verify --tab-file /etc/fstab 2>&1 | grep -c '\[E\]' || true)
  after=$(findmnt --verify --tab-file "$new" 2>&1 | grep -c '\[E\]' || true)
  if [ "$after" -gt "$before" ]; then
    findmnt --verify --tab-file "$new" || true
    rm -f "$new"
    echo "the new fstab has more errors than the current one; nothing changed" >&2
    exit 1
  fi
  diff -u /etc/fstab "$new" || true
  mv "$new" /etc/fstab
  systemctl daemon-reload
}

case $action in
  check) check ;;
  apply)
    [ "$(fstab_options | wc -l)" = 1 ] || { echo "need exactly one fstab line for $mountpoint" >&2; exit 1; }
    case ",$(fstab_options)," in
      *",$option,"*) echo "/etc/fstab already has $option" ;;
      *)
        # shellcheck disable=SC2016 # an awk program
        rewrite_fstab '$1 !~ /^#/ && $2 == mp {$4 = $4 "," opt} {print}' ;;
    esac
    mount -o "remount,$option" "$mountpoint"
    check
    ;;
  undo)
    # shellcheck disable=SC2016 # an awk program
    rewrite_fstab '$1 !~ /^#/ && $2 == mp {
      n = split($4, parts, ","); out = ""
      for (i = 1; i <= n; i++) if (parts[i] != opt) out = out (out == "" ? "" : ",") parts[i]
      $4 = out
    } {print}'
    echo "removed from /etc/fstab; the running mount keeps $option until a reboot"
    ;;
  *) echo "usage: scratch-options.sh check|apply|undo MOUNTPOINT" >&2; exit 1 ;;
esac
