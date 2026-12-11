# Stage 2: Sandbox

**Goal:** the harness can start, limit and remove a locked-down container. Qwen doesn't use it yet.

**Status:** Not started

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
- [ ] Start a rootless Podman container with the runbook's restrictions: no network, no capabilities, no new privileges, read-only image, and the limits above.
- [ ] Mount the source read-only, with a separate writable layer on top. As `quarry`, refuse a source that isn't a read-only snapshot.
- [ ] Mount protected test files read-only.
- [ ] Set every environment variable the command gets, including its home folder, language, time zone and number of build jobs. Never pass the host's.
- [ ] Make the user ID, source and writable layer settings, because Stage 4 needs different ones for each agent.
- [ ] Label each container, so leftovers can be found.

**2. Commands**
- [ ] Run one command at a time, with no input, and capture its output up to the cap.
- [ ] On timeout, kill and restart the container. This stops everything and keeps the edits, but empties `/tmp`.
- [ ] After a normal finish, do the same if the command left anything running.
- [ ] Report memory kills, timeouts and full disks as ordinary results.

**3. Finishing**
- [ ] Save the changes as a diff from a fresh container that sees the original and the changes. Support added, removed, renamed and binary files, links and permissions.
- [ ] Leave out build output, and cap the diff's size.
- [ ] Remove the container and writable layer, even after an error.
- [ ] At startup, remove this harness's leftover containers and layers, but not those of a run still in progress.
- [ ] Log each start, command, result, limit reached and removal in the Stage 1 event log.

**4. Images and source**
- [ ] Write a container build file for `polyfetch`: compiler, CMake, Ninja, libcurl, Git and ripgrep, with the base image pinned. Ask before downloading anything.
- [ ] Write commands for copying the image to `quarry` as a file through the intake folder, and checking it's the same image.
- [ ] Write commands for turning a Git commit into a read-only snapshot, without its history.

**5. Verification**
- [ ] Write automated tests for every attempt listed below. GitHub runs those that don't need containers; Claude runs the rest locally.
- [ ] Write one verification script for the maintainer, covering the runbook's whole checklist. It saves its report in the export folder, where Claude can read it.

## Host setup

Claude prepares exact commands, with a check and an undo for each. The maintainer reviews and runs them.

- [ ] **Accounts (runbook Steps 1 and 2):** confirm `quarry` has no extra access, and the maintainer's home folder is closed to it.
- [ ] **Folders (Steps 3 and 4):** confirm the one-way intake and export folders. Quarry itself has no intake repo.
- [ ] **Disk (Step 5):** set the btrfs options, size limits and two writable-layer slots.
- [ ] **Resource limits (Step 5):** confirm they work for `quarry`'s containers.
- [ ] **Secrets (Step 6):** confirm no keys are stored for the harness.
- [ ] **Service (Step 7):** draft it. Stage 3 finishes it, once there's an agent to run.
- [ ] **Network (Step 8):** load Quarry's rules from their own service, so other software's rules aren't touched. Include the changes below.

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
