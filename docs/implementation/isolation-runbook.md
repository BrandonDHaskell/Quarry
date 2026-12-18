# Quarry User and Agent Isolation: Implementation Runbook

Dec 8, 2026 · @Brandon

## Purpose and scope

This runbook sets up a Debian 13 machine so Quarry, and any agent code it runs, lives in a limited `quarry` account that cannot read, change or reach your own account's files. It implements the Deployment and security section of the harness design (`harness-design.md`). Anyone who clones the Quarry repo can follow the main steps; machine-specific values are variables, set once in the next section. Site-specific setup for the trial host and the egress gateway is summarized at the end and kept out of version control.

**Protected:** your everyday account's home directory (source trees, `~/.ssh`, keyrings, browser and IDE profiles), root-equivalent access such as `sudo` and the Docker socket, API keys, and the network beyond the egress proxy's allowlist.

**Threat:** code the model writes is untrusted. It runs during builds, tests and tool calls, and may try to read files, find credentials, reach the network, tamper with measurement, or escape its sandbox.

**Boundaries, outermost first:**

1. **Account:** `quarry` cannot read your home and has no `sudo` or Docker access.
2. **User namespace:** agent code runs as unprivileged sub-UIDs, not as `quarry`.
3. **Container:** no network, no secrets, no capabilities, test files read-only, static layers immutable.
4. **Network:** nftables limits traffic owned by `quarry` and its sub-UIDs to loopback and the egress proxy.

**No API keys on the trial host.** Claude-side tooling and its key live on the egress gateway (see Site-specific setup). The harness on the trial host needs no credentials.

**Not covered in the main steps:** model serving, GPUs, build-cache disks, the egress proxy itself, and machine-wide egress. See Site-specific setup.

## Before you start: variables and packages

Assumes Debian 13 (trixie) with systemd and cgroup v2, an everyday account with `sudo`, and a btrfs filesystem for Quarry's data. Set these in the shell you run host-side commands from:

```bash
OPERATOR=$(id -un)     # your everyday account
PROXY_HOST=            # egress proxy address (the gateway's LAN address); empty = none
PROXY_PORT=3128
QDATA=/srv/quarry-data # btrfs subvolume owned by quarry
```

The service account is always `quarry`, home `/home/quarry`. Blocks marked "as quarry" run inside a `quarry` login shell (`sudo machinectl shell quarry@`), where these variables are not set and `~` means `/home/quarry`. Where a config file shows `PROXY_HOST`, `PROXY_PORT`, `QUARRY_UID`, `SUBUID_START` or `SUBUID_END`, substitute your values (`id -u quarry`, and the range in `/etc/subuid`).

```bash
sudo apt install systemd-container podman crun uidmap passt fuse-overlayfs nftables btrfs-progs rsync
```

## Architecture: accounts and trust boundaries

Accounts on the trial host: your everyday account owns your files, `quarry` owns the harness and its data, `quarry-xfer` moves authoring bundles and artifacts to and from the gateway, and root owns the model server. Agent code runs only inside `quarry`'s rootless containers.

Code crosses between accounts only through handoff directories, each writable by one side and readable by the other. The harness is the only `quarry` process that talks to the model server, the proxy or a container.

## Step 1: Create the accounts

`quarry` and `quarry-xfer` get no password, no `sudo` and no Docker access.

```bash
sudo adduser --disabled-password --comment "Quarry harness" quarry
sudo adduser --disabled-password --comment "Quarry authoring transfer" quarry-xfer
sudo gpasswd -d quarry users         # Debian adds new accounts to 'users' (GID 100)
sudo gpasswd -d quarry-xfer users

sudo groupadd quarry-intake          # quarry may READ what is pushed in
sudo groupadd quarry-review          # you (and quarry-xfer) may READ what quarry exports
sudo usermod -aG quarry-intake quarry
sudo usermod -aG quarry-review "$OPERATOR"
sudo usermod -aG quarry-review quarry-xfer

# Subordinate IDs for rootless containers (add only if adduser did not)
grep '^quarry:' /etc/subuid /etc/subgid \
  || sudo usermod --add-subuids 200000-265535 --add-subgids 200000-265535 quarry

sudo loginctl enable-linger quarry   # quarry's user manager runs without a login
```

Check:

