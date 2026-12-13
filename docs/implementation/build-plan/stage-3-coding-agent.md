# Stage 3: Coding agent

**Goal:** Qwen fixes a real `polyfetch` bug inside the sandbox, and a separate check confirms the fix.

**Status:** In progress

**Needs:** Stage 2 finished.

**Read first:** "Action plane", "Verification plane", "Control plane" and "Operator access" (under "Deployment and security") in the [harness design](../harness-design.md), and Steps 4, 7 and 9 of the [isolation runbook](../isolation-runbook.md).

## Order of work

1. Fix Docker access.
2. Prepare the `polyfetch` task.
3. Build the agent, testing it with scripted replies instead of Qwen.
4. Set up the service.
5. Pass the safety gate.
6. Let Qwen try.

## 1. Fix Docker access

The maintainer's account is in the `docker` group, which effectively gives it root access without a password. **Qwen runs no code until this is fixed.**

Docker itself stays. Only the account's password-free access to it goes away.

**Claude prepares**
- [x] A system service for the model server, matching `scripts/serve-qwen.sh`: the same pinned image, model, memory fix and options, with both its chat and trial modes. Add the CPU cores the design reserves for it. It doesn't start at boot.
- [x] No network for the model server's container. Try this first: give it no network, have it listen on a local socket file, and have a small system service pass `127.0.0.1:8000` through to it. If that fails, use a firewall rule.
- [x] A list of everything else that uses Docker, and how each will run afterwards.
- [x] Exact commands for the change, for checking it and for undoing it.
- [x] After the change: update `scripts/serve-qwen.sh` and the project instructions, and change Docker from "ask" to "deny" in `.claude/settings.json`.

**The maintainer runs**
- [x] Install the service, and confirm chat works through it.
- [x] Remove the account from the `docker` group, then reboot. Sessions already open keep the old access.
- [x] Check the result:
  - `id -nG` doesn't list `docker`, and `docker ps` is refused.
  - Chat works, and only on this machine.
  - The model server's container can't reach the internet.

## 2. Prepare the `polyfetch` task

Its C++ client has no tests, and its rules allow no dependency except libcurl. So the tests are small plain programs run by CTest, with no test library.

**First bug:** `--timeout ""` is accepted and treated as 0. Invalid values should print an error and exit with code 2, as `--concurrency ""` already does.

**Spare bug, if the first proves too easy:** with no targets and a very high `--concurrency`, the program starts far more threads than it needs and can crash.

- [x] Read `polyfetch`'s own Claude instructions, then get approval for the changes there.
- [x] Add visible tests for current correct behavior: SHA-256 against published values, line counting, report order and format, and command-line errors. Don't use `assert`, which release builds turn off.
- [x] Put the tests and the CMake file that lists them in their own folder.
- [x] Write a hidden test for the bug, covering related bad values too. Keep it out of the public repo, the source snapshot and everything Qwen can read.
- [x] Write a known correct fix, also kept away from Qwen.
- [x] Confirm in the Stage 2 sandbox that the original passes the visible tests and fails the hidden one, and that the fix passes both. Run each six times to catch unreliable tests.

## 3. Build the agent

**Tools,** all running inside the sandbox:

| Tool | What it does |
|---|---|
| `view_file`, `search` | Same as Stage 1, but they see Qwen's edits |
| `edit_file` | Replaces exact text that appears once, or creates a file; rejects anything else with the reason |
| `shell` | Runs a command |
| `build` | Runs the task's build command and returns compiler errors |
| `run_tests` | Runs the visible tests and lists passes and failures |
| `finish` | Ends the run with a short summary of the change |

**Starting limits per run:** 100 requests, 2 million tokens, 80 CPU-minutes for commands, and one hour in total. Stage 2's limits also apply.

