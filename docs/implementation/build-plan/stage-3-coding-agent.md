# Stage 3: Coding agent

**Goal:** Qwen fixes a real `polyfetch` bug inside the sandbox, and a separate check confirms the fix.

**Status:** Not started

**Read first:** "Action plane" and "Verification plane" in the [harness design](../harness-design.md), and "Operator access" under "Deployment and security". In the [isolation runbook](../isolation-runbook.md), read Steps 4, 7 and 9.

## First: fix Docker access

The maintainer's account is in the `docker` group, which effectively gives it root access without a password. **Qwen runs no code until this is fixed.**

Claude prepares:
- [ ] Update the model server's system service so it matches `scripts/serve-qwen.sh`: the same image, model path, memory fix and options, plus the CPU cores the design reserves for it.
- [ ] Block the model server's container from the internet. It runs Python code shipped with the model, and nothing limits its network access today. Chat must still work afterwards.
- [ ] List everything else on the machine that uses Docker, such as other projects, and how each will run afterwards.
- [ ] Write exact commands for the change, for checking it and for undoing it.
- [ ] Update `scripts/serve-qwen.sh` and the project instructions to match, and change Docker from "ask" to "deny" in `.claude/settings.json`.

The maintainer runs:
- [ ] Install the service and confirm chat works through it.
- [ ] Remove the account from the `docker` group, then reboot. Sessions already open keep the old access.
- [ ] Confirm that `id -nG` no longer lists `docker`, that `docker ps` is refused, that the model server's container can't reach the internet, and that chat still works.

## Then: prepare `polyfetch`

Its C++ client has no tests, so there's nothing to confirm a fix yet.

- [ ] Write tests for the parts that don't need a network, such as SHA-256 and reporting.
- [ ] Choose a real bug, or plant one, with a hidden test that fails before the fix and passes after it.
- [ ] Confirm the project builds and runs its tests in the Stage 2 sandbox.

## Then: build the agent

- [ ] Move `view_file` and `search` into the sandbox, so they see the agent's edits.
- [ ] Add `edit_file`: replace exact text that appears once, and reject anything else with the reason.
- [ ] Add `shell`, `build` and `run_tests`, all inside the container.
- [ ] Count CPU time as well as steps, tokens and total time.
- [ ] Make existing tests, and the CMake files that list them, read-only to the agent.
- [ ] Detect a stuck agent that repeats the same action, edit or build error, and stop it.
- [ ] Add the final check: apply the diff to a fresh container, restore the original tests, then build and run everything, including the hidden test.
- [ ] Fail the final check if any expected test didn't run.
- [ ] Rerun only tests that fail while running, up to twice, and require both reruns to pass. Never rerun a failed build.
- [ ] Flag attempts to cheat, such as weakening a test. Never show the flag to Qwen.
- [ ] Record the stop reason and the final result separately.
- [ ] Use the design's stop reasons and results. For example, finishing with an empty diff is `gave_up` with `no_diff`.

## Then: run it as a service

- [ ] Finish the runbook's locked-down system service, so nobody logs in as `quarry` to start an agent.
- [ ] Take source code from the one-way intake folder and deliver each diff through the export folder (runbook Step 4).
- [ ] Refuse to run on the Quarry repo itself.
- [ ] Write install and run commands for the maintainer, using a tagged build.

## Before Qwen runs any code

- [ ] The Docker fix is done.
- [ ] Every check in the runbook's verification checklist passes, apart from those for later baseline agents.
- [ ] The maintainer has no desktop, IDE or forwarded SSH session open on the machine (runbook Step 9).

## Done when

- Everything under "Before Qwen runs any code" passed.
- The unmodified project fails the hidden test, and a known correct fix passes it.
- Started by the maintainer through the service, Qwen fixes the bug and passes the final check in a fresh container.
- A fake fix, a deleted test and an empty diff are all rejected.
- Every limit stops the run, and any diff it leaves is still checked.
- The original source is unchanged.

## Details to settle

- Which bug to use, and how many attempts count as a fair test.
- How the maintainer gives the service a task.

## Decisions and notes

- **Docker:** the maintainer asked for the fix to be part of this stage.
