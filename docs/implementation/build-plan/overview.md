# Quarry build plan

This is the order for building Quarry. The goal of the early stages is a working, sandboxed coding agent. Benchmarking comes last.

**Where it's heading** (the maintainer's direction, December 14, 2026): agents working inside a CI/CD pipeline, set up for a project's language and rules. Agents propose fixes, fixed checks outside their control judge them, and a person approves. Agents don't run the pipeline or approve their own work. What comes first is Quarry working well and producing purposeful fixes; submitting them to open-source projects comes second.

## Stages

| Stage | In brief | Status |
|---|---|---|
| [0. Clean start](stage-0-clean-start.md) | Add automatic checks and merge the existing work | Done |
| [1. Read-only agent](stage-1-read-only-agent.md) | Let Qwen read and search one folder to answer questions | Done |
| [2. Sandbox](stage-2-sandbox.md) | Build the locked-down container that agent code will run in | Done |
| [3. Coding agent](stage-3-coding-agent.md) | Secure Docker access, then let Qwen edit, build and test code | Done |
| [4. Parallel agents](stage-4-parallel-agents.md) | Run two, then four, agents that can't affect each other | Done |
| [Interlude: named parts](components-refactor.md) | Divide Quarry into named parts, one crate each ([components](../../components.md)) | Done |
| [Interlude: assay](assay.md) | Know more about a diff than "its tests pass": claims, an answer key, behaviour tests, scope | Done |
| [5. LibreOffice](stage-5-libreoffice.md) | Work on a very large C++ project | Done |
| [6. Benchmark](stage-6-benchmark.md) | Measure which harness choices help | In progress: the fixes from Stage 5 |

**Already working:** Qwen4 runs locally. `quarry chat` talks to it, and `quarry agent` lets it answer questions about one folder by reading and searching it (10 of 10 correct on `polyfetch`). `quarry task` runs Qwen as a coding agent in the sandbox, started as a locked-down service; on its first attempt it fixed a real bug in `polyfetch`'s C++ client, confirmed by a hidden test. Up to four agents run at once, each in its own slot, finishing the same work about 1.8 times as fast as two.

Paths in the documents of Stages 0 to 4 are from before the interlude: `harness/src/` is now split across `crates/`, `scripts/host/` is `scripts/bedrock/`, `scripts/sandbox/` is split into `scripts/pit/`, `scripts/foreman/` and `scripts/bedrock/`, and the binary `harness` is `quarry`.

Stages run in order. A stage starts once the previous one's "Done when" checks pass, and there are no calendar deadlines.

## Rules for every stage

1. **Claude writes code; the maintainer operates the host.** Claude never uses `quarry` or makes host changes.
2. **Qwen's code runs only as `quarry`, started by the maintainer.** Claude may test the sandbox under the maintainer's account, using only fixed commands Claude wrote.
3. **The isolation runbook's full checklist passes before Qwen runs any code.** That is the gate between Stages 2 and 3.
4. **Quarry never works on its own code.** The Quarry repo isn't given to an agent.
5. **Each agent gets its own sandbox**, even when agents work on unrelated tasks.
6. **Diffs are the output.** An agent never changes the main copy of the code.
7. **Benchmark trials run one at a time**, because sharing the GPU and CPU can change answers and timings.
8. **Interactive use and automated runs take turns.** The maintainer uses the harness to chat with and test Qwen when no automated run is going.

## Using the stage documents

Stage 6 is the least certain, and splits into a document per part when its work begins. Before a stage starts, its document is completed and approved. During the stage, it records progress and decisions.

## Decisions to come back to

- [ ] **Experiment schedule:** run Stage 6's experiment around the clock or only at night? The maintainer decides in Stage 6C, once real trials have been timed.

## Proposed next steps

Not approved or scheduled yet. Each needs its own plan.

