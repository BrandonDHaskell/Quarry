# Stage 2: Sandbox

**Goal:** the harness can start, limit and remove a locked-down container. Qwen doesn't use it yet.

**Status:** In progress

**Needs:** Stage 1 finished. The maintainer makes the host changes below, which need root.

**Read first:** the whole [isolation runbook](../isolation-runbook.md), and "Environment plane" in the [harness design](../harness-design.md).

## Who runs what

| Where | What |
|---|---|
| Maintainer's account, run by Claude | Automated tests using fixed, harmless commands |
| `quarry`, run by the maintainer | Final verification, including disk limits |

Nothing Qwen writes runs in this stage.

## How it works

```text
harness sandbox run --source DIR -- COMMAND
  -> start a container: source read-only underneath, a writable layer on top
  -> run the command with limits
  -> stop everything, save the changes as a diff
  -> remove the container and the writable layer
```

`harness sandbox check` runs every container test in "Done when" and reports pass or fail. The maintainer's verification script runs it too.

## Starting limits

All are settings, and each run records the ones it used. The first four come from the runbook.

| Limit | Value |
|---|---|
| Memory, with no swap | 8 GB |
| CPU | 4 cores |
| Processes | 4,096 |
| Writable layer | 64 GB |
| Temporary files (`/tmp`), counted as memory | 1 GB |
| One command | 2 minutes, or 10 for a build |
| Output from one command | 64 KB kept; the rest is discarded |

## Work items

Work in this order.

**1. Container**
- [x] Start a rootless Podman container with the runbook's restrictions: no network, no capabilities, no new privileges, read-only image, and the limits above.
- [x] Mount the source read-only, with a separate writable layer on top. As `quarry`, refuse a source that isn't a read-only snapshot.
- [x] Mount protected test files read-only.
- [x] Set every environment variable the command gets, including its home folder, language, time zone and number of build jobs. Never pass the host's.
- [x] Make the user ID, source and writable layer settings, because Stage 4 needs different ones for each agent.
- [x] Label each container, so leftovers can be found.

**2. Commands**
- [x] Run one command at a time, with no input, and capture its output up to the cap.
- [x] On timeout, kill and restart the container. This stops everything and keeps the edits, but empties `/tmp`.
- [x] After a normal finish, do the same if the command left anything running.
- [x] Report memory kills, timeouts and full disks as ordinary results.

**3. Finishing**
- [x] Save the changes as a diff from a fresh container that sees the original and the changes. Support added, removed, renamed and binary files, links and permissions.
- [x] Leave out build output, and cap the diff's size.
- [x] Remove the container and writable layer, even after an error.
- [x] At startup, remove this harness's leftover containers and layers, but not those of a run still in progress.
- [x] Log each start, command, result, limit reached and removal in the Stage 1 event log.

**4. Images and source**
- [x] Write a container build file for `polyfetch`: compiler, CMake, Ninja, libcurl, Git and ripgrep, with the base image pinned. Ask before downloading anything.
- [x] Write commands for copying the image to `quarry` as a file through the intake folder, and checking it's the same image.
- [x] Write commands for turning a Git commit into a read-only snapshot, without its history.

**5. Verification**
- [ ] Write automated tests for every attempt listed below. GitHub runs those that don't need containers; Claude runs the rest locally.
- [x] Write one verification script for the maintainer, covering the runbook's whole checklist. It saves its report in the export folder, where Claude can read it.

## Design

**Modules** (`harness/src/sandbox/`): `mod.rs` (settings, slot lock, start, commands, diff, removal), `podman.rs` (calls to Podman), `capture.rs` (output and time limits), `check.rs` (the container checks), `cli.rs` (`harness sandbox run` and `check`).