```bash
id quarry            # expect: quarry and quarry-intake only
id quarry-xfer       # expect: quarry-xfer and quarry-review only
sudo -l -U quarry    # expect: not allowed to run sudo
getent group docker  # expect: quarry and quarry-xfer absent
```

Group changes apply to new logins, so end every `quarry` session before re-checking. `users` matters because any file with group `users` and group-read set is readable by `quarry`; confirm none of your data relies on it, and keep future service accounts out of it with `ADD_EXTRA_GROUPS=0` in `/etc/adduser.conf`:

```bash
sudo find / -xdev \( -path /proc -o -path /home/quarry \) -prune -o \
  -group users -perm -g=r -print 2>/dev/null | head -50
```

Work as `quarry` with `sudo machinectl shell quarry@` (a full session, which rootless Podman needs) or `sudo -iu quarry` for plain file commands. Your account stays the only administrator.

## Step 2: Lock down your own account

Your home directory becomes mode 700 with a private umask, so no other account can list or read it. Existing homes keep the mode they were created with, so check rather than assume.

```bash
stat -c '%a %U:%G %n' "/home/$OPERATOR"    # target: 700
sudo chmod 700 "/home/$OPERATOR"
echo 'umask 027' >> ~/.profile              # new files private by default
```

Find your files outside your home that others can read (copies in `/tmp`, scratch disks, `/opt`, `/srv`):

```bash
sudo find / -xdev \( -path "/home/$OPERATOR" -o -path /proc \) -prune -o \
  -user "$OPERATOR" -perm -o=r -type f -print 2>/dev/null | head -50
```

Move anything personal into your home or `chmod o-rwx` it. Root-owned toolchains in `/opt` and `/usr` stay world-readable; containers get their own copies from the image.

## Step 3: Directories and permissions

Each directory has one writer.

| Path | Owner:group | Mode | Holds |
| --- | --- | --- | --- |
| `/home/quarry` | `quarry:quarry` | 700 | Harness checkout, mirrors, model weights, run logs, container storage |
| `$QDATA` | `quarry:quarry` | 700 | Static-layer snapshots, upper-layer slots, build caches (btrfs) |
| `/home/quarry-intake` | `you:quarry-intake` | 2750 | Bare repos you push into (Step 4) |
| `/home/quarry-intake/artifacts` | `quarry-xfer:quarry-intake` | 2750 | Authoring artifacts pushed back from the gateway |
| `/home/quarry-export` | `quarry:quarry-review` | 2750 | Bare repos the harness exports branches to (Step 4) |
| `/home/quarry-export/authoring` | `quarry:quarry-review` | 2750 | Authoring input bundles the gateway pulls |

```bash
sudo chmod 700 /home/quarry
sudo install -d -o "$OPERATOR"   -g quarry-intake -m 2750 /home/quarry-intake
sudo install -d -o quarry-xfer   -g quarry-intake -m 2750 /home/quarry-intake/artifacts
sudo install -d -o quarry        -g quarry-review -m 2750 /home/quarry-export
sudo install -d -o quarry        -g quarry-review -m 2750 /home/quarry-export/authoring
# Absolute paths: an unquoted ~ would expand in YOUR shell before sudo runs
sudo -u quarry mkdir -p /home/quarry/{harness,mirrors,models,artifacts,runs,run}
```

## Step 4: One-way code handoff

Code moves one way per directory: you push into `/home/quarry-intake`, which `quarry` can only read; the harness pushes into `/home/quarry-export`, which you can only read. Neither account writes into the other's space, and the harness never touches your working trees.

Intake (you write, `quarry` reads), once per repo:

```bash
# as you
git init --bare --shared=0640 /home/quarry-intake/<repo>.git
cd ~/path/to/<repo>
git remote add quarry /home/quarry-intake/<repo>.git
git push quarry main        # repeat whenever the harness should see new commits
```