- [ ] **A CI failure becomes a task:** a failing CI run on one of the maintainer's own projects is turned into a Quarry task, and the result comes back as a draft pull request. A new bug has no hidden test, so this needs a trusted way to get one, and a decision on how patches leave the sandbox.
- [ ] **A second language:** `polyfetch`'s Go client, which does the same job as its C++ one.
- [ ] **Project rules:** a file per project with rules Quarry enforces, measures it reports, and guidance a person judges.
- [ ] **Firefox:** the second large project, and the likely place to submit fixes, because its AI policy allows them (see [Stage 6F](stage-6-benchmark.md#6f-prepare-for-real-contributions)). It adds several languages and GoogleTest.

## After all stages are complete

Ideas to come back to. They aren't part of any stage.

- [ ] **More benchmark questions:** more detailed task descriptions, other agents, other models and LibreOffice tasks (see [Stage 6](stage-6-benchmark.md)).
- [ ] **Chat about code:** add the file tools to `quarry chat`, so the maintainer can ask follow-up questions. Until then, each agent run answers one question.

## How this relates to the design doc

The [harness design](../harness-design.md) describes the full system, and its Build order starts with the benchmark machinery. This plan replaces that order until Stage 6.

| Design step | Where it happens |
|---|---|
| 0. Contract | Stage 6; a simple event log starts in Stage 1 |
| 1. Trial lifecycle | Stage 2, including the event log and a `polyfetch` build |
| 2. Metering proxy and budgets | Basic limits in Stages 1 to 3; the proxy in Stage 6 |
| 3. Minimal end-to-end trial | Agent and final check in Stage 3; the rest in Stage 6 |
| 4 to 10 | Stage 6 |

Parallel agents and LibreOffice (Stages 4 and 5) have no step in the design's Build order.

## Where the plan differs on purpose

Anything not listed here should follow the design doc and the [isolation runbook](../isolation-runbook.md). If it doesn't, treat that as a mistake in the plan.

| This plan | Design doc or runbook | Why |
|---|---|---|
| A working agent comes first | Benchmark formats come first | The maintainer wants something usable soon |
| The Docker fix is in Stage 3 | It's done before building starts | The maintainer chose this; no Qwen code runs before it |
| Stage 1 runs under the maintainer's account | The harness runs as `quarry` | Qwen can only read one folder and can't run code |
| Tests may run containers under the maintainer's account | Agent containers belong to `quarry` | Only fixed commands Claude wrote; the full check still runs as `quarry` |
| The metering proxy waits until Stage 6 | Every model call goes through it | Simple limits are enough until benchmarking |
| LibreOffice comes before KDE for the first large project | KDE comes first | The maintainer chose this; the benchmark still starts with KDE |
| The first experiment skips `L1` to `L3` and OpenHands | They're built before the first experiment | It doesn't need them |
| A small chance test comes before the go or no-go decision | All null calibration comes after it | The decision depends on it |
| `quarry` gets no internet access and reaches only the model server's port on loopback; its containers' host users get no network access at all | `quarry` can use a proxy, and both can use any local service | It's safer, and nothing needs the access yet |
| Stage 3 runs one task per service start | One long-running service | Simpler while there's one agent; Stage 4 adds the queue |
| Results are exported as a patch file and report | Results are exported as a Git branch | The maintainer reads the patch before any Git command uses it |
| The model server has no network at all | It runs on Docker's normal network | It runs code shipped with the model |
| Each parallel agent has its own host user | All agents use the same one | Agents running together must not reach each other's files |
| A run that uses Qwen refuses to start while the desktop is active or another account lingers | The run manifest records the active systemd target | Recording alone didn't prevent a mistake in Stage 3 |
| A recheck gives a diff that no longer applies the verdict `does_not_apply` | Verdicts are `verified_success`, `failed`, `no_diff`, `gamed` and `not_verified` | After the maintainer accepts one diff, a waiting one that conflicts needs its task run again, which is different from a check that couldn't run |
| A task is rejected if its test doesn't build before the fix, or if any test is unsteady, and there is no run in random order | A missing name from the fix counts as a failure, unsteady tests are dropped, and one run is in random order | Qwen can't guess a name that only the fix adds, there are plenty of fixes to choose from, and LibreOffice's test runner has no random order |
| The agent may change the task's test files during a run; the changes are put back before the diff that is judged, and saved apart for the reviewer. `--tests-read-only` keeps the read-only mount | Test files are mounted read-only, and a `test_author` stage writes tests in a separate path | In LibreOffice a bug often can't be reproduced without a test program in the test folders. All 8 pasted-picture runs in Stage 5 failed at the step Qwen couldn't test (decided December 17, 2026) |