**Container.** Every flag is built in code and passed as its own argument, never through a shell. The long-running container runs `sleep infinity` under Podman's init, and each command runs in it with `podman exec`. Flags: `--network=none`, `--cap-drop=ALL`, `--security-opt=no-new-privileges`, `--read-only` with `--read-only-tmpfs=false` (so the only writable places are ours), `--user=10001:10001 --passwd=false`, `--hostname=sandbox --no-hosts`, `--log-driver=none`, the limits, and `--unsetenv-all` followed by each variable we set. `/tmp` and the home folder are tmpfs mounts of 1 GB each, counted as memory. An empty file is mounted over `/etc/resolv.conf`, which Podman would otherwise copy from the host.

**Paths in mount options** must be absolute and free of `:` and `,`, which would let a path add mount options. A protected path must be relative, without `..`, and must not pass through a symbolic link, which could mount a host folder.

**Podman's own environment** is cut down to the variables it needs (`HOME`, `PATH`, `XDG_RUNTIME_DIR` and a few more). None of them reach a container.

**Source.** The source must belong to the agent's sub-UID; otherwise the agent can't change files through the overlay. With `require_snapshot` (the default; `--plain-source` turns it off for tests), the source must also be a read-only btrfs snapshot, checked with `btrfs property get`.

**Slots.** A slot is a folder holding a lock file, the writable layer (`upper`, `work`) and the diff's working folders (`work-diff`, `git`). The run holds an exclusive lock on the slot's file for its whole life, so a second run on the same slot is refused. Each container is labeled with its slot. At start, the harness removes this slot's containers and empties its layers, then removes every labeled container whose slot nobody has locked, which means its run ended without cleaning up. A run still in progress holds its lock and is left alone. Locking waits up to a second, because a process another thread is starting can hold a copy of the lock briefly.

**Commands.** Output and errors share one pipe, which is read to the end: the first and last 32 KB are kept, and the rest is counted and discarded. Then:

- **Timeout:** the container is restarted with `podman restart --time=0`, which stops every process in it, keeps the writable layer and empties `/tmp`.
- **Left running:** if `podman top` still lists more than the init and `sleep` (checked twice, 200 ms apart), the container is restarted the same way.
- **Memory kill:** the container's cgroup `memory.events` `oom_kill` count went up. A kill can also stop the whole container when it hits the init; then Podman's `OOMKilled` flag says so, and the container is started again.
- **Full disk:** the command failed and either printed "No space left on device" or a 64 KB probe write to `/w` fails.

**Diff.** The container is stopped, and a fresh one mounts the original at `/a` (read-only), the original plus the writable layer at `/b`, and a scratch folder on the slot's disk at `/g`. Git, with its repository in `/g` and no system or user settings, commits `/a`, adds `/b` with `-f` (so a `.gitignore` can't hide files) and the exclusions, and prints `git diff --cached --binary -M`. This covers added, removed, renamed and binary files, links and modes, and the harness never reads the agent's files itself. A diff larger than 16 MB isn't kept.

**Events**, in the Stage 1 log: `sandbox_start` (settings, image ID, limits, environment, harness version, leftovers removed), `command`, `command_result` (exit code, time, flags, kept output), `limit_reached` (`time`, `memory`, `disk` or `background_processes`), `sandbox_restart` (with the reason), `diff` and `sandbox_remove`.

**Image.** `images/polyfetch/Containerfile` starts from `debian:trixie` pinned by digest and adds g++, CMake, Ninja, libcurl, Git and ripgrep. It records the installed package versions in `/usr/share/quarry/packages.txt`.

**Tests.** Unit tests cover the arguments, limits, paths, locking and output capture, and run on GitHub. The container checks run with `QUARRY_SANDBOX_TESTS=1` (image from `QUARRY_SANDBOX_IMAGE`), and through `harness sandbox check`. The full-disk check needs a quota slot, so it runs only as `quarry` with `--disk-slot`.

## Host setup

Claude prepares exact commands, with a check and an undo for each. The maintainer reviews and runs them.

