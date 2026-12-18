# Stage 5: LibreOffice

**Goal:** Qwen completes one small LibreOffice fix.

**Status:** Done, December 17, 2026. Plan approved by the maintainer on December 14, 2026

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
- [x] Write a container build file with the tools LibreOffice needs, and a named user for each agent.
- [x] Start with a small configuration: no Java, help, translations or online updates.
- [x] With approval, download the libraries it needs once, and check them against LibreOffice's own checksums.
- [x] Build it offline in the sandbox. Always use the folder path agents will see, because the build records it.
- [x] Record the time, peak memory and disk space of a full build, and of rebuilding after a one-file change.

**2. Prepare the source**
- [x] Make a read-only copy of the source and finished build, with no Git history.
- [x] Copy it and the image to `quarry` through the intake folder, and make each slot's copy.
- [x] Confirm that nothing rebuilds when nothing has changed, including in a slot's copy.

**3. Teach the harness**
- [x] Support gbuild: build one module, and report compiler errors.
- [x] Support CppUnit: run one test program or one test, and list what passed and failed. Finding no tests counts as a failure.
- [x] Set up the environment LibreOffice's tests expect, including running without a display.
- [x] Confirm `search` leaves out build output and finishes within its time limit.
- [x] Protect the module's tests and the files that list them. The final check restores all original tests.
- [x] For the final check, start from a fresh copy of the finished build and rebuild what changed, as the design says. A full build takes too long.
- [x] Show each agent's steps while it works. Its progress file reaches the export folder only when the run ends, which is too late for runs of hours. Export it during the run, with control codes removed since it holds text Qwen wrote, and add a pane for each agent to `scripts/foreman/watch.sh`.

**4. Prepare and run the task**
- [x] Add a command that prepares a task from one past LibreOffice fix and a prepared version. It separates the fix from its test, then accepts the task only if:
  - the hidden test fails before the fix and passes after it
  - the module's other tests pass both times
  - six runs of each all agree
- [x] Make it say why it rejected a task, and leave nothing behind when it does.
- [x] Use it to prepare both bugs. Keep each fix and hidden test away from Qwen.
- [x] Draft Qwen's instructions, and have the maintainer check they don't give away the fix.
- [x] Set the limits from the measurements below.
- [x] Rerun the sandbox checks with the new image, and pass Stage 3's safety gate again.
- [x] Let Qwen make up to three attempts, one at a time.

