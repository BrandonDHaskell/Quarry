# bedrock: host setup

`bedrock` is the part of Quarry that sets up the host (see [docs/components.md](../../docs/components.md)). It also holds `stage-release.sh`, which builds a release for `quarry`, and `verify.sh`, the checklist `quarry-verify` runs.

These scripts make the host changes in [Stage 2](../../docs/implementation/build-plan/stage-2-sandbox.md#host-setup) and [Stage 3](../../docs/implementation/build-plan/stage-3-coding-agent.md#1-fix-docker-access). They need root, so the maintainer reviews and runs them; Claude doesn't. Each one has `check`, which changes nothing, plus a way to apply and undo the change. Run `check` after applying.

## Stage 2: sandbox

Set two values first: `OPERATOR`, your everyday account, and `QDATA`, quarry's folder on the btrfs filesystem (the runbook's default is `/srv/quarry-data`).

| Order | Command | Runbook step |
|---|---|---|
| 1 | `sudo scripts/bedrock/check-accounts.sh "$OPERATOR"`, then fix anything it reports | 1 to 4, 6 |
| 2 | `sudo scripts/bedrock/scratch-options.sh apply "$(findmnt -no TARGET --target "$QDATA")"` | 5 |
| 3 | `sudo scripts/bedrock/quota-slots.sh apply "$QDATA"` | 5 |
| 4 | `sudo scripts/bedrock/egress.sh apply` | 8, changed |
| 5 | `scripts/bedrock/stage-release.sh TAG PATH/TO/polyfetch`, as yourself (Stage 3 replaced the Stage 2 copy) | 4 |
| 6 | `sudo systemctl start quarry-verify` (Stage 3); in Stage 2 this ran in `sudo machinectl shell quarry@` | checklist |

Step 2 edits `/etc/fstab` after saving a copy beside it. Step 3 turns on btrfs simple quotas for the whole filesystem. Step 4 loads only the `quarry_egress` table, from its own service, and records the other tables first, so `check` can confirm they're unchanged. It also shows whether Docker and Tailscale are still running.

`verify.sh` saves its report in `/home/quarry-export/reports`, which you can read once you're in the `quarry-review` group (step 1).


## Stage 3: Docker access

The maintainer's account leaves the `docker` group, which gives root access without a password. The model server becomes a system service first, so chat keeps working.

| Order | Command |
|---|---|
| 1 | `sudo docker rm -f quarry-vllm`, if the old script's container is running |
| 2 | `sudo scripts/bedrock/model-server.sh install PATH/TO/models "$OPERATOR"` |
| 3 | `scripts/serve-qwen.sh start`, then `sudo scripts/bedrock/model-server.sh check` and a chat |
| 4 | `sudo scripts/bedrock/docker-group.sh apply "$OPERATOR"`, then reboot |
| 5 | `sudo scripts/bedrock/docker-group.sh check "$OPERATOR"` |

