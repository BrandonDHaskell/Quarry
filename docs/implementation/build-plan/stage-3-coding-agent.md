# Stage 3: Coding agent

**Goal:** Qwen fixes a real `polyfetch` bug inside the sandbox, and a separate check confirms the fix.

**Status:** Not started

**Read first:** "Action plane" and "Verification plane" in the [harness design](../harness-design.md), and "Operator access" under "Deployment and security".

## First: fix Docker access

The maintainer's account is in the `docker` group, which effectively gives it root access without a password. **Qwen runs no code until this is fixed.**

Claude prepares:
- [ ] Update the model server's system service so it matches `scripts/serve-qwen.sh`: the same image, model path, memory fix and options.
- [ ] List everything else on the machine that uses Docker, such as other projects, and how each will run afterwards.
- [ ] Write exact commands for the change, for checking it and for undoing it.
- [ ] Update `scripts/serve-qwen.sh` and the project instructions to match, and change Docker from "ask" to "deny" in `.claude/settings.json`.

The maintainer runs:
- [ ] Install the service and confirm chat works through it.
- [ ] Remove the account from the `docker` group, then reboot. Sessions already open keep the old access.
- [ ] Confirm that `id -nG` no longer lists `docker`, that `docker ps` is refused, and that chat still works.

## Then: prepare `polyfetch`

Its C++ client has no tests, so there's nothing to confirm a fix yet.

- [ ] Write tests for the parts that don't need a network, such as SHA-256 and reporting.
- [ ] Choose a real bug, or plant one, with a hidden test that fails before the fix and passes after it.
- [ ] Build a container image with its compiler and libraries.
- [ ] Confirm the project builds and tests without network access.

## Then: build the agent

- [ ] Move `view_file` and `search` into the sandbox, so they see the agent's edits.
- [ ] Add `edit_file`: replace exact text that appears once, and reject anything else with the reason.
- [ ] Add `shell`, `build` and `run_tests`, all inside the container.
- [ ] Count CPU time as well as steps, tokens and total time.
- [ ] Make existing tests read-only to the agent.
- [ ] Add the final check: apply the diff to a fresh container, restore the original tests, then build and run everything, including the hidden test.
- [ ] Flag attempts to cheat, such as weakening a test. Never show the flag to Qwen.
- [ ] Record the stop reason and the final result separately.
- [ ] Write install and run commands for the maintainer to use as `quarry`.

## Done when

- The Docker checks above pass.
- The unmodified project fails the hidden test, and a known correct fix passes it.
- Started by the maintainer as `quarry`, Qwen fixes the bug and passes the final check in a fresh container.
- A fake fix, a deleted test and an empty diff are all rejected.
- Every limit stops the run, and any diff it leaves is still checked.
- The original source is unchanged.

## Details to settle

- Which bug to use, and how many attempts count as a fair test.
- How the maintainer receives the diff from `quarry`.

## Decisions and notes

- **Docker:** the maintainer asked for the fix to be part of this stage.
