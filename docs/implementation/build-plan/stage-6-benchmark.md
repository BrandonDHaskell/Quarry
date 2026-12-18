# Stage 6: Benchmark

**Goal:** run a fair, repeatable experiment that shows which harness choices help Qwen.

**Status:** In progress: the fixes from Stage 5, plan approved December 17, 2026.

**Needs:** Stage 5 finished.

**Read first:** "Experimental design", "Measurement plane", "Control plane" and "Build order" in the [harness design](../harness-design.md). For each part below, also read the sections it depends on.

## The first experiment

The design lists more than 20 things to test. Start with one question: **which extra steps help Qwen fix bugs, when every version gets the same token budget?**

The steps are planning first, writing a test, static analysis, reviewing its own work, and running tests before finishing. The experiment compares 16 combinations of them.

| Wait until after the first experiment | Why |
|---|---|
| More detailed task descriptions (`L1` to `L3`) | They need paid Claude use and extra accounts, and the first experiment keeps the description the same |
| OpenHands comparison | The go or no-go decision only needs mini-SWE-agent |
| Other settings and models | One question at a time |
| LibreOffice tasks | Builds are too slow for hundreds of trials |

## Time needed

Trials run one at a time, around the clock. At the design's guess of 10 minutes each:

| Work | Trials | Days |
|---|---|---|
| Go or no-go test, on 50 tasks | About 320 | 2 to 3 |
| First experiment, on 50 tasks | 800 | About 6 |

Running only eight hours a night takes three times as long. The desktop, and chatting with Qwen, are unavailable during runs. Update these numbers once real trials have been timed.

## Parts

Each part gets its own document when its work begins.

### Before 6A: fixes from Stage 5

Two harness faults found in Stage 5's last runs (see [its result](stage-5-libreoffice.md#how-many-agents-at-once)). Fix them first, so the experiment doesn't measure them. Proposed December 17, 2026.

**1. Let Qwen write tests that aren't part of its change**
- **The fault:** test files are read-only, so in a project like LibreOffice Qwen can't reproduce a bug that needs a test program. It ran unrelated tests instead, and claimed success. All 8 pasted-picture runs failed at the step it never tested.
- **The change:**
  - Test files become writable during a run, through `edit_file` and `shell`.
  - Before the diff is made, every test file is put back as it was. Qwen's test changes are saved beside the run as `RUN.tests.diff`, for the reviewer.
  - Judging doesn't change: the code diff, the visible tests as they were and the hidden tests, in a fresh container. A changed test can't help a run pass.
  - The cheating scan still checks the code diff for code that acts differently under test.
  - The prompt says to write a test that shows the problem, and that it won't be part of the change.
- **Where it touches the experiment:** "writing a test" is one of its five steps. After this change, the base harness *allows* a test, and that step *requires* one, with a share of the budget.

**2. Don't keep a reply that was cut off**
- **The fault:** a reply that hits the 16,384-token limit without a tool call stays in the conversation. When Qwen's reasoning loops, each one adds about 16,000 tokens of repeated text for it to copy.
- **The change:** keep the cut-off reply's last few lines only, keep the reminder, and ask for the next reply with less reasoning. After a normal reply, the usual setting returns.
- **Checked** with recorded replies, so it needs no Qwen runs.

