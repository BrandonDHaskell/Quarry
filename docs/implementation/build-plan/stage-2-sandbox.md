# Stage 2: Sandbox

**Goal:** the harness can start, limit and remove a locked-down container. Qwen doesn't use it yet.

**Status:** Not started

**Read first:** Step 5 and the verification checklist in the [isolation runbook](../isolation-runbook.md), and "Environment plane" in the [harness design](../harness-design.md).

## Who runs what

| Where | What |
|---|---|
| Maintainer's account, run by Claude | Automated tests using fixed, harmless commands |
| `quarry`, run by the maintainer | Final verification, including disk limits |

Nothing Qwen writes runs in this stage.

## Work items

**Container**
- [ ] Start a rootless Podman container with the runbook's restrictions: no network, no capabilities, no new privileges, read-only image, and process, memory and CPU limits.
- [ ] Mount the source read-only, with a separate writable layer on top.
- [ ] Pass only the environment variables we choose; never the host's.
- [ ] Make the user ID and writable layer settings, because Stage 4 needs different ones for each agent.

**Commands**
- [ ] Run a command inside, with captured output, an output cap and a time limit.
- [ ] On timeout, stop the command and everything it started.
- [ ] Save the changes as a diff, then remove the container and its writable layer.
- [ ] Clean up containers left by a harness crash.

**Verification**
- [ ] Write automated tests for every check below.
- [ ] Write one script for the maintainer to run as `quarry`.
- [ ] Compare the host with the runbook, and list anything missing for the maintainer to apply.

## Done when

| Attempt | Expected result |
|---|---|
| Reach the internet or the model server | Fails |
| Read a home folder or find a Docker or Podman socket | Nothing there |
| Change the original source or a protected test | Fails, or leaves the original unchanged |
| Use too much memory or too many processes | Stopped; the host is unaffected |
| Fill the disk | Clean "no space" error; tested as `quarry` |
| Outlive its time limit, including in the background | Stopped, with nothing left running |
| Crash the harness mid-run | Next start cleans up |

The maintainer has also run the verification script as `quarry`, and it passes.

## Known problems to solve

- **Stopping a command:** killing `podman exec` can leave its process running in the container. Prototype this first. Killing the container's whole control group and restarting it over the same writable layer is one option.
- **Disk limits:** the runbook uses btrfs limits, which the development account doesn't have.
- **Reading the diff safely:** the harness must not follow symbolic links an agent leaves behind, or load Git settings and hooks from the agent's copy.

## Details to settle

- Which base image to use and who downloads it.
- Memory, CPU, process and time limits for `polyfetch`.

## Decisions and notes

- **Testing account:** the maintainer approved sandbox tests under their own account, limited to harmless commands Claude wrote.