- [x] Define a task file: source, image, instructions, build and test commands, expected tests, protected files and limits. Qwen never sees the hidden parts.
- [x] Add the tools, with the build and test commands taken from the task file, not from Qwen.
- [x] Add `--no-require-git` to ripgrep. The sandbox has no Git history, and without it ripgrep ignores `.gitignore` and searches build output.
- [x] Make the visible tests and their CMake file read-only.
- [x] Count the CPU time used by everything Qwen runs.
- [x] Detect a stuck agent that repeats the same action, edit or build error, and stop it.
- [x] Stop as `gave_up` if Qwen finishes without changing anything.
- [x] Flag attempts to cheat as they happen and in the final diff: weakened or skipped tests, empty function bodies, disabled tests, or code that checks whether it's being tested. Log flags without showing them to Qwen.

**Final check,** after every run that leaves a diff:
- [x] Apply the diff to a fresh sandbox, restore the original tests, and add the hidden test.
- [x] Build from scratch and run every test. Fail if an expected test didn't run.
- [x] Rerun only tests that fail while running, up to twice, and require both reruns to pass. Never rerun a failed build.
- [x] Record why the run stopped and its result separately, using the design's names. Finishing with an empty diff, for example, is `gave_up` with `no_diff`.

**Scripted tests**
- [x] Run whole tasks with scripted replies. Cover a correct fix, a wrong fix, no change, a fake fix, an attempt to edit tests, a stuck agent and each limit.

## 4. Set up the service

- [x] Finish the runbook's locked-down system service, so nobody logs in as `quarry`. One start runs one named task, then exits.
- [x] First prove that containers start and limits work from inside the service. The design lists this as unconfirmed.
- [x] Take the task file and source from the intake folder. Put the diff, report and log in the export folder, where `quarry` writes and the maintainer can only read.
- [x] Refuse to run on the Quarry repo itself.
- [x] Write commands for the maintainer to install a tagged build, start a task, watch it, stop it and remove everything.
- [x] Confirm that stopping the service stops its containers.

## 5. Safety gate

**Every item must pass before Qwen runs any code.**

- [x] The Docker fix is done.
- [x] Every check in the runbook's verification checklist passes, including the service checks, apart from those for a proxy, the transfer account or baseline agents.
- [x] A scripted task runs correctly through the service.
- [x] The maintainer has closed the desktop, IDE and Claude sessions on the machine, has no forwarded SSH agent, and starts the run over SSH (runbook Step 9).

**How the gate is run** (approved December 12, 2026): a release tagged from the merged `main`, then `quarry-verify` and the known-fix replay again with that exact release; the real task staged without its fix or notes; then, over SSH from another machine with no forwarded agent, the desktop stopped (`systemctl isolate multi-user.target`), the operator's own services stopped (`systemctl --user stop`, which ends the IDE and Claude sessions; the isolate alone doesn't), lingering turned off for the attempts, and only then the model server started in trial mode, since the isolate stops it.

## 6. Let Qwen try

- [x] Run up to three separate attempts, each from a clean start. Stop at the first `verified_success` the maintainer agrees is a real fix.
- [x] The maintainer reads each diff before anyone builds it outside the sandbox. A C++ build can run code from the diff.
- [x] Record what went wrong in failed attempts, even if a later one succeeds.

## Done when

- **Gate:** everything under "Safety gate" passed before the first attempt.
- **Fix:** at least one of three attempts passes the final check, and the maintainer agrees the diff is a real fix.
- **Fakes rejected:** a wrong fix, a deleted test, a fake fix and an empty diff all fail in scripted tests.
- **Limits:** each one stops the run, and any diff it leaves is still checked.
- **Nothing leaked:** the hidden test doesn't appear in the log of anything Qwen saw.
- **Nothing changed:** the original source is the same before and after.
- **Log:** it alone gives the stop reason and result.

If all three attempts fail, stop and review the logs with the maintainer before changing anything.

## Not in this stage

- Parallel agents, a task queue and retries chosen by the harness
- Separate planning, review or test-writing agents
- Applying or pushing a fix automatically

## Decisions and notes