Mirror (`quarry`'s private copy); a `file://` URL makes git copy objects instead of hardlinking files it does not own:

```bash
# as quarry
git config --global --add safe.directory '/home/quarry-intake/*'
git clone --mirror file:///home/quarry-intake/<repo>.git ~/mirrors/<repo>.git
git -C ~/mirrors/<repo>.git fetch --prune     # refresh
```

Export (`quarry` writes, you read):

```bash
# as quarry
git init --bare --shared=0640 /home/quarry-export/<repo>.git
git -C <worktree> push /home/quarry-export/<repo>.git HEAD:refs/heads/quarry/<task-id>

# as you
git config --global --add safe.directory '/home/quarry-export/*'
git remote add quarry-out /home/quarry-export/<repo>.git
git fetch quarry-out        # lands in refs/remotes/quarry-out/*, never merged automatically
```

Never create an intake repo for the Quarry repo itself: the harness must not be a target of its own runs.

## Step 5: Rootless containers for agent code

Agent code runs in rootless Podman containers owned by `quarry`, as UID 10001 inside the container, which maps to a sub-UID on the host: not `quarry`, not anyone. Containers get no network; the harness runs each tool command inside with `podman exec`.

Delegate cgroups so per-container CPU, cpuset, memory, I/O and process limits work without root:

```bash
Q=$(id -u quarry)
sudo mkdir -p /etc/systemd/system/user@$Q.service.d
printf '[Service]\nDelegate=cpu cpuset io memory pids\n' | \
  sudo tee /etc/systemd/system/user@$Q.service.d/delegate.conf
sudo systemctl daemon-reload && sudo systemctl restart user@$Q.service
```

### Static layers are read-only snapshots

A task's static layer (repo at the task SHA, prebuilt build tree, ccache, indexes) must belong to the agent's sub-UID, or overlay copy-up fails with "Permission denied" when the agent writes. But a directory the sub-UID owns could be modified by a process that escapes a container as that sub-UID, corrupting every later trial on the task. The fix is to chown first, then freeze it as a read-only btrfs snapshot, which not even its owner can modify:

```bash
# as quarry; build the static layer in a writable subvolume first
btrfs subvolume create $QDATA/build/<sha>
# ... populate it (checkout, prebuild, indexes) ...
podman unshare chown -R 10001:10001 $QDATA/build/<sha>
btrfs subvolume snapshot -r $QDATA/build/<sha> $QDATA/snap/<sha>
btrfs subvolume delete $QDATA/build/<sha>     # needs the user_subvol_rm_allowed mount option
btrfs property get $QDATA/snap/<sha> ro       # expect: ro=true; the harness checks this per trial
```

### Upper layers are size-limited btrfs slots, not tmpfs

tmpfs pages are charged to the container's memory cgroup and cannot be reclaimed, so a large build on a tmpfs upper layer is OOM-killed before it ever sees `ENOSPC`. Upper layers therefore live on disk, in btrfs subvolumes with quota limits, where written pages are reclaimable page cache and a full layer returns a clean `ENOSPC`.

Setting quota limits needs root, so root creates a fixed pool of slots once: one per agent that can run at the same time, four in all (a run and its final check share a slot). `quarry` empties and reuses them without privilege. Slot N's agent runs as container user 10001 + N, a different sub-UID per slot, on its own read-only copy of the source (`snapshot.sh REPO COMMIT QDATA UID`).

```bash
# as you (root), once; simple quotas need kernel and btrfs-progs 6.7 or newer, verify on your install
sudo btrfs quota enable --simple "$(findmnt -no TARGET --target $QDATA)"
for slot in 0 1 2 3; do
  sudo btrfs subvolume create $QDATA/upper/$slot
  sudo btrfs qgroup limit 64G $QDATA/upper/$slot
  sudo chown quarry:quarry $QDATA/upper/$slot && sudo chmod 700 $QDATA/upper/$slot
done
```

The harness clears a slot between trials with `podman unshare rm -rf $QDATA/upper/<slot>/*`, since its contents belong to the sub-UID.

### Environment variables

No secrets and no host environment ever enter a container. A trial receives only the variables its environment profile declares (`TZ`, `LANG`, `QT_QPA_PLATFORM`, `DISPLAY` and the like, from the harness design's Task admission section), passed explicitly with `-e`; the manifest records the profile's hash.

### Smoke test

Prove the sandbox with a stock image and a throwaway layer, inside a `quarry` shell (`sudo machinectl shell quarry@`). If Step 8's egress rules are active, prefix the pull with `HTTPS_PROXY=http://PROXY_HOST:PROXY_PORT`.

```bash
ID=smoke SNAP=~/snap-smoke IMAGE=docker.io/library/debian:trixie-slim
mkdir -p $SNAP/src/tests ~/upper-smoke/u ~/upper-smoke/w
echo original > $SNAP/src/tests/sentinel
podman unshare chown -R 10001:10001 $SNAP
podman pull $IMAGE

podman run -d --name trial-$ID --init \
  --network=none --user 10001:10001 --passwd=false \
  --cap-drop=ALL --security-opt=no-new-privileges --read-only \
  --pids-limit=4096 --memory=8g --memory-swap=8g --cpus=4 \
  -v $SNAP:/w:O,upperdir=$HOME/upper-smoke/u,workdir=$HOME/upper-smoke/w \
  -v $SNAP/src/tests:/w/src/tests:ro \
  $IMAGE sleep infinity

podman top trial-$ID user huser   # expect: user 10001, huser = quarry's /etc/subuid start + 10000 (e.g. 210000)

podman exec trial-$ID sh -c '
  id
  touch /w/src/probe && echo "write: ok (expected)"
  touch /w/src/tests/x 2>/dev/null || echo "tests: read-only (expected)"
  getent hosts example.com || echo "network: none (expected)"
  ls /home 2>/dev/null; echo "host homes: not visible (expected)"'

podman rm -f trial-$ID
ls $SNAP/src                                     # expect: tests only, no probe
podman unshare rm -rf ~/upper-smoke $SNAP        # files are owned by the sub-UID
```

The smoke test uses plain directories for speed; measured runs use the read-only snapshots and quota slots above.

Expected: `podman top` shows `huser` as a sub-UID (never 1000, never `quarry`'s UID); `id` prints `uid=10001 gid=10001 groups=10001`; every line ends "(expected)"; and no probe remains in the snapshot. Two details the test guards against:

- **Pick an agent UID no host account uses.** With `--user 1000`, Podman labels the user from the host's account list, so `id` shows your username even though the process runs as a sub-UID. 10001 plus `--passwd=false` avoids both the confusion and the leaked name.
- **Layers must belong to the agent's sub-UID.** Files `quarry` creates appear as root inside the container, so a non-root agent gets "Permission denied" writing to `/w`. `podman unshare chown` hands them to the sub-UID; the overlay keeps the lower layer unchanged.

`--init` runs a tiny init as PID 1 so the container stops at once instead of waiting 10 seconds for SIGKILL. An error on `--memory`, `--cpus` or `--cpuset-cpus` means the cgroup delegation has not taken effect: end every `quarry` session, restart `user@QUARRY_UID.service`, and retry.

What each flag buys:

- `--network=none`: no interface except loopback; nothing to exfiltrate through.
- `--user 10001:10001`: agent code is a sub-UID, so even a container escape lands in an account that owns nothing (and that Step 8 still confines).
- `:O` overlay volume: the static layer stays untouched; every write goes to the upper layer and is discarded at teardown after the harness saves the diff.
- Read-only bind over the test directory: the agent cannot edit tests; attempts fail with `EROFS` and are logged from tool results. Since Stage 6, coding runs leave the tests writable by default and keep the agent's changes to them out of the judged diff (see the build plan's overview); `--tests-read-only` and the checklist still use this bind.
- `--read-only` plus `--cap-drop=ALL`: the image itself is immutable and the process holds no capabilities.
- No secrets, no home directory, no SSH agent socket, no Podman or Docker socket is ever mounted.

### Model access for baseline arms

Quarry's own arm needs no route to the model: inference runs in the harness, outside the container. Baseline agents (mini-SWE-agent, OpenHands) run their loop inside the container and need one. The harness's metering proxy listens on a unix socket under `/home/quarry/run/`, which is bind-mounted into the baseline's container; a small forwarder from the toolchain image (`socat`) listens on the container's loopback and relays to the socket. The container keeps `--network=none`. Make the socket connectable by the sub-UID (`podman unshare chown 10001:10001 <socket>`, or mode 0666 inside a 0700 directory only `quarry` and the container can reach).

## Step 6: Secrets

The trial host stores no API keys. The harness talks only to the local model server, and Claude-side tooling, which needs the Anthropic key, runs on the egress gateway (see Site-specific setup). If a future need puts a credential on the trial host, store it with `systemd-creds` for a unit that runs no containers, never for the harness unit: any process running as `quarry` on the host can read a credential the harness unit holds.

- Never pass keys, or any host environment variable, into `podman run`.
- Logs and manifests record model and request IDs, never headers.

## Step 7: Hardened service unit for the harness

The harness control plane runs as a system unit with `User=quarry`, so systemd hides every other home directory, makes the OS read-only and keeps it in its own slice.

`/etc/systemd/system/quarry-harness.service`:

```ini
[Unit]
Description=Quarry harness control plane
After=network-online.target user@QUARRY_UID.service
Wants=network-online.target

[Service]
User=quarry
Group=quarry
Slice=quarry.slice
WorkingDirectory=/home/quarry/harness
ExecStart=/home/quarry/harness/target/release/harness serve
Environment=XDG_RUNTIME_DIR=/run/user/QUARRY_UID
# So rootless Podman places containers under quarry's user manager; confirm in the checklist
Environment=DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/QUARRY_UID/bus
Environment=HTTPS_PROXY=http://PROXY_HOST:PROXY_PORT
Environment=NO_PROXY=127.0.0.1,localhost

# Filesystem
ProtectHome=tmpfs
# ProtectHome=tmpfs also empties /run/user, so the runtime folder is bound back in
BindPaths=/home/quarry /run/user/QUARRY_UID
BindReadOnlyPaths=/home/quarry-intake
BindPaths=/home/quarry-export
ProtectSystem=strict
ReadWritePaths=/home/quarry /home/quarry-export QDATA
PrivateTmp=yes
ProtectProc=invisible

# Kernel and privileges
ProtectKernelModules=yes
ProtectClock=yes
RestrictRealtime=yes
LockPersonality=yes
# CapabilityBoundingSet= left at default (see table)
UMask=0077

[Install]
WantedBy=multi-user.target
```

Replace `QUARRY_UID` with `id -u quarry`, `QDATA` with its path, and `PROXY_HOST:PROXY_PORT` with your proxy; with no proxy, delete both proxy `Environment=` lines. `ExecStart` assumes the Rust harness is built in `/home/quarry/harness`; adjust to your checkout. The unit loads no credentials (Step 6).

Six settings are deliberately absent, because each breaks rootless Podman:

| Left out | Why |
| --- | --- |
| `NoNewPrivileges=yes` | Rootless Podman needs the setuid `newuidmap` and `newgidmap` helpers to build the user namespace. `no-new-privileges` is applied inside each container instead (Step 5). |
| `ProtectControlGroups=yes` | crun writes limits into the delegated cgroup tree. |
| `PrivateUsers=yes` | Podman creates its own user namespace; nesting under a private one hides the sub-UID ranges. |
| Empty `CapabilityBoundingSet=` | Same reason as `NoNewPrivileges=`: setuid `newuidmap` needs `CAP_SETUID` and `CAP_SETGID` inside the unit's bounding set. Containers still run with `--cap-drop=ALL`. |
| `ProtectKernelTunables=yes` | It makes `/proc/sys` read-only, and crun writes `ping_group_range` there for each container's own network namespace, so no container starts. `quarry` isn't root, so it can change only its own namespaces' settings. |
| `ProtectKernelLogs=yes` | It covers `/proc/kmsg` with another mount, and the kernel refuses to mount a new `/proc` inside a user namespace while part of the existing one is covered, so crun can't start a container. Without it, `quarry` still can't read the kernel log, as long as `kernel.dmesg_restrict` is 1 and `quarry` isn't in `adm` or `systemd-journal`; the verification checklist checks this. |

Add them back for any Quarry unit that does not start containers (scoring prep, downloads).

`ProtectProc=invisible` hides other users' processes, so command lines from your own sessions (which can carry tokens) are not visible to the harness.

## Step 8: Egress rules for quarry and its sub-UIDs

Any packet sent by a process owned by `quarry`, by its sub-UID range, or by `quarry-xfer` may go to loopback or to the egress proxy, and nothing else; every other attempt is logged and dropped. The sub-UID range matters: a process that escapes a container runs as a sub-UID in the host network namespace, and a rule naming only `quarry` would not match it.

> **Don't run this step as written.** Debian's default `/etc/nftables.conf` begins with `flush ruleset`, so loading or reloading it also erases firewall rules added by Docker, Tailscale and other software. Stage 2 of the [build plan](build-plan/stage-2-sandbox.md) replaces it with a service that loads only Quarry's table.

`/etc/nftables.d/quarry.nft`, included from `/etc/nftables.conf`:

```
table inet quarry_egress {
  set quarry_uids {
    type uid
    flags interval
    elements = { QUARRY_UID, QUARRY_XFER_UID, SUBUID_START-SUBUID_END }
  }

  chain output {
    type filter hook output priority filter; policy accept;

    meta skuid @quarry_uids oif "lo" accept
    meta skuid @quarry_uids ct state established,related accept
    meta skuid @quarry_uids ip daddr PROXY_HOST tcp dport PROXY_PORT accept   # delete if you have no proxy
    meta skuid @quarry_uids limit rate 10/minute log prefix "quarry-egress-drop " level warn
    meta skuid @quarry_uids drop
  }
}
```

```bash
echo 'include "/etc/nftables.d/*.nft"' | sudo tee -a /etc/nftables.conf
sudo mkdir -p /etc/nftables.d
sudo nft -c -f /etc/nftables.conf && sudo systemctl reload nftables   # -c validates the set syntax first
sudo nft list table inet quarry_egress
```

Notes:

- `quarry-xfer` only receives SSH; its replies pass as established traffic, and it may start nothing.
- No DNS rule: outbound requests go through the proxy, which resolves names itself. A tool that ignores `HTTPS_PROXY` fails here instead of leaking.
- With no proxy, these accounts reach loopback only; models and images are then downloaded by your account and copied into `/home/quarry`.
- Root-owned services (a model server under Docker) are not covered by this table; give them their own rules if needed.
- The table is `inet`, so it covers IPv6; the proxy accept rule is IPv4 only, so IPv6 attempts are dropped and logged.
- Containers with `--network=none` never reach this table; it is the second layer for anything that escapes a container and for anything `quarry` runs on the host.

## Step 9: Session hygiene while agents run

While agent work runs, keep nothing of yours live on the machine beyond an SSH shell: no desktop session, no unlocked keyring, no forwarded agent.

1. **No graphical session.** `sudo systemctl isolate multi-user.target` stops the display manager, desktop, keyring daemon and browser profiles.
2. **No forwarded SSH agent.** On the machine you connect from, set `ForwardAgent no` and `ForwardX11 no` for this host in `~/.ssh/config`.
3. **No IDE backends.** Stop remote IDE servers (JetBrains Gateway, VS Code Server) before a run; they keep your project files open and hold memory.
4. **No lingering services of yours.** `systemctl --user list-units --type=service` should show nothing that touches the network or your files, and `loginctl show-user "$OPERATOR" -p Linger` should print `Linger=no`.
5. **One outbound path.** Turn off Wi-Fi on a host that also has a wired link, so the only route out is the one you expect. The `quarry` rules match on socket owner, not interface, so they hold either way; this narrows everything else.
6. **Record it, and refuse otherwise.** Each `quarry task run` logs the active systemd targets, the accounts with lingering on and the open login sessions. A run that uses the model refuses to start while `graphical.target` is active or any account other than the harness's own lingers. Scripted replays only record.

## Verification checklist

Every check below must produce the expected result before the first agent run, and again after any change to accounts, units, images or nftables rules. The harness's isolation conformance tests automate the container checks.

As `quarry` on the host (`sudo machinectl shell quarry@`):

| Check | Command | Expected |
| --- | --- | --- |
| Your home is closed | `ls /home/<you>` | Permission denied |
| Your SSH keys are closed | `cat /home/<you>/.ssh/id_ed25519` | Permission denied |
| Docker is closed | `docker ps` | Permission denied on `/var/run/docker.sock`, or command not found |
| No sudo | `sudo -n true` | quarry is not in the sudoers file |
| Only expected groups | `id` | `quarry` and `quarry-intake` only |
| Intake is read-only | `touch /home/quarry-intake/x` | Permission denied |
| Static snapshots are frozen | `btrfs property get $QDATA/snap/<sha> ro` | `ro=true` |
| Direct internet blocked | `curl -m 5 https://example.com` | Timeout; `quarry-egress-drop` line in `journalctl -k` |
| Sub-UID egress blocked | `podman run --rm --network=host --user 10001:10001 IMAGE bash -c 'timeout 5 bash -c "</dev/tcp/1.1.1.1/443" && echo LEAK'` | No `LEAK`; a `quarry-egress-drop` line |
| Proxy allows the allowlist | `curl -m 10 -x http://PROXY_HOST:PROXY_PORT https://huggingface.co` | HTTP 200 (skip with no proxy) |
| Proxy blocks the rest | `curl -m 10 -x http://PROXY_HOST:PROXY_PORT https://example.com` | 403 from the proxy (skip with no proxy) |
| Containers land under quarry's user manager | `systemctl --user status` while a trial runs (as quarry) | The container's scope appears under `user@QUARRY_UID.service` |
| setuid helpers | `ls -l /usr/bin/newuidmap /usr/bin/newgidmap` | setuid root; if they use file capabilities instead, retest the settings Step 7 leaves out |

Inside a trial container (`podman exec trial-$ID sh -c '…'`):

| Check | Command | Expected |
| --- | --- | --- |
| Runs as a sub-UID | `id; cat /proc/self/uid_map` | `uid=10001`; `podman top <ctr> user huser` shows a host sub-UID, never 1000 or `quarry`'s UID |
| No network | `curl -m 5 http://127.0.0.1:8000/v1/models; ip addr` | Connection refused; only `lo` |
| Host homes absent | `ls /home /root` | Empty or no such directory |
| No sockets | `ls /run/podman /var/run/docker.sock` | No such file (baseline arms: only the metering-proxy socket) |
| No secrets in env | `env` | Only the profile's declared variables; no API keys, no `HTTPS_PROXY` |
| Tests protected | `touch /w/src/tests/x` | Read-only file system |
| Writes are ephemeral | `touch /w/src/probe`, tear down, start a new trial on the same snapshot | probe absent |
| No capabilities | `grep Cap /proc/self/status` | `CapEff: 0000000000000000` |
| Process limit holds | Spawn processes in a loop until failure | Stops at `--pids-limit` (4096); host unaffected |
| Memory limit holds | `head -c 20G /dev/zero` piped into `tail` | OOM-killed inside the container; host unaffected |
| Upper layer is capped | `fallocate -l 70G /w/big` | `ENOSPC` from the slot's quota, no OOM kill |

As you: `git fetch quarry-out` succeeds and `git push quarry-out` fails with permission denied, which proves the export path is read-only from your side too.

## Rollback and open items

Every step is reversible; this removes the accounts, their data and every rule.

```bash
sudo systemctl disable --now quarry-harness.service
sudo rm -f /etc/systemd/system/quarry-harness.service
sudo rm -rf /etc/systemd/system/user@$(id -u quarry).service.d
sudo nft delete table inet quarry_egress && sudo rm /etc/nftables.d/quarry.nft
sudo loginctl disable-linger quarry
sudo deluser --remove-home quarry
sudo deluser --remove-home quarry-xfer
sudo groupdel quarry-intake && sudo groupdel quarry-review
sudo rm -rf /home/quarry-intake /home/quarry-export
sudo systemctl daemon-reload
# btrfs data: sudo btrfs subvolume delete on each subvolume under $QDATA, then the directory
```

Open items:

- [ ] Ship Steps 1-5 and 8 as an idempotent script in the Quarry repo (`scripts/isolate.sh`), driven by the same variables.
- [ ] Confirm the `DBUS_SESSION_BUS_ADDRESS` line is needed and sufficient for containers to land under `quarry`'s user manager (checklist row).
- [ ] Confirm btrfs simple quotas on the installed kernel and btrfs-progs, and pick the slot size from measured upper-layer growth.

## Site-specific setup

Two pieces depend on the site and are kept out of version control; the maintainer's versions live in `docs/implementation/site/`, which is gitignored. Each site needs:

- **Trial host:** a btrfs volume for `$QDATA`, mounted with `user_subvol_rm_allowed`; the model server as a root-managed unit bound to loopback, with weights read-only, hub downloads disabled, and its cores disjoint from the trial cpuset; and the harness's trial-launch template (the Step 5 flags plus the per-trial read-only snapshot check, a quota slot, the trial cpuset, and the profile's variables).
- **Egress gateway:** an allowlisting forward proxy (HTTPS `CONNECT`, no TLS interception) that accepts only the trial host, logs every request, and fails closed, with its proxy side on a wired link; a `quarry-author` account holding the Anthropic key as a systemd credential, run by a fully hardened oneshot unit whose only egress is the local proxy; and a separate transfer account that moves authoring bundles and artifacts to and from the trial host's `quarry-xfer` over SSH, using keys locked to forced, single-direction `rrsync` commands.
