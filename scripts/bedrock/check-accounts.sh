#!/bin/bash
# Read-only checks of the isolation runbook's Steps 1 to 4 and 6, for
# Stage 2. Changes nothing; prints the fix for each failure.
#
#   sudo scripts/bedrock/check-accounts.sh OPERATOR
#
# OPERATOR is the maintainer's everyday account.
set -uo pipefail

operator=${1:?usage: sudo check-accounts.sh OPERATOR}
[ "$(id -u)" = 0 ] || { echo "run with sudo" >&2; exit 1; }
fails=0
row() { # NAME PASS|FAIL DETAIL [FIX]
  printf '%-28s %-4s %s\n' "$1" "$2" "$3"
  if [ "$2" = FAIL ]; then
    fails=$((fails + 1))
    [ -n "${4:-}" ] && printf '%-28s      fix: %s\n' "" "$4"
  fi
  return 0
}
is() { # NAME ACTUAL EXPECTED [FIX]
  if [ "$2" = "$3" ]; then row "$1" PASS "$2"; else row "$1" FAIL "$2 (expected $3)" "${4:-}"; fi
}

# Step 1: accounts
groups=$(id -Gn quarry | tr ' ' '\n' | sort | tr '\n' ' ')
is quarry_groups "$groups" "quarry quarry-intake " "gpasswd -d quarry GROUP for each extra group"
is quarry_password "$(passwd -S quarry | awk '{print $2}')" L "passwd -l quarry"
if sudo -l -U quarry 2>&1 | grep -q 'not allowed'; then row quarry_sudo PASS "no sudo"
else row quarry_sudo FAIL "quarry has sudo rules" "remove them from /etc/sudoers.d"; fi
is quarry_linger "$(loginctl show-user quarry -p Linger --value 2>/dev/null || echo no-session)" yes \
  "loginctl enable-linger quarry"
range=$(awk -F: '$1 == "quarry" {print $2 ":" $3}' /etc/subuid)
if [ -n "$range" ]; then row quarry_subuids PASS "$range"; else row quarry_subuids FAIL "none" \
  "usermod --add-subuids 200000-265535 --add-subgids 200000-265535 quarry"; fi
delegate=/etc/systemd/system/user@$(id -u quarry).service.d/delegate.conf
if grep -q 'Delegate=.*memory' "$delegate" 2>/dev/null; then row cgroup_delegation PASS "$(grep Delegate= "$delegate")"
else row cgroup_delegation FAIL "missing" "see runbook Step 5"; fi
if id -Gn "$operator" | tr ' ' '\n' | grep -qx quarry-review; then row operator_review_group PASS "can read exports"
else row operator_review_group FAIL "not in quarry-review" "usermod -aG quarry-review $operator, then log in again"; fi

# Step 2: the operator's home
is operator_home "$(stat -c %a "/home/$operator")" 700 "chmod 700 /home/$operator"
if sudo -u quarry ls "/home/$operator" >/dev/null 2>&1; then row home_closed FAIL "quarry can list it"
else row home_closed PASS "quarry can't list /home/$operator"; fi

# Steps 3 and 4: folders
is quarry_home "$(stat -c '%U:%G %a' /home/quarry)" "quarry:quarry 700" "chmod 700 /home/quarry"
is intake "$(stat -c '%U:%G %a' /home/quarry-intake)" "$operator:quarry-intake 2750"
is export "$(stat -c '%U:%G %a' /home/quarry-export)" "quarry:quarry-review 2750"
if sudo -u quarry touch /home/quarry-intake/.quarry-write-test 2>/dev/null; then
  rm -f /home/quarry-intake/.quarry-write-test
  row intake_read_only FAIL "quarry can write to it"
else row intake_read_only PASS "quarry can't write to it"; fi
quarry_repo=$(find /home/quarry-intake -maxdepth 1 -iname 'quarry*.git' | head -n 1)
if [ -z "$quarry_repo" ]; then row no_quarry_intake PASS "no intake repo for Quarry itself"
else row no_quarry_intake FAIL "$quarry_repo" "remove it: Quarry is never a target"; fi

# Step 6: no keys stored for the harness
keys=$(grep -rIlE --exclude-dir=containers --exclude-dir=models \
  'sk-ant-[A-Za-z0-9_-]{8}|ANTHROPIC_API_KEY|OPENAI_API_KEY|HF_TOKEN|BEGIN [A-Z ]*PRIVATE KEY' \
  /home/quarry 2>/dev/null | head -n 5)
if [ -z "$keys" ]; then row no_keys PASS "no key-like text in /home/quarry"
else row no_keys FAIL "$(echo "$keys" | tr '\n' ' ')" "move the keys out; see runbook Step 6"; fi
creds=$(grep -lsE 'LoadCredential|SetCredential' /etc/systemd/system/quarry*.service 2>/dev/null)
if [ -z "$creds" ]; then row no_unit_credentials PASS "no Quarry unit loads credentials"
else row no_unit_credentials FAIL "$creds"; fi

for helper in /usr/bin/newuidmap /usr/bin/newgidmap; do
  is "$(basename "$helper")" "$(stat -c '%U %A' "$helper")" "root -rwsr-xr-x"
done

echo
echo "$fails failed"
[ "$fails" = 0 ]