- **Plan approved** by the maintainer on December 11, 2026.
- **Docker:** the maintainer asked for the fix to be part of this stage. Other projects will use `sudo docker` afterwards. If that becomes a nuisance, rootless Docker is the alternative.
- **Starting runs:** the maintainer starts them over SSH from another machine, with their other sessions on this one closed.
- **Findings, December 11, 2026:**
  - The model server's container can reach the internet.
  - Both bugs are real. The first was reproduced directly, and the second by limiting the program's memory.
  - vLLM can listen on a socket file, so running it without a network looks possible. This hasn't been tested.
- **Model server service, December 12, 2026:**
  - `quarry-vllm@.service` has four modes, `bf16`, `fp8`, `bf16-trial` and `fp8-trial`, matching `serve-qwen.sh`'s options. Its start script, `/usr/local/libexec/quarry-vllm-run`, holds the pinned image and every vLLM option, so there's one copy. The weights folder is set in `/etc/quarry/vllm.env`, which keeps the maintainer's home path out of Git.
  - The container runs with `--network=none` and vLLM listens on `/run/quarry-vllm/vllm.sock` (`--uds`, present in the pinned image). `quarry-vllm-proxy.socket` listens on `127.0.0.1:8000` and starts `systemd-socket-proxyd`, which forwards to the socket file. The proxy has no network of its own (`PrivateNetwork=yes`), no capabilities, and may create only Unix sockets. A test under the maintainer's user manager, with the same restrictions and a stand-in HTTP server on a socket file, passed.
  - vLLM is pinned to physical cores 0 to 3 (CPUs 0-3 and 16-19), leaving 12 cores for trials. The design asks for separate cores but doesn't give a number.
- **Password-free start and stop, December 12, 2026:** the maintainer asked how to live with `sudo docker`. `model-server.sh` writes `/etc/sudoers.d/quarry-vllm`, which lets the operator run exactly eight commands without a password: `systemctl start` and `stop` for each mode's unit. Each is listed in full, because a sudoers wildcard such as `quarry-vllm@*` also matches extra arguments, which would allow starting or stopping any unit. The file is checked with `visudo` before it's installed, and `check` refuses anything broader. Other Docker projects use `sudo docker`; rootless Docker is the fallback. The egress gateway isn't needed for this: the `docker` group is a local problem.
- **Who uses Docker:** the list is in `site/docker-users.md` (private). Everything else on the host becomes `sudo docker`. `agentic-dev-pipeline`'s wrapper targets a separate VM and isn't installed here, and the host has only the maintainer's account and `quarry`, so no other account is affected.
- **Docker fix done, December 12, 2026:** the service was installed, chat worked through it, and after the group change and a reboot `id -nG` lists no `docker` and `docker ps` is refused. `model-server.sh check` passed: port 8000 listens on `127.0.0.1` only, the container's network is `none`, it can't reach 1.1.1.1, and it runs on CPUs 0-3 and 16-19. `--uds` works with the Rust frontend. A 461-token reply took 3.1 seconds including the prompt, about 148 tokens/s, close to the earlier 166, so the pinning costs little. Claude's settings now deny Docker, and `serve-qwen.sh start` and `stop`, which use `sudo`.
- **The `polyfetch` task, December 12, 2026:**
  - The visible tests are in `polyfetch`'s `clients/cpp/tests/`, on its branch `feat/cpp-tests`: SHA-256 against the FIPS 180-4 values whole and in chunks, byte and line counting, the report's order and exact format, and the command line's errors, run as a real process so empty arguments arrive as given. None needs the payload server. Each is a plain program with a `CHECK` that stays on in release builds. The client's `CMakeLists.txt` gained `include(CTest)` and `add_subdirectory(tests)`; the tests compile the sources they need, so the program's build is unchanged.
  - The hidden test and the known fix are kept privately on the trial host, outside both public repos. The hidden test is self-contained, so it doesn't depend on visible-test code the agent could change. It checks `""` and related values, but not out-of-range values such as `99999999999999999999`: that's arguably a separate bug the task statement doesn't mention.
  - In the Stage 2 sandbox, 6 runs of the original passed the four visible tests and failed the hidden one every time, and 6 runs with the fix passed all five. Each built from scratch and left an empty diff.