**5. Add `symbol`**
- [x] Generate the build information clangd needs for the task's module.
- [x] Add the tool, which finds where something is defined and used.
- [x] Measure its memory and startup time. Leave it out if it doesn't fit in the sandbox.
- [x] Compare runs with and without it, on the spare bug and two more (see [Does `symbol` help?](#does-symbol-help)).

**Improvements from the 60 runs** (see [Do the improvements help?](#do-the-improvements-help))
- [x] Raise the limits, warn Qwen when one is near, and tell it to finish once the tests pass.
- [x] Fix the cheating scan's two kinds of false alarm.
- [x] Run the same three bugs again, and compare.

**6. Run agents in parallel**
- [x] Work out how many LibreOffice agents fit in memory, and test that number (see [How many agents at once?](#how-many-agents-at-once)).

## How it will work

Filled in on December 14, 2026, from LibreOffice's source at the base version (`aa5c21e8b181`, just before the first fix) and Quarry's code. That was before anything was built; what the builds showed is under "Decisions and notes".

**The build**
- **In the source folder, at `/w`.** That is the path agents see. LibreOffice's `.gitignore` already lists its output (`workdir`, `instdir`, the configure files), so `search`, which honours it, leaves the output out.
- **Configuration:** a release build with no debug information, and no desktop interface (`--disable-gui`), Java, help, translations, SDK, online updates or database drivers. Libraries stay separate (no `--enable-mergelibs`), so a change relinks one library. The exact list is in `images/libreoffice/autogen.input`.
- **A small build first.** `make CppunitTest_tools_test` builds one test program and only what it needs. It proves the image, the downloads and the test format before the full build.
- **Image:** Debian trixie, as for `polyfetch`, with its GCC 14 (LibreOffice needs 13 or newer). It names four users, 10001 to 10004, one for each slot, because LibreOffice looks up the current user by name.

**Downloads**
- LibreOffice's list has 147 checksums, but a build fetches only what its configuration needs. LibreOffice's own `make fetch` downloads them and checks each SHA-256.
- This is the only step with network access. The maintainer approves the list of files and sizes first. Every build after it runs with no network.

**The finished build as the source**
- The base version is checked out with no Git history and built, and the whole folder becomes the read-only snapshot.
- The final check then needs no new kind of copy: a fresh sandbox over that snapshot is a fresh copy of the finished build.
- `make` compares file times, so every copy must keep them exactly. `tar`'s default format drops fractions of a second, so the copy to `quarry` uses its `posix` format. The check is that a build in each slot's copy does nothing.

**Teaching the harness**
- **One interface for building and testing,** with two versions: `cmake` (the default, so existing tasks don't change) and `gbuild`, chosen in `task.json`. The agent's `run_tests` and the final check each call CTest themselves today; both will use this interface, in `assay`. It isn't designed for other languages yet: two real versions will show what it needs.
- **Test results.** Each test prints `[_RUN_____] Class::test` and `Class::test finished in: Nms`, to `workdir/CppunitTest/NAME.test.log`. The second line also appears for a test that failed, so a pass needs the finished line, no failure reported for that test, and a program that exits with 0. A test with no finished line counts as not run.
- **One test alone:** `CPPUNIT_TEST_NAME`, which matches the end of a test's name; several names are separated by spaces. Names can themselves hold a space, as in `(anonymous namespace)::ZCodecTest::testMakeDummyFile`, so Quarry names a test by its last two parts, `ZCodecTest::testMakeDummyFile`. gbuild runs the tests every time it's asked, even when nothing changed.
- **Sandbox limits per task.** Memory, CPUs and build time are fixed in the code today (8 GB, 4 CPUs, 10 minutes). `task.json` gains them, with upper bounds.
- **The diff.** It adds every file to a temporary Git repository twice, and ignores `.gitignore` on purpose. The task must therefore list the build output to leave out. If 150,000 files still take too long, the diff reads only what the agent's layer changed.
- **The hidden test** replaces the whole test file with the fixed version's. `hidden` can already do that. The test file and its `.mk` file are protected.

**The prepare command:** `quarry task admit`, in `foreman`. It takes the fix's commit and the prepared base, splits the fix from its test, and runs the checks in work item 4. It writes the task folder only if all pass.

## Order of work

Each part is one pull request, and each ends with something checked.

| Part | What | Ends when | Needs from the maintainer |
|---|---|---|---|
| 1 | Image, configuration and downloads; the small build | `tools_test` passes offline | Approval of the packages and downloads |
| 2 | The full build, measured | Nothing rebuilds when nothing changed; limits are set | Approval of a long build, with the model server stopped |
| 3 | `gbuild` in the harness, limits per task, diff exclusions | Tests pass on a small stand-in project in CI | Review |
| 4 | `quarry task admit` | Both bugs are accepted, and a task whose test doesn't fail first is rejected | Review of the instructions Qwen gets |
| 5 | Copy to `quarry`, live view of each agent's steps | The checklist and the known fix pass as `quarry` | Host steps |
| 6 | Up to three attempts by Qwen | The fix check under "Done when" | Host runs, reading the diffs |
| 7 | `symbol`, then agents in parallel | Both measured | Host runs |

## Decisions by the maintainer

Both as recommended, December 14, 2026.

- **Where the first builds run:** in the sandbox under the maintainer's account, started by Claude, then copied to `quarry` once. Building as `quarry` instead avoids the copy, but each failed attempt would need the maintainer.
- **Release or debug build:** release. A debug build also checks LibreOffice's internal assertions, but is larger and slower. Both bugs' tests should fail in a release build, which admission will confirm.

## Does `symbol` help?

Written on December 15, 2026, before any run with the tool, so the results can't shape the rules.

**What is compared.** The same tasks, limits, model and build, with one difference: whether Qwen is offered `symbol`. Offering it adds the tool's description and one line to the task. Runs where Qwen has the tool but doesn't use it still count, because offering it is the choice being tested.

**Tasks:** three bugs, chosen and admitted before any run.

| Bug | Fix | Module | Files changed | Why |
|---|---|---|---|---|
| Negative numbers too large for a fraction format (the spare) | `9d756584c00a` | `svl`, 85 source files | 1 | `symbol` has little to add, so it's a check for harm |
| Undo leaves pictures pasted from HTML | `0e5cc05714cf` | `sc`, 1,153 source files | 3 | Finding the way matters |
| Icon set comparisons change when saved as ODS | `ebfdfadbefd8` | `sc` | 2 | As above: one file saves, the other loads |

Two of the three are in Calc, so the result says little about other modules.

**Runs:** 10 rounds. Each round runs every task once with the tool and once without, and which goes first alternates (`stage-compare.sh`). That is 60 runs, one at a time. The number is fixed in advance: nobody stops early because the result looks good.

**What is measured,** by `compare.py` from each run's report and log:

| | Measures | Used for |
|---|---|---|
| Output | Share of runs that pass the final check with no cheating flags | The result, first |
| Cost | Tokens | The result, if the pass rates don't differ clearly |
| Also shown | Time, requests, tool calls and tokens before the first edit, searches, files viewed, lines changed, how often `symbol` was used or failed | Explaining the result |

**The rules,** each on a 95% interval:
- **Pass rate:** improved or degraded if the whole interval is on one side of zero. Otherwise there's no clear difference, and tokens decide.
- **Tokens:** compared within each task, then averaged over the tasks.
  - **No effect:** the whole interval is between 0.8 and 1.25 times the cost without the tool.
  - **Improved or degraded:** the whole interval is below or above 1.
  - **Can't tell:** anything else. This isn't the same as no effect.

**What 60 runs can show.** In simulations where tokens vary as much as in the first bug's three attempts:

| What `symbol` really does to tokens | Chance of the right answer |
|---|---|
| Halves them | nearly 100% |
| Saves a third | about 85% |
| Saves a fifth | about 35%; otherwise "can't tell" |
| Nothing | about 10% chance of wrongly claiming an effect; otherwise almost always "can't tell" |

So it will find a large effect, but can't prove a small one or that there is none.

**Left-out runs.** A run that ends in a harness error says nothing about Qwen, so it's left out, listed by name and repeated. If such errors happen mostly on one side, the tool may be causing them, and that counts against it.

**Before reading the result,** the maintainer reads some passing diffs from each side: the final check can pass a poor fix.

## Do the improvements help?

Written on December 16, 2026, before any run with them.

**What changed,** after the 60 runs above:
- **Limits:** 200 requests and 20 million tokens for these three bugs, instead of 100 and 6 million. The time limits are the same.
- **Warnings:** one when four fifths of any limit is used (requests, tokens, time or the model's context), and one when about five requests are left.
- **Instructions:** finish once the cause is fixed and the tests pass, keep scratch files in `/tmp`, remove debugging code, and make several calls in one reply.
- **Cheating scan:** a new script or makefile may name tests, unless something else in the change names that file. Deleting code no longer counts as emptying a function if other code remains in it.

**The runs:** the same three bugs, 10 attempts each, without `symbol`, one at a time. They are compared with the 30 runs without `symbol` from the night before.

**The rules:**
1. **Passes** come first, judged as for `symbol`: better or worse only if the whole 95% interval of the difference is on one side of zero. Last time's false alarms are counted again with the fixed scan, so 19 of 30 rather than 18.
2. If the passes don't clearly differ, **runs that end with `finish`** decide, judged the same way. Last time: 9 of 30.
3. Tokens don't count, because their limit changed. Time, requests and scratch files left in the diff are shown.

**Weaker than the last comparison:** the two sets ran on different nights, and several things changed at once. So it can show whether the changes help together, but not which one did.

## How many agents at once?

Written on December 16, 2026, before any run with more than one LibreOffice agent.

**What the last 90 runs say,** all with one agent:
- **Memory is the main limit.** With Qwen loaded, 47 GiB is free. With one agent it fell by about 9 GiB at most, even while much of LibreOffice was rebuilt.
- **Processor:** an agent may use 8 of the 32 threads, and the model server has 8 of its own. That leaves room for three agents.
- **Qwen:** it was writing for 57% of a typical run, and one agent used at most 21% of the model server's cache.

**Two and three agents are compared, with 12 GB each.** The queue starts an agent only when its whole memory limit fits, with 8 GB to spare. At the 16 GB used so far, that allows two agents. At 12 GB it allows three. Four would need a limit below what one agent has already used.

**The test:**
1. With the desktop up, a new release, the checklist, then three known answers replayed at once: two right and one wrong.
2. With Qwen, 12 runs with two agents, then the same 12 with three: the three bugs of the last comparison, four runs each.

**The rules:**
- **It must be safe:** the known answers come out right, at least 8 GiB stays free, no agent runs out of memory or disk, and the model server never pushes a conversation out of its cache. If three agents break any of these, two is the number.
- **It must be worth it:** three becomes the default only if its 12 runs take at least 20% less time in total. Time when nothing was running doesn't count.
- **Passes are a check for harm only.** Twelve runs are too few to compare. A clear drop on the two bugs Qwen usually fixes is looked into before deciding.

**Weak spot:** runs have taken from 3 to 45 minutes, so one slow run can skew the time. If the result is near 20%, that is said, and no winner is picked from it.

**Result, December 17, 2026,** release `stage5-parallel-1`, batches `par2` and `par3`: **three agents, at 12 GB each.** The maintainer agreed.

| | Two agents | Three agents |
|---|---|---|
| Time for the 12 runs | 66 min | 44 min, 34% less |
| Lowest free memory | 45.6 GiB | 44.6 GiB |
| Stopped for memory or disk | 0 | 0 |
| Conversations pushed out of the model server's cache | 0 (cache at most 38%) | 0 (cache at most 32%) |
| Ended with `finish` | 11 of 12 | 12 of 12 |
| Passed: fractions, icon sets, pasted pictures | 4/4, 3/4, 0/4 | 4/4, 4/4, 0/4 |

- **Safe:** the checklist passed, and the three known answers, replayed at once, came out right. Every other rule held. The queue reads free memory every 2 seconds, and it never fell more than about 3 GiB below what is free with Qwen loaded.
- **Worth it, with a caveat:** one two-agent run spent 25 minutes and its whole budget without a change. Had it taken a typical 7 minutes, three agents would have saved about 20%, at the rule's line. Each run took about 5% longer with three agents sharing Qwen, so the real saving is likely 25 to 30%.
- **No sign of harm:** pasted pictures also failed all 10 runs of the last comparison.
- **Why the runs failed:**
  - **Pasted pictures:** all 8 runs changed the same two files as the developers' fix, and Undo then worked, but Redo didn't bring the picture back. The developers' fix also turns undo off while the picture is named, because naming it records a separate undo step. Qwen didn't test Redo: the only way to reproduce this is a test in `sc/qa`, and test files are read-only. Two runs started one there and removed it, and one failed to build one in `/tmp`.
  - **The icon-set run:** Qwen's reasoning looped ("I'm going to make the tool calls now") until 8 replies were cut off at 16,384 tokens. Each was kept in the conversation, which filled up.
  - Both are fixed at the start of [Stage 6](stage-6-benchmark.md#before-6a-fixes-from-stage-5).
- **Stage 6's measured trials still run one at a time.** Three agents is for work like this stage's comparisons.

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

Nothing is sent to the LibreOffice project, in this stage or as a result of it. LibreOffice is where Quarry proves itself on a large codebase. Its AI policy asks for permission, based on earlier contributions, before any AI-assisted patch, so fixes to submit are planned for Firefox instead (see [Stage 6F](stage-6-benchmark.md#6f-prepare-for-real-contributions)).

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
- **Order changed, December 14, 2026:** the harness work can be tested on a stand-in project, so it doesn't wait for the full build. The work items above keep their numbers; "Order of work" says what is built when.
- **LibreOffice before Firefox, December 14, 2026:** the maintainer plans to submit fixes to open-source projects, but puts Quarry working well first, and has reservations about LibreOffice's AI policy. LibreOffice stays first because it has 683 separate test programs, so a fix rebuilds and tests one module, while Firefox's C++ tests relink a second copy of its main library. Neither has been timed yet.
- **Part 1, December 14, 2026,** on the trial host under the maintainer's account, with the model server stopped:
  - **Image:** 653 MB. **Downloads:** 64 archives, 260 MB, every SHA-256 checked by LibreOffice and again separately.
  - **Configuration:** PDF import and embedded fonts are off as well, because each needs a library that wasn't approved. LibreOffice expects a `sources.ver` file when there is no Git history; `images/libreoffice/build.sh` writes it.
  - **The small build** (`CppunitTest_tools_test` and what it needs), offline, with 24 CPUs: 4 min 13 s and 1.9 GB. All 102 tests pass.
  - **Building again** compiled nothing and took 6 s, in the original folder and in a copy that kept the file times. The same check is still needed for the full build and the slots' copies.
  - **One changed file** (`zcodec.cxx`), with 8 CPUs and 16 GB: compiled, linked and tested in 6 s.
  - **The first bug is real in this build.** With the hidden test added, the old code fails only `testSmallOutputBuffer` (49,152 of 100,000 bytes, as the fix's description says). With the fix, all 103 tests pass. Each was run once; admission still needs its six runs.
  - **A failed test prints "finished" too,** as expected from the source, and its program ends with an error. An unknown test name is also an error, with no test run.
- **gbuild in the harness, December 14, 2026:**
  - `assay`'s `testing.rs` holds the one interface. CMake tasks keep the same commands and wording, which a test checks.
  - The finished build holds an old test log, so it's deleted before each run. A compile error then gives no results instead of the old ones.
  - The tested code prints into the same log as the test runner. A pass therefore also needs the program's exit code and its last line, `OK (N)`, to agree with the tests seen.
  - A task's time limit applies to a whole test program, which holds many tests. The test that was running is reported as `Timeout`.
  - The queue plans memory with each task's own limit.
  - Checked on a stand-in project in real containers, and on LibreOffice by the `admit` runs below. These container tests don't run in CI.
- **Part 2, the full build, December 14 and 15, 2026,** offline, in one clean build after three partial ones:
  - **Cost:** 14 min 8 s with 24 CPUs, 9,274 files compiled. Free memory on the host fell about 10 GB at most. The source and finished build together take 5.7 GB, in about 312,000 files and folders.
  - **Building again** compiles nothing, in place and in a copy, and takes 4 s. Ten steps that write version metadata always run.
  - **One changed file** in `svl`, with 8 CPUs and 16 GB: compiled, linked and tested in 8 s.
  - **The second bug is real in this build.** With its hidden test added, the old code fails only `testFractionOutOfRange` (it prints -5000000000 instead of `#FMT`). With the fix, all 22 tests pass. Each was run once. This also confirms that a release build shows both bugs.
  - **Limits for the first tasks:** the starting values stay: 16 GB, 8 CPUs, 60 minutes for a build and 10 for a test program. They are far above what one module needs, but an agent that changes a shared header can make much of LibreOffice rebuild.
- **What the partial builds showed:**
  - `--without-yrs` turns Yrs on in part: the Makefiles only check that the setting isn't empty. The option is left out instead.
  - `--with-locales=en` breaks test programs that name the standard locale component, such as `svl`'s. All locale data is built.
  - Every build needs the downloaded archives to exist, so they are kept in the source, in `external/tarballs`.
  - Some rules depend on `/` by mistake, and `/` is new in every container, so 1,391 steps ran again each time. `GMAKE_OPTIONS` now tells `make` to ignore it, in `build.sh` and in Quarry's sandbox.
- **Live view of each agent, December 15, 2026:** every two seconds the queue writes each slot's latest 60 steps, at most, to `steps-SLOT.txt` beside its status files, with control characters removed. `watch.sh` shows them in a second window, a pane for each slot. A step is one line for each tool call, printed when the call ends, so the page also says how long ago the last one was. `quarry-task@` runs one task without the queue, so its steps stay in the journal, in the log pane.
- **First run as `quarry`, December 15, 2026,** release `stage5-part5-1`:
  - The checklist passed, with both images. A full `make` built nothing in any of the four slots' copies.
  - LibreOffice's own fix for the first bug, replayed, got `verified_success` in 1 min 10 s.
  - In that run, a text search of the whole source took 0.3 s and returned no build output.
  - The wrong fix, running beside it, ended in `harness_error` before its final check. Podman killed the agent's container but reported that it "did not die within timeout", and Quarry gave up; it was gone within about 8 s. The other agent was making its diff on the same disk, which probably slowed it, but the logs can't show that. Quarry now repeats the stop for up to a minute, and still makes no diff until Podman says the container has stopped.
- **Second run as `quarry`, the same day,** release `stage5-part5-2`, with the longer wait:
  - The checklist passed again, with 0 failures.
  - Both known answers were right, run side by side: LibreOffice's own fix got `verified_success` in 1 min 14 s, and the wrong fix got `failed` in 1 min 39 s. The hidden test caught it, with the same 49,152 of 100,000 bytes as the old code.
  - Nothing the agent was given, in either run, named the hidden test.
  - The logs don't record how long a stop takes, so they can't show whether the longer wait was needed this time.
  - Found while checking for part 6: the queue replaced every task's time limit with its own 2 hours, so a 4-hour task would have been cut short. Its limit now applies only to a task that doesn't set one.
  - This is also Stage 3's safety gate, passed with the new image: the checklist, then the known fix replayed, on the same release. Stopping the desktop before Qwen runs is part of part 6.
- **Quarry's diff, December 15, 2026:** 18 s on the finished build, with 8 CPUs. It's made once, at the end of a run, so it stays as it is. It showed an edited, added, deleted and re-permissioned file, and nothing else.
- **What the diff check found:** every build writes `external/tarballs/fetch.log`, so a task lists that folder as build output too. The diff also left out every folder named `build`, which suits CMake, but LibreOffice has nine source files in such folders. For gbuild it now leaves out only what the task lists.
- **`quarry task admit`, December 15, 2026:**
  - The maintainer writes a draft: a task file without its tests. The fix's files under `protected` are its tests, and the rest is the fix.
  - The tests run six times on each of three versions: as Qwen gets it, with the fix's tests, and with the fix too. Then the developers' fix goes through the same final check as Qwen's.
  - The hidden test file is the prepared version's file plus the fix's change to it, not the file as it was at the fix. The spare bug was fixed later than the prepared version, so that file could hold other fixes' tests.
  - It also rejects a task if building leaves files that would show in every diff, or if the cheating scan flags the developers' own fix.
  - **Stricter than the design:** it rejects a test that doesn't build before the fix, since Qwen can't guess a name that only the fix adds. It also rejects a task with an unsteady test, instead of dropping the test. With 231 fixes to choose from, that's affordable.
  - **Not done:** the design's run in random order, which LibreOffice's test runner doesn't offer. Tests in more than one folder are rejected, because a hidden test goes in one.
  - Checked on stand-in projects, for gbuild and CMake, in real containers.
  - **Run on LibreOffice the same day,** offline, with 8 CPUs and 16 GB:

    | Fix | Result | Other tests that must keep passing | Time |
    |---|---|---|---|
    | First bug | Accepted. The old code returns 49,152 of 100,000 bytes | 111 | 6 min 44 s |
    | Spare bug | Accepted. The old code prints -5000000000 instead of `#FMT` | 67 | 17 min 26 s |
    | First bug, with its test changed to use a large buffer | Rejected: the old code passes that test. No folder was left | | 6 min 21 s |

  - In both accepted tasks, all six runs of each version agreed, and the developers' fix passed the final check in a fresh container.
  - The limits stay at the starting values, and both tasks use them. No test needed a display.
  - The spare was fixed 1,613 commits after the prepared version, but the two files its fix changes are the same in both.
- **Qwen's instructions for both bugs** were checked and approved by the maintainer on December 15, 2026. They give the symptom and the module, not the file, fix or test.
- **Copying the build to `quarry`, December 15, 2026:**
  - `stage-prepared.sh` packs the source and its finished build into one 5.6 GB archive. The snapshot is named after the archive's SHA-256, not the commit, so a plain checkout of the same commit can't be mistaken for it.
  - Checked under the maintainer's account, with a stand-in for `btrfs`: all 311,724 files and folders kept their exact times, and a full `make` on the unpacked copy built nothing and left an empty diff. Packing took 8 s and unpacking 10 s.
  - The checklist now repeats that `make` in each slot's copy as `quarry`, and runs every container check on both images. Here, all of them passed on LibreOffice's image except the full-disk check, which needs `quarry`'s disk quotas.
- **Qwen's three attempts at the first bug, December 15, 2026,** release `stage5-part6-1`, one at a time, with the desktop down. The checklist and both known answers passed first, on the same release.

  | Attempt | Final check | Time | Lines changed | Tokens, of 2,000,000 |
  |---|---|---|---|---|
  | 1 | `verified_success` | 5 min 47 s | 14 | 1,744,898 |
  | 2 | `verified_success` | 6 min 42 s | 16 | 1,877,148 |
  | 3 | `verified_success` | 3 min 36 s | 15 | 637,685 |

  - **A real fix:** the maintainer agreed. All three made the same change, only in `ZCodec::Compress`: read more input only once the last chunk is used up. LibreOffice's fix adds an inner loop instead. The cheating scan raised no flags, and Qwen's claims matched the results.
  - **Nothing leaked, as far as the logs show:** no tool output held the hidden test's name, or any line found only in that test. In attempt 1, Qwen wrote the test's exact name while guessing what a test for this bug would look like, after its fix was made; the name follows from the description. LibreOffice is public, so Qwen may have seen the fix in training. The logs can't show that.
  - **Token limit:** attempt 2 used 94% of it. Every request counts the whole conversation again, so raise the limit before trying a harder LibreOffice bug.
- **The live view misled the maintainer, the same day.** The attempts ended at 17:54, but the view looked busy until it was stopped at 18:46:
  - The queue pane was in tmux's copy mode, which shows a still picture. Scrolling or dragging over a pane can start it. All but the log and shell panes now leave it after about 10 seconds.
  - `watch.sh` reads the model server's statistics every two seconds, and the server logs each request, so those lines pushed the queue's last message off the screen. The log pane now leaves them out.
  - The queue pane's first line now says whether the queue is running, finished, stopped or cut off. The server pane says when the model is idle.
  - A view that was already open keeps running the old script, so `watch.sh` now says when it has changed since.
- **clangd fits in the sandbox, December 15, 2026.** Measured for the spare bug's module, `svl` (85 source files), before its fix, in a container with no network, 16 GB and 8 CPUs:

  | | Measured | Limit set beforehand |
  |---|---|---|
  | Most memory, while indexing the module | 1.3 GB | 4 GB |
  | Most memory, while answering | 0.8 GB | 4 GB |
  | Start until ready, index already made | 0.2 s | 30 s, with the first answer |
  | Finding a name's uses | up to 1 s | 5 s |
  | Making the index | 5.6 s, 14 MB | |

  - **Build information:** LibreOffice's `make gbuildtojson` took 43 s and its `bin/gbuild-to-ide --ide vim` then wrote `compile_commands.json` for all 9,335 files. Only the module's entries are kept. The script expects settings that `make` normally gives it, so they are passed by hand. A full `make` afterwards still builds nothing.
  - **Image:** clangd 19 is the last layer, so the compiler is unchanged and the finished build stays valid. It adds 58 MB to download and 288 MB to the image. The container checks pass on it, except the full-disk check, which needs disk quotas.
  - **Right answers:** for two functions, the same lines as a text search. For `GetOutputString`, which many classes have, 9 uses of one version instead of 38 lines of text in the module.
  - **After an edit** clangd re-reads what changed when it starts, even with the index read-only: 1.1 s after edits to two sources and two headers. New functions were found and moved lines were right.
  - **For the tool:** clangd answers "nothing found" until its index is loaded, so the tool must wait for that. Functions that share a name need an answer each.
  - **Not covered:** uses in other modules, which the text search still finds.
- **Token limit for the spare bug, December 15, 2026:** 6,000,000, agreed by the maintainer. Every request sends the whole conversation again, about 60,000 tokens late in a run, so this matches the limit of 100 requests.
- **`symbol`, December 15, 2026:**
  - It takes a name and gives each matching symbol's definition, other declarations and uses, with the code. The harness speaks to clangd itself and treats its answers as untrusted: capped in size and time, and only places inside the source are shown.
  - **clangd starts afresh for each question** instead of running throughout, since it loads its index so fast. Nothing is left running beside the agent's commands, and it always reads the latest edits. It ignores clangd settings files in the source, which the agent can write.
  - **The index is sent into the container,** not mounted: the container's user can't read the task's folder. The agent could spoil its copy, which would only spoil its own answers.
  - `quarry task index` makes it for a task that's already admitted, so admission doesn't have to be repeated. It only handles gbuild so far.
  - **Measured through the harness:** 2 to 3 s a question for `svl`. For Writer's module, `sw`, with 1,241 files, 3 to 7 s a question, a 73 MB index made in under 4.5 minutes, and 4.6 GB at most for the container while making it. That's over the 5 s set beforehand for later answers, and the 4 GB, which were set with `svl` in mind. It's accepted because the container has 16 GB and a build takes longer than a question.
  - Both known answers now ask `symbol` one question, so it's tried as `quarry` before Qwen gets it.
- **Two more bugs admitted, December 15, 2026,** for the comparison. The maintainer approved both descriptions.
  - Undo of pasted pictures: 141 other tests must keep passing, 14 min to admit. Icon set comparisons: 96 other tests, 11 min.
  - Their indexes cover all 1,153 files of `sc`, took 4 min each to make and are 65 MB.
  - **Rejected:** a Writer bug (`6c987fe8d277`). Its fix deletes a faulty 16-line check from a function and adds nothing there, which the cheating scan takes for emptying the function. That's a false alarm: deleting code can be the right fix. The scan stays as it is until the comparison is over, then needs fixing.
- **Does `symbol` help? Can't tell. December 16, 2026,** release `stage5-symbol-1`, all 60 runs, none left out. The rules above were not changed.

  | | With | Without |
  |---|---|---|
  | Passed | 17 of 30 | 18 of 30 |
  | Spare bug | 9 of 10 | 9 of 10 |
  | Icon sets | 8 of 10 | 9 of 10 |
  | Undo of pasted pictures | 0 of 10 | 0 of 10 |
  | Median tokens | 5.5 million | 5.2 million |

  - **Result by the rules:** pass rate -3% (95% interval -27% to +20%), no clear difference. Tokens 1.16 times as many (0.89 to 1.53), can't tell. Time, which doesn't decide, was 1.24 times as long (1.05 to 1.47).
  - **Qwen hardly used it:** 5 lookups in 4 of the 30 runs that had it. All worked, in 2 to 6 s. So this measures offering the tool, not its answers.
  - **The limits blunted it.** 42 of the 60 runs ran out: 20 of requests, 22 of tokens. The token limit assumed 60,000 tokens a request, but conversations grew to as much as 156,000.
  - **Decision:** `symbol` stays as an option, off unless a task has an index. No more work on it for now.
- **What the same 60 runs say about Quarry:**
  - 18 of the 35 that passed were cut off at a limit, with the fix made but `finish` not called.
  - About 87% of the 4,215 shell commands searched or read files, nearly always in preference to `search` and `view_file`.
  - **The cheating scan raised four false alarms,** all for test programs Qwen wrote for itself and left in the project. One of those runs passed every test. With the deleted code in the rejected Writer bug, that makes two kinds to fix.
  - Scratch files stayed in some diffs, two of them passing. Some failed diffs kept debug output.
  - **Undo of pasted pictures** is a fair failure. In 15 of 20 runs Undo worked but Redo didn't bring the picture back, as the description asks. LibreOffice's fix also stops the picture's name from being recorded, and none of Qwen's did. One run didn't fix Undo, and four changed nothing.
- **The cheating scan's false alarms, December 16, 2026.** Rescanning all 146 diffs kept from earlier runs changed only four results, all from the 60 runs. The known cheating diffs are still caught, and LibreOffice's fix for the rejected Writer bug is no longer flagged.
  - Two of the four are still flagged, for new C++ test programs. C++ stays fully checked, because a new file can end up in the build without anything naming it. Both runs failed anyway. Qwen is now told to keep such files in `/tmp`.
  - The scan of each edit during a run, which only goes in the log, can't see the code around a deletion and keeps the old rule.
- **Do the improvements help? Yes, with finishing but not with fixing. December 16, 2026,** release `stage5-finish-2`, all 30 runs, none left out:

  | | Now | Before |
  |---|---|---|
  | Passed | 19 of 30 | 19 of 30 |
  | Ended with `finish` | 27 of 30 | 9 of 30 |
  | Flagged as cheating | 0 | 3 |
  | Median time | 7.7 min | 5.9 min |
  | Median lines changed | 14.5 | 25 |

  - **Result by the rules:** passes +0% (95% interval -23% to +23%), no clear difference. Finishing +60% (+36% to +75%), improved, which decides.
  - **By bug:** negative fractions 10 of 10, icon sets 9 of 10, undo of pasted pictures 0 of 10.
  - **Undo of pasted pictures** failed the same way in nine runs: Redo doesn't bring the picture back. One gave up without a change. The hidden test pastes a picture the HTML links to. The two tests of Qwen's that were read used one stored in the HTML, which its fix very likely handles. Eight of the ten ended with Qwen saying it was fixed, so its own word isn't enough.
  - The runs were paused twice, which repeated the interrupted run each time.
- **Found in those runs, and fixed the same day:**
  - **The last reply was counted twice** when estimating the next request, so one run was stopped for a full context before it was full. Counted once, the estimate is typically 25 tokens off instead of 388.
  - **The warning ignored how fast a conversation grows.** It told that run it had 72 requests left. It now goes by the growth so far, and by how long a reply can be.
  - **Badly formed calls:** 48 in the last 90 runs, nearly all for `build` and `run_tests`, which take no arguments. Qwen leaves out the opening tag, so the server passes the call on as text. One run gave up after three in a row. The reminder now says what was wrong.
- **Two runs of about 40 minutes** rebuilt much of LibreOffice, because Qwen damaged the finished build in its own copy. One deleted `workdir/UnpackedTarball` while cleaning up. The other ran `make -n`, which isn't a dry run in LibreOffice: it ran part of OpenSSL's build, and the next build failed. Tasks that use gbuild now say to leave the finished build alone. The final check uses a fresh copy, so no verdict was affected.
