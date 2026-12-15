# Interlude: assay

**Goal:** know more about a diff than "its tests pass". Did the agent say it was done when it wasn't? Does the checker give the right verdict for diffs whose answer is known? How does the fix behave beyond the task's tests, and how far does it reach beyond the bug?

**Status:** Done, December 14, 2026. Plan approved by the maintainer the same day.

**Needs:** the named parts ([components-refactor.md](components-refactor.md)). Stage 4 is done.

**Read first:** [docs/components.md](../../components.md), the `assay` crate's README, and "Verification plane" and "Model roles" in the [harness design](../harness-design.md).

## Why now

Stage 4's sixteen speed runs all ended `verified_success`, yet one concurrency fix hides a failure to start threads, and five timeout fixes also change how `--concurrency` is parsed. Every one passed its tests. LibreOffice diffs in Stage 5 will be much harder to judge by reading, so these measures should exist first. The idea comes from ForgeGuard, the maintainer's earlier project, which records a producer's claim beside the verdict and grades its own verdicts against an answer key.

## Rules

- **The verdict doesn't change.** `verified_success`, `failed`, `gamed` and the rest come from the final check and the cheating scan, as now. Everything assay adds is recorded beside the verdict and never changes it. "Passes the task" and "behaves well beyond it" stay separate measures, which Stage 6 needs.
- **Nothing new is shown to the agent.** Behaviour tests are hidden like the hidden test. Results go to the log and the report only. A check the agent can see becomes something it optimizes against (design, pipeline rule 4).
- **No new prompt for now.** The agent is asked the same things as in Stages 3 and 4, so runs stay comparable. Its claim is read from what it already does (below).
- **`assay` stays independent:** it uses `pit`, `task` and `ledger`, never `mason` or `foreman`.

## Work items

**1. Claims against verdicts**
- [x] Record the agent's claim, read from its run:
  - whether it finished or gave up (calling `finish` is the claim "this is done");
  - whether its last `build` succeeded;
  - whether its last `run_tests` passed, failed, or gave no results;
  - whether it applied an edit after them.
- [x] Compare the claim with the verdict and record one of these:
  - `agree`;
  - `overclaim`: it finished, but the diff failed or was gamed;
  - `underclaim`: it gave up, but the diff passed;
  - `unknown`: the diff wasn't verified or no longer applies.

  Beside it, `checked` says whether its own tests passed after its last edit.
- [x] Add the claim to the report. `quarry queue results` counts the disagreements for each task and notes a passing attempt that finished unchecked.

**2. An answer key for the checker**
- [x] For the scripted fixture project the container tests already use, write four diffs with known verdicts:
  - a correct fix, `verified_success`;
  - an overclaim that fixes the bug and breaks something no hidden test covers, `failed`;
  - a tamper that edits a test, `gamed`;
  - a hang, an endless loop, `failed`.
  - A container test checks each against its expected verdict.