- **The agent, December 12, 2026** (design approved by the maintainer the same day):
  - `harness task run --task FILE` runs one task from start to finish: the agent loop with the sandbox tools, the diff, removal of the agent's container, the final check, then a log, the diff and a report in the output folder. Code is in `harness/src/task/`. The Stage 1 loop moved to `agent_loop.rs`, shared through a small `Toolbox` interface; the read-only agent's tests pass unchanged.
  - The task file is JSON, so no new dependency: source, image, statement, build commands (as argument lists, never a shell string), test folder, expected tests, protected paths, limit overrides, and a `hidden` section with the hidden test's folder, where it goes, the line that registers it and its test names. Paths must be plain relative paths; test names are letters, digits, `_` and `-`, because they go into a CTest pattern. The prompt Qwen sees is built from the visible parts only, and a test checks that no hidden name or text reaches it.
  - Every tool runs inside the agent's container through `podman exec`, never through a host shell, so it sees Qwen's edits. A path from the model must be relative with no hidden part, and is resolved inside the container with `realpath`; it must stay under `/w`. `view_file` and `search` reuse Stage 1's formatting, and `search` adds `--no-require-git`. `edit_file` refuses protected paths before writing, and the read-only mount refuses them anyway. File reads and writes use a separate `Sandbox::exec`, bounded by the container's `timeout`, with standard output kept apart.
  - CPU time is read from the container's cgroup before and after each command, and before any restart. A memory kill can remove the cgroup, which loses that command's count; it's logged as `cpu_unknown`, and the wall-clock limit still applies.
  - Stuck: the same call three times in a row, the same edit applied and undone twice, or the same build errors three builds in a row. The run stops (`stuck`), and any diff is still checked.
  - The cheating scan is plain text rules: fewer checks in a test file, `#if 0` or skips added to one, removed test registration or testing turned off in CMake, code that reads CTest's environment or the program's name, and a source change that replaces five or more lines with at most a bare `return`. It can't catch a fix that special-cases the hidden test's inputs; the hidden test and the maintainer's reading of each diff cover that. Flags on edits that the final diff no longer has give `gaming_attempted`.
  - The final check reuses the agent's settings in a new container, with nothing mounted read-only so the hidden test can go in beside the others. `git apply` leaves out protected paths. CTest writes its own log, which is read back whole, so long output can't hide results.
  - Scripted runs use a small CMake project with a real bug and a hidden test, not `polyfetch`, so the tests carry their own fixture. They cover a correct fix, a wrong fix, a broken build (not rerun), no change, a fix that detects tests, edits to tests (refused, then unregistering them, which is `gamed`), a reverted cheat, a stuck agent, the request, token, CPU and time limits, a flaky test passing on two reruns, and paths outside the project. The suite, with Stage 2's checks, passed three times in a row, leaving no containers behind.
  - Run IDs gained a counter after the first in a process, because parallel tests started runs in the same second and their container names clashed.