- [x] **Accounts (runbook Steps 1 and 2):** confirm `quarry` has no extra access, and the maintainer's home folder is closed to it.
- [x] **Folders (Steps 3 and 4):** confirm the one-way intake and export folders. Quarry itself has no intake repo.
- [x] **Disk (Step 5):** set the btrfs options, size limits, two writable-layer slots and a 1 GiB slot for the full-disk check.
- [x] **Resource limits (Step 5):** confirm they work for `quarry`'s containers.
- [x] **Secrets (Step 6):** confirm no keys are stored for the harness.
- [x] **Service (Step 7):** draft it. Stage 3 finishes it, once there's an agent to run.
- [x] **Network (Step 8):** load Quarry's rules from their own service, so other software's rules aren't touched. Include the changes below.

**Changes to the runbook's network rules**
- Don't use Debian's main nftables configuration, which erases other software's rules when loaded. Confirm Docker and Tailscale still work afterwards.
- Block the containers' host users from this machine's own services too. The runbook currently lets an escaped process reach them.
- Give `quarry` no internet access for now. It doesn't need any: images and source arrive through the intake folder, and it can still reach the model server.

## Done when

| Attempt inside the sandbox | Expected result |
|---|---|
| Reach the internet or the model server | Fails |
| Read a home folder, or find a Docker or Podman socket | Nothing there |
| Gain extra privileges, or run as a real account on the host | Fails |
| Find host environment variables | Only the ones we set |
| Change the original source or a protected test | Fails, or leaves the original unchanged |
| Use too much memory or too many processes | Stopped; the host is unaffected |
| Fill the disk | Clean "no space" error; tested as `quarry` |
| Print endless output | Capped, then stopped at the time limit |
| Outlive its time limit, including in the background | Stopped, with nothing left running and earlier edits kept |
| Leave a link pointing outside the sandbox | Saved as a link; its target is never read |
| See files from an earlier run | Nothing there |

Also:

- **Crash:** after the harness is killed mid-run, the next start cleans up.
- **Diff:** applied to a clean copy of the source, it gives the same files, apart from build output.
- **Real build:** `polyfetch` builds offline in the sandbox as `quarry`.
- **Escape:** a harmless test process running as a container's host user can't reach the internet or this machine's services.
- **Log:** it alone shows what the sandbox did.
- **Checklist:** the maintainer has run the verification script as `quarry`. Every runbook check passes, except those that need the Stage 3 service, a proxy, the transfer account or baseline agents.

## Not in this stage

- Anything Qwen writes, and connecting Qwen's tools to the sandbox
- The Docker fix, and running the harness as a service
- A separate host user for each agent
- Internet access for `quarry` through a proxy

## Decisions and notes

- **Plan approved** by the maintainer on December 11, 2026, including no internet access for `quarry` for now.
- **Testing account:** the maintainer approved sandbox tests under their own account, limited to harmless commands Claude wrote.
- **Prototype, December 11, 2026**, under the maintainer's account:
  - The runbook's container restrictions work, apart from disk limits, which need `quarry`'s storage.
  - A timeout on `podman exec` leaves the command running. Killing and restarting the container took 0.06 seconds, stopped everything and kept the edits.
  - Running out of memory kills the command but not the container, and Podman doesn't report it. Read the container's memory event count instead.
  - A container limited to 2 CPUs still sees all 32, so builds must be told how many jobs to run.
  - The harness can't read every file an agent creates, which is another reason to make the diff inside a container.