`model-server.sh` installs `quarry-vllm@.service` (modes `bf16`, `fp8`, `bf16-trial`, `fp8-trial`, and Stage 4's `bf16-parallel` and `fp8-parallel`, which answer four requests at once with 256K tokens each; `scripts/serve-qwen.sh start --parallel`), its start script in `/usr/local/libexec`, and `quarry-vllm-proxy.socket` and `.service`, which pass `127.0.0.1:8000` to vLLM's socket file, plus `/etc/sudoers.d/quarry-vllm`, which lets the operator start and stop each mode without a password and allows nothing else. Nothing starts at boot. Stopping the model server also stops the proxy, so port 8000 closes; `check` fails if the port is open with no server behind it. `uninstall` removes them, and `docker-group.sh undo` puts the account back in the group.

## Stage 3: the task service

Nobody logs in as `quarry`. Two system services run its work, with the runbook's Step 7 settings: `quarry-task@NAME` runs one task and exits, and `quarry-verify` runs the verification checklist. Both run a tagged build from `/home/quarry-intake/release`, and neither starts at boot.

| Order | Command |
|---|---|
| 1 | `git tag TAG`, then `scripts/bedrock/stage-release.sh TAG PATH/TO/polyfetch`, as yourself |
| 2 | `scripts/foreman/stage-task.sh TASK_FOLDER NAME` for each task, as yourself |
| 3 | `sudo scripts/bedrock/task-service.sh install "$QDATA"` |
| 4 | `sudo systemctl start quarry-verify`, then read the newest report in `/home/quarry-export/reports` |
| 5 | `sudo systemctl start --no-block quarry-task@NAME`; watch with `sudo journalctl -fu quarry-task@NAME` |
| 6 | The run's log, diff and report are in `/home/quarry-export/runs/TASK/RUN` |

`sudo systemctl stop quarry-task@NAME` stops a run; the service then runs `quarry sandbox clean`, and `sudo scripts/bedrock/task-service.sh containers` should list nothing. `uninstall` removes the units; the release and `quarry`'s files stay.

A task folder holds `task.json`, `source` (an intake repo and commit, or a prepared build and its SHA-256), `hidden/`, and for checks `replay.json`, scripted replies that need no model. `run-task.sh` refreshes `quarry`'s mirror, makes the snapshot, loads the images if needed and runs the harness.

## Stage 5: a prepared build

LibreOffice takes too long to build for every run, so its tasks start from a finished build. `stage-release.sh` needs its image, `localhost/quarry-libreoffice:1`, as well as `polyfetch`'s.

| Order | Command |
|---|---|
| 1 | `scripts/foreman/stage-prepared.sh FOLDER libreoffice COMMIT`, as yourself. It refuses a folder with Git history, and prints the two values a task needs |
| 2 | Put them in the task folder's `source` file and in its `task.json` |
| 3 | `sudo systemctl start quarry-verify`. It makes each slot's copy, and fails if a build there compiles anything |

`snapshot.sh` unpacks the archive only if its SHA-256 matches, and names the snapshot after it.

## Stage 4: the task queue

`quarry-queue@JOBS` runs every task in `/home/quarry-intake/queue`, in name order, with up to JOBS agents (1 to 4) at once, each in its own slot and its own harness process. It exits when every task has run, or when it stops starting tasks: the model server is down, two runs in a row ended in `harness_error`, or you asked everything to stop. One lock keeps the queue, `quarry-task@` and `quarry-verify` from running together, since each start resets `quarry`'s Podman state.

| Order | Command |
|---|---|
| 1 | `scripts/foreman/stage-task.sh TASK_FOLDER NAME --queue` for each task, as yourself; add `--attempts N` (1 to 8) for several attempts at one task |
| 2 | `sudo systemctl start --no-block quarry-queue@2` (or `@1`, `@4`) |
| 3 | Progress: `cat /home/quarry-export/queue/status.txt`, or `sudo journalctl -fu quarry-queue@2`. `scripts/foreman/watch.sh` shows both, and each agent's latest steps |
| 4 | Ask one agent to stop and report: `scripts/foreman/queue-stop.sh RUN`; every agent: `scripts/foreman/queue-stop.sh all` |
| 5 | Stop everything at once: `sudo systemctl stop 'quarry-queue@*'`; `sudo scripts/bedrock/task-service.sh containers` should then list nothing |
| 6 | Results: `target/release/quarry queue results --status /home/quarry-export/queue` lists, per task, the attempts that passed the final check and raised no cheating-scan flag, smallest diff first, with each diff's exported path. The scan is a few text rules, so read each diff |

An agent asked to stop gets two more requests to call `finish`; one still running ten minutes later is ended and its containers removed. A restart skips the tasks that ran and starts interrupted ones over; stage a rerun under a new name. Each attempt at a task is its own job (`NAME.1`, `NAME.2` and so on) with its own sampling seed, recorded in `status.json`, and its own slot. Slots 1 to 3 need writable folders from `quota-slots.sh` and run on their own source copies, which `prepare-task.sh` makes.

**Rechecking waiting diffs.** After you accept one diff and commit it to your polyfetch checkout, run `stage-release.sh` again so the intake repo has the new commit. Then `scripts/foreman/stage-recheck.sh TASK_FOLDER NAME COMMIT DIFF...` stages the task pointed at that commit with the waiting diffs, and `sudo systemctl start quarry-task@NAME` reruns only the final check for each, in a fresh container. A diff that no longer applies gets `does_not_apply`; nothing is fixed automatically. Add `--known` before the diffs when people wrote them, not Qwen; otherwise the recheck refuses to start while the desktop is up, as a run that uses Qwen does.