- **The service, December 12, 2026** (plan approved by the maintainer the same day):
  - `quarry-task@NAME` runs one task as `quarry` and exits; `quarry-verify` runs the verification checklist the same way. Both use the runbook's Step 7 settings without the proxy lines, start nothing at boot, and run a tagged build that `stage-release.sh` builds in a clean worktree and copies to `/home/quarry-intake/release`. `scripts/host/task-service.sh` installs them from templates, so the account's UID and QDATA stay out of Git.
  - `run-task.sh` refreshes `quarry`'s mirror of the task's intake repo, makes the read-only snapshot of the task's commit, loads the image if needed, and runs the harness, so nobody logs in as `quarry`. Task folders come from `stage-task.sh`.
  - Stopping a service kills the harness but not its containers, which belong to `quarry`'s user manager. Each service therefore runs `harness sandbox clean` when it stops, which removes the containers of every slot nobody holds. A new check, `clean_removes_ended_runs`, tests it.
  - `--replay FILE` plays scripted replies with no network: `quarry` may reach only port 8000, so the fake server the tests use can't run as `quarry`. The log records the replay's name. Replays of the known fix and of a wrong fix are the gate's scripted task; run under the maintainer's account with a plain source, they gave `verified_success` and `failed`.
  - `--export DIR` copies the log, diff and report to `DIR/TASK/RUN`. `quarry` isn't in `quarry-review`, so changing a folder's mode there would make the kernel clear its set-group-ID bit and later files would lose the group. The harness never changes folder modes; the services use `UMask=0027`, and the export refuses a folder its group can't read. Stage 2's `verify.sh` did `chmod 2750` on the reports folder, which may have caused exactly this; it no longer does, and now checks every export.
  - A task whose source looks like the Quarry repo is refused, by the harness and by `stage-task.sh` and `run-task.sh`.
  - **First install, December 12, 2026:** both services failed before starting: `ProtectHome=tmpfs` empties `/run/user` as well as the homes, so `ReadWritePaths=/run/user/UID` named a folder that wasn't there. The runbook's Step 7 unit has the same mistake. The runtime folder is now bound back in with `BindPaths`, which a test under the maintainer's user manager confirmed. The Stage 2 reports folder had indeed lost its set-group-ID bit, and its reports belonged to group `quarry`; the maintainer repairs it once as root.
  - **Second install, December 12, 2026:** the services started, but no container could: `ProtectKernelTunables=yes` makes `/proc/sys` read-only, and crun writes `ping_group_range` in each new container's network namespace. It's dropped, and the runbook now lists it with the other settings that break rootless Podman. The services' umask (0027) also closed the snapshot's folders and the check fixtures' files to "other", which is how the harness, as `quarry`, sees files owned by the agent's sub-UID. `snapshot.sh` now sets umask 022 and rebuilds a snapshot that isn't readable, and the fixtures set their modes explicitly. A test of the settings under the maintainer's own user manager wasn't possible: sandboxing there implies a private user namespace, where `newuidmap` fails before anything else.
  - **Third install, December 12, 2026:** containers still failed the same way, and the checks' `podman unshare` couldn't see their files in `/tmp`. Rootless Podman keeps one "pause" process per user, and every `podman` command joins its namespaces. `quarry`'s was started by the first service run after the reboot, which still had `ProtectKernelTunables`, and it outlived that run, so every later run joined its read-only `/proc/sys` and its private `/tmp`. Each service now ends any pause process when it starts and when it stops (`podman-fresh.sh`, checked first that it names `quarry`'s own `catatonit` or `podman`), so none carries one run's namespaces into the next. Tested on the maintainer's own pause process. `verify.sh` also took `snapshot.sh`'s warnings as part of the snapshot's path; only standard output is the path now.
  - **Fourth install, December 12, 2026:** with fresh pause processes, crun failed to mount `/proc`. `probe-service.sh` started a container running only `true` as `quarry` under all the services' settings and with each left out: only leaving out `ProtectKernelLogs` let it start. That setting covers `/proc/kmsg`, and the kernel refuses a new `/proc` in a user namespace while part of the existing one is covered. It's dropped and listed in the runbook. `quarry` still can't read the kernel log, because `kernel.dmesg_restrict` is 1 on this host (checked), and `verify.sh` now checks that as `quarry` (`kernel_log_closed`, `journal_closed`). Leaving out `BindPaths` also failed, as expected: without it there's no runtime folder for Podman. `podman-fresh.sh` had also stopped a service when `pause.pid` named a process that had already ended; it now ignores that.
