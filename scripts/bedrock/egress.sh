#!/bin/bash
# Network rules for quarry and its containers' host users (sub-UIDs), loaded
# by their own service so that other software's rules are never touched.
# Replaces runbook Step 8 for Stage 2:
#
# - Sub-UIDs (an escaped container process) may send nothing at all, not even
#   to this machine's own services.
# - quarry may reach only the model server on loopback (port 8000), plus
#   replies on connections it made. No internet, no other local service.
#
#   sudo scripts/bedrock/egress.sh check
#   sudo scripts/bedrock/egress.sh apply [MODEL_PORT]   default MODEL_PORT: 8000
#   sudo scripts/bedrock/egress.sh undo
#
# apply writes /etc/quarry/quarry-egress.nft and quarry-egress.service, which
# loads that one table at boot and deletes it on stop. It never runs
# /etc/nftables.conf, whose "flush ruleset" would erase Docker's and
# Tailscale's rules. Dropped packets are logged with the prefixes
# quarry-egress-drop and quarry-subuid-drop (journalctl -k).
set -euo pipefail

action=${1:?usage: egress.sh check|apply|undo [MODEL_PORT]}
port=${2:-8000}
[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
rules=/etc/quarry/quarry-egress.nft
unit=/etc/systemd/system/quarry-egress.service
tables_before=/etc/quarry/tables-before-egress.txt

write_rules() {
  local uid start count
  uid=$(id -u quarry)
  start=$(awk -F: '$1 == "quarry" {print $2}' /etc/subuid)
  count=$(awk -F: '$1 == "quarry" {print $3}' /etc/subuid)
  if [ -z "$start" ] || [ -z "$count" ]; then
    echo "quarry has no sub-UID range" >&2
    exit 1
  fi
  install -d -m 755 /etc/quarry
  cat >"$rules" <<EOF
# Quarry egress rules, written by scripts/bedrock/egress.sh. Loading this file
# replaces only the quarry_egress table.
table inet quarry_egress
delete table inet quarry_egress

table inet quarry_egress {
  set agent_uids {
    type uid
    flags interval
    elements = { $start-$((start + count - 1)) }
  }

  chain output {
    type filter hook output priority filter; policy accept;

    meta skuid @agent_uids limit rate 10/minute log prefix "quarry-subuid-drop " level warn
    meta skuid @agent_uids drop

    meta skuid $uid ct state established,related accept
    meta skuid $uid oif "lo" tcp dport $port accept
    meta skuid $uid limit rate 10/minute log prefix "quarry-egress-drop " level warn
    meta skuid $uid drop
  }
}
EOF
  chmod 644 "$rules"
}

write_unit() {
  cat >"$unit" <<EOF
[Unit]
Description=Quarry egress rules (only the quarry_egress table)
DefaultDependencies=no
Before=network-pre.target
Wants=network-pre.target

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/sbin/nft -f $rules
ExecReload=/usr/sbin/nft -f $rules
ExecStop=/usr/sbin/nft delete table inet quarry_egress

[Install]
WantedBy=multi-user.target
EOF
  chmod 644 "$unit"
}

other_tables() {
  nft list tables | grep -v ' quarry_egress$' | sort
}

check() {
  local fails=0 code
  if nft list table inet quarry_egress >/dev/null 2>&1; then echo "PASS table inet quarry_egress is loaded"
  else echo "FAIL table inet quarry_egress is not loaded"; fails=1; fi
  if systemctl is-enabled --quiet quarry-egress.service 2>/dev/null; then echo "PASS quarry-egress.service is enabled"
  else echo "FAIL quarry-egress.service is not enabled"; fails=1; fi
  if [ -f "$tables_before" ]; then
    if diff "$tables_before" <(other_tables) >/dev/null; then echo "PASS other tables unchanged: $(other_tables | tr '\n' ' ')"
    else echo "FAIL other tables changed:"; diff "$tables_before" <(other_tables) || true; fails=1; fi
  fi
  for service in docker tailscaled; do
    if systemctl list-unit-files "$service.service" >/dev/null 2>&1; then
      echo "INFO $service: $(systemctl is-active "$service" 2>&1)"
    fi
  done
  set +e
  sudo -u quarry timeout 5 bash -c 'exec 3<>/dev/tcp/1.1.1.1/443' 2>/dev/null
  code=$?
  set -e
  if [ "$code" = 124 ]; then echo "PASS quarry can't reach the internet"
  else echo "FAIL quarry to 1.1.1.1:443: exit $code, not dropped"; fails=1; fi
  set +e
  sudo -u quarry timeout 5 bash -c 'exec 3<>/dev/tcp/127.0.0.1/9' 2>/dev/null
  code=$?
  set -e
  if [ "$code" = 124 ]; then echo "PASS quarry can't reach other local ports"
  else echo "FAIL quarry to 127.0.0.1:9: exit $code, not dropped"; fails=1; fi
  set +e
  sudo -u quarry curl -s -m 5 -o /dev/null "http://127.0.0.1:$port/v1/models"
  code=$?
  set -e
  case $code in
    0) echo "PASS quarry reaches the model server" ;;
    7) echo "SKIP the model server isn't running" ;;
    *) echo "FAIL quarry can't reach the model server: curl exit $code"; fails=1 ;;
  esac
  return "$fails"
}

case $action in
  check) check ;;
  apply)
    [ -f "$tables_before" ] || { install -d -m 755 /etc/quarry; other_tables >"$tables_before"; }
    write_rules
    nft -c -f "$rules"
    write_unit
    systemctl daemon-reload
    systemctl enable quarry-egress.service
    systemctl restart quarry-egress.service
    nft list table inet quarry_egress
    check
    ;;
  undo)
    systemctl disable --now quarry-egress.service 2>/dev/null || true
    nft delete table inet quarry_egress 2>/dev/null || true
    rm -f "$unit" "$rules" "$tables_before"
    rmdir /etc/quarry 2>/dev/null || true
    systemctl daemon-reload
    echo "removed; other tables: $(other_tables | tr '\n' ' ')"
    ;;
  *) echo "usage: egress.sh check|apply|undo [MODEL_PORT]" >&2; exit 1 ;;
esac
