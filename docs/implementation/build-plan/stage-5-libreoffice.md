# Stage 5: LibreOffice

**Goal:** Qwen completes one small LibreOffice fix.

**Status:** Not started

**Needs:** Stage 4 finished, and the LibreOffice clone.

**Read first:** "Task admission and test environment" and "Retrieval and code index" (under "Context plane") in the [harness design](../harness-design.md).

## What makes LibreOffice different

| `polyfetch` | LibreOffice | What that changes |
|---|---|---|
| About 50 files | About 150,000 files | Qwen has to search well, and results must leave out build output |
| Builds in moments | Builds slowly, with many downloaded libraries | Build it once beforehand, and reuse that build |
| CMake and CTest | Its own build system (gbuild) and CppUnit tests | The harness needs to support both |
| Runs as any user | Looks up the current user by name | The container image must name each agent's user |

## The task

Qwen gets a real bug that LibreOffice's developers have already fixed. Its source is the version just before the fix.

| | Bug | Fix | Test |
|---|---|---|---|
| **First** | Compressing data through a small buffer silently loses some of it | `67346d08e96a`, one file in `tools` | `testSmallOutputBuffer`, in `CppunitTest_tools_test` |
| **Spare** | Very large negative numbers shown as fractions don't give an error | `9d756584c00a`, one line in `svl` | `testFractionOutOfRange`, in the `svl` tests |

Both use the version before the first fix, so only one full build is needed. That version predates the spare's fix too, but its test must be shown to fail there.

Qwen is told the symptom, but not the file, fix or test.

## Work items

Work in this order.

**1. Build it offline**
- [ ] Write a container build file with the tools LibreOffice needs, and a named user for each agent.
- [ ] Start with a small configuration: no Java, help, translations or online updates.
- [ ] With approval, download the libraries it needs once, and check them against LibreOffice's own checksums.
- [ ] Build it offline in the sandbox. Always use the folder path agents will see, because the build records it.
- [ ] Record the time, peak memory and disk space of a full build, and of rebuilding after a one-file change.

**2. Prepare the source**
- [ ] Make a read-only copy of the source and finished build, with no Git history.
- [ ] Copy it and the image to `quarry` through the intake folder, and make each slot's copy.
- [ ] Confirm that nothing rebuilds when nothing has changed, including in a slot's copy.

**3. Teach the harness**
- [ ] Support gbuild: build one module, and report compiler errors.
- [ ] Support CppUnit: run one test program or one test, and list what passed and failed. Finding no tests counts as a failure.
- [ ] Set up the environment LibreOffice's tests expect, including running without a display.
- [ ] Confirm `search` leaves out build output and finishes within its time limit.
- [ ] Protect the module's tests and the files that list them. The final check restores all original tests.
- [ ] For the final check, start from a fresh copy of the finished build and rebuild what changed, as the design says. A full build takes too long.
- [ ] Show each agent's steps while it works. Its progress file reaches the export folder only when the run ends, which is too late for runs of hours. Export it during the run, with control codes removed since it holds text Qwen wrote, and add a pane for each agent to `scripts/foreman/watch.sh`.

**4. Prepare and run the task**
- [ ] Add a command that prepares a task from one past LibreOffice fix and a prepared version. It separates the fix from its test, then accepts the task only if:
  - the hidden test fails before the fix and passes after it
  - the module's other tests pass both times
  - six runs of each all agree
- [ ] Make it say why it rejected a task, and leave nothing behind when it does.
- [ ] Use it to prepare both bugs. Keep each fix and hidden test away from Qwen.
- [ ] Draft Qwen's instructions, and have the maintainer check they don't give away the fix.
- [ ] Set the limits from the measurements below.
- [ ] Rerun the sandbox checks with the new image, and pass Stage 3's safety gate again.
- [ ] Let Qwen make up to three attempts, one at a time.

**5. Add `symbol`**
- [ ] Generate the build information clangd needs for the task's module.
- [ ] Add the tool, which finds where something is defined and used.
- [ ] Measure its memory and startup time. Leave it out if it doesn't fit in the sandbox.
- [ ] Try the spare bug with and without it, and compare.

**6. Run agents in parallel**
- [ ] Work out how many LibreOffice agents fit in memory, and test that number.

## Limits

Start with these for the test builds, then replace them with measured values. An agent's limit is the measured need plus half again.

| Limit | Starting value |
|---|---|
| Memory | 16 GB |
| CPU | 8 cores |
| One build | 60 minutes; none for the first full build |
| One test run | 10 minutes |
| Time per run | 4 hours |
| CPU time per run | 16 CPU-hours |

Stop Qwen's server during the first full build, to free its memory.

## Who runs the builds

Builds and tests are automated as far as possible. Either the maintainer or Claude can start them.

- Claude may run unmodified LibreOffice, with its developers' own fixes and tests, in the sandbox under the maintainer's account.
- **Claude asks before running several in a row, or one command that runs them all.**
- Anything Qwen changes runs only as `quarry`, started by the maintainer.

## Done when

- **Automated:** one command prepares and checks a task, and correctly rejects one whose test doesn't fail before the fix.
- **Offline:** the prepared copy builds and runs its tests with no network.
- **Fast enough:** rebuilding after a one-file change, and testing it, finishes within the limits.
- **Fair task:** the hidden test fails before the known fix and passes after it.
- **Fix:** at least one of Qwen's three attempts passes the final check, and the maintainer agrees it's a real fix.
- **Nothing leaked:** the fix and hidden test don't appear in the log of anything Qwen saw.
- **`symbol`:** it works, or there's a measured reason it was left out.
- **Parallel:** the number of LibreOffice agents that fit is measured and tested.

If all three attempts fail, stop and review the logs with the maintainer. The harness may still be working correctly, with the task too hard for Qwen.

Nothing is sent to the LibreOffice project in this stage.

## Not in this stage

- Bugs that haven't been fixed yet, and submitting changes to LibreOffice
- The benchmark's formal task approval, and task sets
- Searching by meaning

## Decisions and notes

- **Plan approved** by the maintainer on December 11, 2026.
- **Findings, December 11, 2026,** from reading the local clone. Nothing was built:
  - It needs GCC 13 or Clang 18, or newer. Debian 13's compiler qualifies.
  - A setting called `CPPUNIT_TEST_NAME` picks which tests to run, and an unknown name is an error.
  - LibreOffice's user lookup fails if the user has no name on the system. The sandbox's current settings leave agents without one.
  - A script in the clone, `bin/gbuild-to-ide`, reads the build information clangd needs.
  - Since August, 231 fixes changed one or two source files along with a C++ test, so there are plenty of future tasks.
- **Possible head start:** Qwen may have seen the fix in training. That's fine here, but benchmark tasks need to account for it.