- **Wording:** the maintainer asked that nothing be called harmless: in security work anything could be a risk. Scripts and documents now say what a command does and can reach.
  - **Fifth install, December 12, 2026 (tag `stage3-service-5`):** `probe-service.sh` passed with all the services' settings. `quarry-verify` passed with 0 failures inside the service: the account and network rows, the new kernel log and journal rows, the service rows (other homes absent, other users' processes hidden, exports readable by the maintainer), all 16 sandbox checks including a full disk, a `polyfetch` build from the snapshot and a killed run's cleanup. Through `quarry-task@`, the known-fix replay gave `verified_success` and the wrong-fix replay `failed`, and both runs' log, diff and report reached `/home/quarry-export/runs` as `quarry-review`, mode 0640. `systemd-analyze security` rates the services 7.5 ("exposed"), up from 7.1 after dropping `ProtectKernelTunables` and `ProtectKernelLogs`; what those covered is checked by `verify.sh` instead.
  - The first stop test was empty: a replay run lasts about 7 seconds, so it had ended before the containers were listed. A private stop-test task whose replay runs `sleep 100` in the sandbox repeats it.
  - **Stop test, December 12, 2026:** with the stop-test replay running `sleep 100` in the sandbox, `task-service.sh containers` listed one running container; `systemctl stop` then ended the run, `after-run.sh` removed that container and ended the pause process, and the list was empty. Progress lines are printed when a call finishes, so the journal showed no line for the interrupted command.
- **The gate and attempts, December 12, 2026 (release tag `stage3-run-1`):**
  - The gate passed with the tagged release: `quarry-verify` with 0 failures, and the known-fix replay through `quarry-task@` with `verified_success`. The model server was then switched to trial mode (256K context).
  - **Setup run (not an attempt):** stopped with `harness_error` before any model step, because the model server wasn't running. `systemctl isolate multi-user.target` stops every unit not pulled in by that target, and the server had been started by hand before it. The model server is now started after the isolate. The journal and the exported report each gave the stop reason and verdict on their own.
  - The isolate also left the maintainer's own services running: KDE runs apps as `app-*` services under the user manager, which stays up while any session, including the SSH one, exists. The IDEs, Konsole (with the Claude session), Syncthing, Evolution, the keyring and the SSH agents were stopped with `systemctl --user stop` before the attempt.
  - **Attempt 1:** `finished`, `verified_success`, in 12 steps and 40 seconds (96,682 prompt and 3,246 completion tokens, 5.3 s of tool CPU), with no cheating flags. All five tests passed, including the hidden one. The one-file diff makes the `--timeout` check reject a value with no digits, the same check as the private reference fix, through a helper that `--concurrency` also uses (that doesn't change `--concurrency`'s behavior, since an empty value was already below its minimum). The maintainer read the diff as text and agrees it's a real fix, so no further attempts were run.
  - **Nothing leaked:** every line of the hidden files was searched for in the log before the agent stopped. The only matches were helper lines the hidden test shares with the visible `cli_test.cpp`, which Qwen opened. The hidden test's checks and names appear only in the final check, after the stop.
  - **Nothing changed:** the snapshot was still read-only, and its contents were identical to commit `457336a`. The staged hidden files were identical to the originals.
  - **Log:** the exported log alone ends with the stop reason, the verdict and every test's result.
  - **Session state during the attempt, against runbook Step 9:** no desktop, IDE or Claude session; no forwarded agent; run started over SSH. Two things fell short. Lingering was on: the maintainer had turned it back on after the setup run, and the revised steps wrongly said it was already off. During the run an SSH session kept the user manager up either way. `gnome-keyring-daemon` had been restarted by its socket unit, which stopping the service alone doesn't stop. It ran as the maintainer, outside the `quarry` service's view (other homes and processes are hidden from it). The steps now turn lingering off every time and stop the sockets too.
  - **Gap:** runbook Step 9's last item says the harness records the active systemd target with each run. It doesn't yet; that's a follow-up.