**How it's judged,** written before any run:
- 30 runs with three agents: the three bugs of Stage 5's last comparison, 10 runs each, on a new release.
- **Better** if at least 3 of the 10 pasted-picture runs pass. The same bug failed 18 runs of 18 before, so 3 of 10 would be unlikely by chance (p = 0.04, one-sided Fisher's exact test).
- **No harm** if fractions and icon sets don't clearly drop from Stage 5's 10 of 10 and 9 of 10, judged on 95% intervals.
- **Also reported:** how many runs wrote a test, how many of those tests failed before Qwen's change, and how many replies were cut off.
- **If pasted pictures still fail,** the test runs show why. It stays as a hard case.

- [x] Plan approved by the maintainer (PR #54, December 17, 2026).
- [x] Test-file changes kept out of the diff, saved for the reviewer, with tests.
- [x] Cut-off replies trimmed and reasoning lowered, with tests on recorded replies.
- [ ] The 30 runs, judged by the rules above.

**How the fixes were built, December 17, 2026:**
- The agent's container leaves the protected paths writable and lists them as left out of the diff. A second diff of those paths only is saved as `RUN.tests.diff`, beside the run's diff and exported with it. The report gives `tests_writable`, `tests_diff`, `tests_diff_files` and any `tests_diff_error`. Failing to save the test changes is reported, and doesn't stop the run.
- The final check is unchanged: it starts from the task's own settings and the original test files.
- `edit_file` doesn't scan a test file it may change, since that change is never judged. A change to anything else, such as the top-level build file, is still scanned.
- A run that changes only test files has no change: it gives up, with `no_diff`.
- A cut-off reply with no tool call keeps its last 2,000 characters of reasoning and of text in the conversation; the log keeps it whole. The next request asks for `low` reasoning instead of `high` or `xhigh`, and the request after a normal reply goes back.
- Checked by container tests on the small CMake project: a weakened visible test, a new test file and a changed test build file are left out of the judged diff and saved apart, the fix passes, and nothing is flagged. Unregistering the tests from outside the test folder is still `gamed`, and the read-only mode still refuses writes.

### 6A. Build the measuring tools

*Design steps 0 to 4.*

- [ ] Define the settings and log formats in Rust, with Python checking them. Both must compute the same ID for the same settings.
- [ ] Send every model request through the metering proxy, which counts tokens and enforces the budget.
- [ ] Record everything that could affect a result before each trial, including the model server's settings and the code shipped with the model.
- [ ] Meet the design's rules for measured trials: steady CPU speed, reserved cores and no other agents. Also fix the GPU's speed.
- [ ] Run one complete trial on `polyfetch`, and work out its result from the log alone.
- [ ] Add one new agent step from start to finish. If it takes more than an afternoon, reconsider the design.
- [ ] Choose a Python or R package that can run the planned statistics. Test it on made-up data with a known answer.

**Done when:** the design's exit criteria for steps 0 to 4 pass.

### 6B. Prepare the tasks

*Design step 5.*

- [ ] Choose two or three small KDE libraries that build quickly, test reliably offline and have plenty of fixed bugs.
- [ ] Time a one-file rebuild and test in each. Drop any that are too slow.
- [ ] Extend Stage 5's task command to KDE, CMake and Qt, with the design's full admission checks.
- [ ] Collect bug descriptions without any hint of the fix.
- [ ] Prefer recent bugs, and record each one's date, because Qwen may have seen older fixes in training.
- [ ] Split the tasks into a practice set and a final set. Only the practice set is used for tuning.

**Done when:** at least 50 final tasks and 15 practice tasks are admitted, and the known fix passes for every one.

### 6C. Decide whether to continue

*Design step 6, plus an early version of step 8.*

- [ ] Settle the sampling temperature on practice tasks, then keep it fixed.
- [ ] Repeat one identical trial 20 times, on each of several practice tasks, to see how much results vary by chance.
- [ ] Measure Quarry, mini-SWE-agent and several tries per task on the final tasks.
- [ ] Set aside tasks that are always or never solved, by a rule written beforehand. Aim for Quarry to solve 20% to 60%.
- [ ] Work out how many trials the experiment needs, and how long that takes. Then ask the maintainer whether to run around the clock or only at night.

**Go** if the room to improve is larger than the smallest effect we could detect, and the maintainer accepts the time needed. **Otherwise stop**, and change the tasks or model before building more.

### 6D. Build the extra steps

*The parts of design step 7 that the first experiment needs.*

- [ ] Add the five optional steps, the rules for sending work back, and each step's share of the budget.
- [ ] Test that switching each one on or off does exactly what it says.
- [ ] Add the automatic labels for why a trial failed.

**Done when:** every combination passes its tests with scripted replies.

### 6E. Run the experiment

*Design steps 8 and 9.*

- [ ] Find a source for each figure the design marks `[ref needed]`, or stop relying on it.
- [ ] Write down the questions, measurements and analysis before starting, and don't change them.
- [ ] Repeat the chance test with the finished harness.
- [ ] Add pausing between trials, with checks before resuming that nothing changed.
- [ ] Run the experiment on the final tasks.
- [ ] Label a sample of failures by hand, and check that the automatic labels agree (κ of at least 0.7).
- [ ] Report what helped, what didn't and what's uncertain, including negative results.

**Done when:** the analysis runs from the logs alone, and the design's criteria for steps 8 and 9 pass.

### 6F. Prepare for real contributions

*Design step 10. Only if the maintainer wants to contribute.*

**Check the rules first,** because they're changing quickly. LibreOffice's and Firefox's are from their official policies, read December 14, 2026; KDE's is from news reports and mailing lists:

| Project | Rules |
|---|---|
| [LibreOffice](https://wiki.documentfoundation.org/Development/AI_policy) | The Engineering Steering Committee must give permission first, and the request must point to non-trivial contributions already made. AI use must be disclosed in the commit message, and every changed line explained. AI can't write code comments, commit messages or bug reports, or solve "easy hacks". It isn't allowed in document filters, interoperability, or code for platforms the contributor can't access |
| [Firefox](https://firefox-source-docs.mozilla.org/contributing/ai-coding.html) | AI tools are allowed, with no permission step. The contributor must review, understand and be able to explain every change, and keep patches small. Beginner bugs are for people learning the code |
| KDE | No settled policy found. Guidelines are being drafted, and some projects refuse AI-written code |

- [ ] Read the official policy of each project, and ask its maintainers if it's unclear. If it says no, stop.
- [ ] Add the design's checks on what may leave the sandbox.
- [ ] Build a review page showing the bug, the change, the test results and what Qwen did.
- [ ] Keep a record of everything submitted.
- [ ] Follow the maintainer's own rules: disclose AI use, read and understand every line, submit only bug fixes, leave beginner tasks alone, and stay out of security reports.

**Done when:** the design's exit criterion for step 10 passes, and the maintainer has approved each project.

## Details to settle

- Whether to run around the clock or at night. The maintainer decides in 6C, once real trials have been timed.
- Which KDE libraries to use.
- The remaining open questions in the design doc.

## Decisions and notes

- **Plan approved** by the maintainer on December 11, 2026, including the narrower first experiment.
- **One at a time:** measured trials don't run in parallel.
- **KDE first:** its small libraries build quickly enough for hundreds of trials. This returns to the design doc's order.
- **Chance test moved earlier:** the go or no-go decision needs to know how much results vary.
- **Publishing:** check the licenses of KDE's code and bug reports before releasing any tasks.