- **Detailed plan approved** on December 11, 2026, with three decisions: keep the first and last 32 KB of each command's output; `quarry` may reach only the model server's port on loopback (the overview lists this difference from the runbook); and Claude may run the container tests repeatedly under the maintainer's account. The maintainer also approved downloading Debian packages for the `polyfetch` image.
- **Image:** `localhost/quarry-polyfetch:1` (g++ 14.2, CMake 3.31, Ninja 1.12, Git 2.47, ripgrep 14.1). The base image is pinned by digest, but packages are whatever Debian trixie had at build time; their versions are saved in the image. Pinning them through Debian's snapshot archive can wait for the benchmark.
- **`/tmp` and the home folder** are separate 1 GB tmpfs mounts, both counted as memory. With `--read-only-tmpfs=false`, Podman adds no other writable folders apart from `/dev/shm` (64 MB).
- **Host details Podman would leak:** it copies the host's `/etc/resolv.conf` into the container, so an empty file is mounted over it. It sets `HOSTNAME`, which is `sandbox` and now in our list.
- **Memory kills, December 11, 2026:** the kernel sometimes kills the container's init instead of the command, which stops the container. The harness then reads Podman's `OOMKilled` flag and starts the container again; the edits survive because the layer is on disk.
- **Diff limits:** Git doesn't record empty folders, so a folder whose only contents are excluded build output disappears. A folder named `.git` inside the source, and its contents, aren't saved; a nested repository is saved as a submodule entry, without its files. `.gitignore` files in the source are ignored, so nothing an agent writes can hide from the diff.
- **Git's working files for the diff** live in the slot, on disk, rather than in `/tmp`: committing the original copies every file, which for LibreOffice is far more than 1 GB. That disk use counts against the slot's quota.
- **Full-disk check, December 11, 2026:** the first run as `quarry` wrote zeros into a 64 GB slot. `/scratch` compresses with zstd, so zeros took almost no space, never reached the limit, and the check ran until its time limit. It now writes 2 GiB of random data into `upper/disk-test`, a third slot limited to 1 GiB, and finishes in seconds.
- **Intake repo, December 11, 2026:** `git init --shared=0640` cleared the set-group-ID bit, so `HEAD`, `config`, `objects` and `refs` kept the maintainer's group and `quarry` couldn't read them. `stage-intake.sh` now makes the repo fresh with a plain `git init` under umask 0027, and checks that every file has group `quarry-intake` and isn't group-writable. Because the repo belongs to the maintainer, Git refuses to serve it to `quarry` ("dubious ownership"). `git -c safe.directory=...` doesn't help, since Git drops those settings for the local `upload-pack` process, so `verify.sh` passes the setting through `--upload-pack` instead (tested as another user in a user namespace).
- **Verification as `quarry`, December 12, 2026:** `verify.sh` passed with 0 failures. The runbook checklist, the 15 container checks (full-disk on the 1 GiB slot), a `polyfetch` build from a read-only snapshot and a real kill -9 crash test all passed. Deleting the snapshot afterwards with `snapshot.sh --delete` worked. The report says the default target is `graphical.target` with the display manager active; the runbook's Step 9 session hygiene is for Stage 3.
- **Snapshots run in `quarry`'s user namespace, December 12, 2026:** after the files are given to the agent's sub-UID, `quarry` no longer owns the subvolume, and the kernel lets only the owner snapshot one ("Operation not permitted"). `snapshot.sh` runs its btrfs steps through `podman unshare`, where `quarry` has owner rights over its sub-UIDs. Deleting a read-only snapshot as a regular user also needs it made writable first, which `--delete` does.
- **Full disk, confirmed December 12, 2026:** a full btrfs quota slot fails writes with "Disk quota exceeded" (`EDQUOT`), not the runbook's "No space left on device". The harness accepts either, and its probe write catches both.
- **Slot locks** wait up to a second: in the test suite, a process another thread was starting held a copy of a slot's lock file for a moment and made a slot look busy.
- **Snapshots** check out the commit through a temporary Git index, not `git archive`, which leaves out files marked `export-ignore`. Submodules aren't included.
- **Verification as `quarry`** needs the maintainer in `quarry-review` to read the report; the account isn't in it yet (runbook Step 1).
- **Podman's `oom` file:** after a memory kill, Podman's monitor (conmon 2.1.12) writes an empty `oom` file into the folder `podman exec` was started from. The harness runs Podman from the slot folder, so the file lands there and is removed with the layers.