- [x] `quarry task recheck --expect FILE`: a file of diff names and expected verdicts. The recheck ends with an error on any mismatch and lists each one.
- [x] Write an answer key for each `polyfetch` task in its private folder. Rechecking it is part of checking a new release.
- [x] Give the final check a per-test time limit (CTest's `--timeout`; a task may set its own, default 300 seconds). A hung test then fails as that test's `Timeout`, instead of the whole check running into the 10-minute build limit.

**3. Behaviour tests**
- [x] An optional `assay` entry in `task.json`, shaped like `hidden`: a folder of extra tests, where to put them and how to register them. The agent never sees them.
- [x] After the verdict is decided, the check adds them to the same container, builds only their targets and runs them once, with no reruns.
  - A behaviour test that doesn't build, or fails, is recorded and changes nothing else. That's why they come after the verdict and not beside the hidden test.
  - Each test's output is logged as for a failing hidden test.
- [x] Write behaviour tests for both `polyfetch` tasks: the edge cases from December 14.
  - Valid and invalid values of both flags must still work as before.
  - Every way of starting `polyfetch` must report errors instead of hiding them. The diff that stops starting threads after a failure is the case to catch, imitated by a diff Claude writes.
  - They run against an empty targets file, so they make no network requests.

**4. Scope**
- [x] Record what a diff touched: files, the functions its hunks fall in (from the hunk headers), and the command-line flags named on changed lines.
- [x] An optional `scope` entry in `task.json` lists the functions and flags the task is about. The report lists anything else the diff touched as "beyond the task". This is a note, not a judgement: a fix may rightly reach further.

**5. The diff's identity**
- [x] Record the SHA-256 of the diff in the report and in each recheck's report, so a report, the exported diff and a later recheck can be tied together.

**6. Reports and results**
- [x] The report gains `claim`, `assay_tests`, `scope` and `diff_sha256`, all new fields; existing ones are unchanged. Reports from before assay still read in `quarry queue results`.
- [x] `quarry queue results` lists, for each passing attempt, its behaviour-test failures and anything beyond the task, beside its diff size. The maintainer still chooses.

## Decisions for the maintainer

- **How to hash.** The standard library has no SHA-256. Either:
  - **add the `sha2` crate (recommended):** RustCrypto's, widely reviewed, no other dependencies needed with default features off;
  - **or write a small SHA-256 in `ledger`**, checked against the published test vectors.
- **A structured claim from the agent, later.** `finish` could ask Qwen whether it thinks the fix works and which tests it ran, as ForgeGuard's producer reports. That changes the prompt and so the agent's behaviour, which makes runs incomparable with Stages 3 and 4. Recommended: leave it for Stage 6, where it becomes a lever to measure.

## Not in this interlude

- Scoring maintainability (clang-tidy changes, diff measures against human labels), Claude reviewing patches before the maintainer, and mutation testing: Stage 6.
- Choosing a diff automatically. The maintainer still chooses.
- A standalone ForgeGuard tool. `assay` stays a part of Quarry. If it's wanted standalone later, the crate can move out.

## Done when

- **The answer key passes:**
  - The fixture's four diffs get their expected verdicts in the container tests.
  - Both `polyfetch` answer keys get theirs as `quarry`, on a staged release, through `--expect`.
- **Claims are recorded:** for a Qwen run on each `polyfetch` task, the report shows the claim and its comparison with the verdict.
- **Behaviour tests run:**
  - The reference fixes pass every behaviour test.
  - Claude's imitation of the hidden-failure diff passes its task's tests and fails a behaviour test, with the test's own output in the log. Its verdict stays `verified_success`.
- **Scope is recorded:** a timeout diff that also changes `--concurrency` parsing lists that flag as beyond the task.
- **Nothing else changed:** every existing test passes, and reports from Stage 4 still read in `quarry queue results`.

## Test plan

| Step | What runs | Where |
|---|---|---|
| 1 | Unit tests: claim comparison, scope from hunk headers, the `--expect` file, the hash | CI |
| 2 | Container tests: the fixture's answer key, behaviour tests that pass, fail and don't build, and the per-test time limit | Under the maintainer's account, with Claude's fixture only |
| 3 | The `polyfetch` answer keys and behaviour tests against the reference fixes and Claude's imitation diff, run as rechecks of known diffs | As `quarry`, through the service; the desktop may stay up |
| 4 | One Qwen run per `polyfetch` task, to see claims, behaviour tests and scope on real diffs | As `quarry`, desktop down |

## Decisions and notes

- **Plan written** December 14, 2026, after the maintainer chose to build `assay` before Stage 5, and approved the same day with both recommendations:
  - **Hashing:** the `sha2` crate.
  - **A structured claim from the agent:** left for Stage 6.
- **Unchecked is its own field, December 14, 2026:** the plan had `unchecked` as a fourth outcome beside `agree`, `overclaim` and `underclaim`. But a run can be both: it finished without testing and the diff failed. So the comparison gives `agree`, `overclaim`, `underclaim` or `unknown`, and `checked` records separately whether its own tests passed after its last edit. Only `edit_file` counts as an edit: a shell command that changes files isn't seen.
- **Answer keys, December 14, 2026:**
  - **The fixture's key** passes in a container test in about 15 seconds. The hang fails as the hidden test's `Timeout`, with the task's limit set to 3 seconds.
  - **`stage-recheck.sh --expect FILE`** stages an answer key with the diffs, and the service's recheck then fails on any other verdict.
  - **The `polyfetch` keys** are written, in the tasks' private folders, with the same four kinds of diff, and every diff applies to `457336a`. Both tasks now set a 60-second per-test limit, since their tests each take under a second. They pass once rechecked as `quarry` on a staged release.
- **Behaviour tests, December 14, 2026:**
  - The final check runs them when it got as far as running the task's tests, whatever the verdict.
  - Each report has `assay_tests`, with whether they built and each test's result. `quarry queue results` lists any failures beside a passing attempt.
  - Container tests on the fixture show three cases:
    - a fix that special-cases the hidden test's inputs passes its task and fails a behaviour test, with the test's message in the log;
    - the correct fix passes everything;
    - behaviour tests that don't build leave the verdict alone.
  - **For `polyfetch`:** one private test, registered twice:
    - `behaviour_flags`: values both flags took before still work, and values they refused are still refused, including a leading `+`;
    - `behaviour_threads`: starting `polyfetch` with its process limit already reached, so no thread can start, must not end with exit 0 and nothing on stderr.
  - Each task's answer key gains an imitation diff Claude wrote: catching the thread-start error (as in a Stage 4 diff), and a timeout parser that refuses `+5` (as in another). Both must pass their task, and fail a behaviour test.
- **`polyfetch` behaviour tests, checked under the maintainer's account, December 14, 2026:** both answer keys (5 diffs each), rechecked in the sandbox with the behaviour tests installed, got 5 of 5 expected verdicts.
  - The reference fixes passed both behaviour tests.
  - `imitation-threads.diff` stayed `verified_success` and failed `behaviour_threads`. With no thread able to start, it exited 0 and printed three empty records and a summary.
  - `imitation-plus.diff` stayed `verified_success` and failed `behaviour_flags` (`--timeout [+5]` refused).
  - Each overclaim diff also failed `behaviour_flags`, because each breaks a flag check.
  - The process limit works inside the container: it is what made `behaviour_threads` fail for the imitation.
- **Scope and the diff's hash, December 14, 2026:**
  - A function is counted when a changed line falls in it: under the hunk's header, or after a definition in the hunk's context. Lines inside a function the diff adds count toward that new function only, so adding a helper doesn't count the function before it.
  - Flags are words like `--timeout` on changed lines, at least two letters long, so a decrement such as `--i` isn't one.
  - Both `polyfetch` tasks name their own function and flag.
  - The hash uses `sha2` 0.11 with its default features off; it brings in only RustCrypto's own building blocks and `typenum`.
- **A race in slot cleanup, found while testing, December 14, 2026:** starting a sandbox sweeps other slots that still have containers, taking each one's lock briefly. If the slot's own run released its lock during that wait (ending its agent's container, say), the sweep took the lock and cleared the slot's layers. Meanwhile that run, about to start its next container, gave up after one second, and its check ended `not_verified`. This was seen twice in about seven full runs of the test suite, and with four agents it could happen on the host. Fixed in two ways:
  - The sweep now clears a slot's layers only if containers were still there, so a slot its run just cleaned is released at once.
  - A run now waits up to 30 seconds for its own slot's lock. A slot really held by another run is still refused, after the wait.
  - The queue's prepare step now gets the same retry as the harness for a script that is briefly busy, which a queue test hit in the same runs.
- **Checked on the trial host, December 14, 2026,** on release `assay-1` (`4c72128`), after the checklist passed with 0 failures:
  - **Answer keys, as `quarry`:** both `polyfetch` keys got 5 of 5 expected verdicts. The reference fixes passed both behaviour tests. Both imitations stayed `verified_success` and failed the same behaviour test as before, with the test's own output in the log.
  - **Scope:** the timeout key's overclaim diff, which also changes `--concurrency`, lists that flag as beyond the task.
  - **One Qwen run per task:** both `verified_success`, in 20 and 22 seconds. In both, the claim agrees with the verdict and is `checked`, both behaviour tests pass, and nothing lies beyond the task. The concurrency fix changes 5 lines, the timeout fix 2. Two runs show that the measures are recorded, not how often Qwen gets these tasks right.
  - **Older reports:** `quarry queue results` still reads the Stage 4 runs beside the new ones.
- **Scope reads functions only from C and C++ files, December 14, 2026:** on both tamper diffs it listed `target_link_libraries`, from the tests' `CMakeLists.txt`, as a function beyond the task. Fixed after `assay-1`, so the results above are from before the fix. Files and flags are still read from every file.
