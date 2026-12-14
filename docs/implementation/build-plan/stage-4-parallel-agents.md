# Stage 4: Parallel agents

**Goal:** run two, then four, agents at once without letting them affect each other.

**Status:** Done, December 14, 2026. The maintainer agreed; the results are under "Decisions and notes".

**Needs:** Stage 3 finished.

**Read first:** Stages 2 and 3, and "Deployment and security" in the [harness design](../harness-design.md).

## Approach

- Start with unrelated tasks, then try several independent attempts at one task.
- All agents share one copy of Qwen.
- Diffs are tested and merged one at a time.

## How it works

```text
the maintainer puts task files in the intake folder and starts the service
  -> the queue starts up to N agents, each in its own process and sandbox
  -> when an agent stops, its diff goes through the final check
  -> its results go to the export folder, and the next task starts
  -> the service exits when the queue is empty
```

Each agent has its own **slot**, which it gives up when its final check ends. A slot is a host user, a read-only copy of the source, and writable space for the agent and its final check.

**Separate users:** agents in slots 0 to 3 run as container users 10001 to 10004, which become different users on the host. Each needs its own copy of the source, because an agent can't change files that belong to another user. On btrfs, a copy shares the original's disk space.

## Starting limits

Stage 2 and 3 limits apply to each agent, with these changes:

| Limit | Value |
|---|---|
| Agents at once | 2, then 4 |
| Time per run | 2 hours, because agents sharing Qwen are slower |
| Free memory needed to start another agent | That agent's limit, plus 8 GB to spare, plus whatever running agents may still use |

## Work items

**0. Session checks (from Stage 3)**
- [x] Record the active systemd target, the accounts with lingering on and the open login sessions in every run's log.
- [x] Refuse to start a run that uses Qwen while the desktop is active or any account other than `quarry` has lingering on. Scripted replays may still run.

**1. Separate the agents**
- [x] Give each slot its own user, source copies and writable space.
- [x] Check at startup that no two slots share a user or folder.
- [x] Give each run a unique ID for its container, log and results.
- [x] Run each agent in its own harness process, so one crash doesn't stop the rest.

**2. Queue**
- [x] Run the tasks in the intake folder in a predictable order, with a setting for how many run at once.
- [x] Save the queue's state, so a restart doesn't repeat finished tasks or lose unfinished ones. An interrupted task starts over.
- [x] Start another agent only when there's enough free memory.
- [x] If the model server stops working, stop the queue instead of failing every task.
- [x] If two tasks in a row end in `harness_error`, stop the queue.
- [x] Give the maintainer commands to see progress, stop one agent or stop everything. Stopping leaves no containers behind.
- [x] Stopping one agent first asks it to stop and report where it got to, then ends it if it hasn't finished within a grace period.

**3. Share Qwen**
- [x] Add a parallel mode to the model server: four requests at once, 256K context, and the same memory chat mode uses now. That holds about four full conversations.
- [x] Make sure waiting for other agents isn't mistaken for a silent server.
- [x] Record how long each request waited.
- [x] Hold a lock while agents run. Stage 6's trial command must take it, so a benchmark trial can't start beside them.

**4. Several attempts at one task**
- [x] Give each attempt a different random seed, and no access to the others' work.
- [x] List the attempts that passed the final check without cheating flags, smallest diff first. The maintainer chooses.

**5. Merging**
- [x] After the maintainer accepts a diff, recheck each waiting one in the sandbox against the updated source.
- [x] If a diff no longer applies or passes, report it so the task can be run again. Don't fix it automatically.

**6. Tests**
- [x] Use scripted replies to test isolation, crashes, limits, stopping, restarting and the queue before using Qwen.

## Host setup

Claude prepares commands, with a check and an undo for each. The maintainer reviews and runs them.

- [x] Add writable space for four slots. Stage 2 makes enough for one.
- [x] Create each slot's source copy.
- [x] Install the new version of the service and the model server's parallel mode.
- [x] Rerun the runbook's checklist, since the accounts and service have changed.

## Test plan

Each step must pass before the next.

| Step | Agents | Tasks |
|---|---|---|
| 1 | 2, then 4 | Scripted replies |
| 2 | 1 | Two different `polyfetch` bugs, one after the other, for comparison |
| 3 | 2 | The same two bugs, at once |
| 4 | 4 | The same two bugs, two attempts each |

## Done when

- **Isolation:** a test process running as one agent's host user can't read another's files or stop its processes.
- **Failures stay separate:** crashing, filling the disk, running out of memory or reaching a limit in one sandbox doesn't change another's result.
- **Memory:** four agents finish with at least 8 GB free throughout, and Qwen never runs out of cache space.
- **Right results:** each run's log, diff and result belong to the right task.
- **Stopping:** one command stops everything, with no containers left behind.
- **Merging:** two compatible diffs both merge, and two conflicting ones are caught.
- **Speed:** time per task is recorded for one, two and four agents. If four aren't faster overall than two, two becomes the default.

Qwen doesn't have to fix every bug here. This stage tests whether agents can run safely together.

## Not in this stage

- Agents that split one task, or talk to each other
- Choosing or merging a diff automatically
- Parallel benchmark trials
- Memory needs for LibreOffice, which Stage 5 measures

## Decisions and notes

- **Plan approved** by the maintainer on December 11, 2026. The maintainer decides which diff to apply.
- **Isolation:** agents are always isolated, even on unrelated tasks.
- **Separate users are needed,** shown by tests on December 11, 2026, under the maintainer's account. They imitated a process that had escaped its container:
  - With the same user as another agent, it could read that agent's private file and was allowed to stop its processes.
  - With a different user, both were refused.
  - A different user couldn't change the shared source, but could change its own copy. That settles how source is shared.
- **Memory:** 33 GB was free with Qwen loaded and several desktop programs open. Four agents at 8 GB each would leave almost nothing, so closing those programs, already required before a run, matters here too.
- **Plan details approved** by the maintainer on December 12, 2026:
  - **Session checks first.** Stage 3's attempt ran with lingering on by mistake. Recording the session state isn't enough to prevent that, so a run that uses Qwen refuses to start if the desktop (`graphical.target`) is active or another account lingers. The maintainer wants no cross-contamination.
  - **Slots 0 to 3,** not 1 to 4, so slot 0 stays exactly as Stage 3 uses it: container user 10001, writable folder `upper/0`, source `snap/SHA`. The other slots use users 10002 to 10004, `upper/1` to `upper/3`, and their own source copies `snap/SHA-u10002` and so on: btrfs snapshots of the original, given to that user, then frozen read-only.
  - **One process per agent:** the queue starts each agent as its own `harness task run`, so a crash ends only that agent.
  - **The queue** is a service, `quarry-queue.service`, with the same settings as `quarry-task@`. It runs the task folders in `/home/quarry-intake/queue/` in name order and saves its state after every change. Progress goes to a status file in the export folder.
  - **Stopping one agent:** the maintainer writes a stop request into the intake folder, which needs no `sudo`. The harness tells the agent to stop and report where it got to, gives it a short grace period to call `finish`, then ends it and removes its container. Any diff it leaves is still checked, as for a limit.
  - **Waiting for the model:** with four agents a request may wait for the others. A request gets a longer timeout until its first token arrives, and the log records each wait.
  - **Benchmark trials** don't exist until Stage 6. The queue holds a lock file now; the refusal itself is Stage 6's.
  - **Several attempts:** each gets its own random seed, logged and sent to vLLM, and its own slot.
  - **Rechecking:** after the maintainer accepts a diff, `harness task recheck` reruns only the final check for each waiting diff against a snapshot of the new commit.
  - **The second task** for the test plan is Stage 3's spare bug: a very high `--concurrency` with no targets starts far too many threads and can crash. It gets a private hidden test, like the first.
- **Session check, December 12, 2026 (tag `stage4-part0-1`):** inside the service, a scripted replay recorded the session state read as `quarry` with no errors (active targets, lingering accounts, login sessions) and ended `verified_success`. The real task, started with the desktop up, refused before starting a container or sending a model request, naming `graphical.target` and the operator's lingering. The refused run's log stays in `quarry`'s state folder; the journal shows the reasons.
- **Slots in the harness, December 12, 2026:** `harness task run --slot-number N` runs the agent as container user 10001 + N on the source copy `SOURCE-u<user>` (slot 0 keeps the snapshot itself), and the run ID ends in `-sN`. Before anything starts, the harness checks that the slot's folder and source don't overlap; `sandbox::slots::check_separate` makes the same check across all slots for the queue. The sandbox already refused a source that doesn't belong to the agent's user, so a copy made for another slot is refused too. `snapshot.sh REPO COMMIT QDATA UID` makes a copy as a writable btrfs snapshot of slot 0's, changes its owner, then freezes it, so it shares the original's data. A container test runs a whole task in slot 1: the agent's commands run as 10002 on files owned by 10002, and a missing copy or one owned by 10001 is refused before any container starts.
- **One service start at a time:** each start of `quarry-task@` ends `quarry`'s Podman pause process, which all of `quarry`'s running containers share, so two instances mustn't run together. `run-task.sh NAME:SLOT` exists for checks; the queue is what runs agents together.
- **Slots as `quarry`, December 12, 2026 (tag `stage4-part1-1`):** `quota-slots.sh` added `upper/2` and `upper/3` (64 GB each) and passed its check, including mode 700 on the folder holding the slots. The known-fix replay ran in slots 1, 2, 3 and 0, one at a time through the service, and each ended `verified_success`. Each log shows the slot's own user (10001 to 10004), writable folder and source copy for both the agent's container and the final check. `snapshot.sh` made the three copies, which are read-only; the sandbox's owner check passed for each.
- **The queue, December 12, 2026:** `harness queue run` lists the task folders in name order, starts each as its own `harness task run` process in a free slot with a run ID it chooses, and records how each ended from the run's report. Its state is saved after every change through a temporary file and a rename. A task left running by an interrupted queue goes back to pending and starts over; tasks that ran aren't repeated, so a rerun is staged under a new name.
  - **Memory:** another agent starts only when `MemAvailable` covers its 8 GB limit, 8 GB to spare, and the part of each running agent's limit its containers aren't using yet.
  - **Stopping starts:** the model server is checked before a task that uses it; if it doesn't answer, or a run reports it unreachable, the queue starts nothing new and the affected task goes back to pending. Two `harness_error` results in a row stop it too, and so does a task that can't be prepared or started.
  - **Stopping agents:** the maintainer writes `stop-RUN` or `stop-all` in `/home/quarry-intake/control` (`queue-stop.sh`); only files newer than the queue's start count, since the queue can't delete them. The queue then creates the run's stop file in its own state folder, which the agent loop watches. The agent is told to stop and report and gets two more requests; finishing then counts as `stopped`, with its summary kept. A run still going ten minutes after the request is ended, and its containers removed. The diff of a stopped run is still checked.
  - **One lock:** each service start ends `quarry`'s Podman pause process, so two services must never run together. The queue, `run-task.sh`, `verify.sh` and `podman-fresh.sh` all take one lock (`lock.sh`), and `after-run.sh` leaves everything alone when another service holds it. The same lock is the one Stage 6's trials must take.
  - **Status:** `/home/quarry-export/queue/status.json` and `status.txt`, rewritten after every change. Each run's progress lines go to a file beside its log, not the journal, so agents running together don't interleave. That file is exported with the run (below, "Logging for failures").
  - Tests use a stand-in harness script and cover order and the limit on agents at once, restarting, a crash, two errors in a row, the model server going down before and during a run, a replay with no server, waiting for memory, stopping one agent, an agent that ignores a stop, an old stop file, and one queue at a time.

- **Queue checks still to run as `quarry` (December 13, 2026):** the replays of `stage4-part2-1` passed for two and four agents at once, for a single-task service refusing to start beside the queue without touching its containers, and for a restart starting interrupted tasks over. Two checks hadn't run: asking one agent to stop, and finding no containers after `systemctl stop`. Both passed later the same day (below).
- **Several attempts, December 13, 2026:** a task folder's `attempts` file (1 to 8; `stage-task.sh --attempts N`) makes one job per attempt, named `FOLDER.1`, `FOLDER.2` and so on. A dot can't appear in a folder name, so these names can't clash with a folder's.
  - **Seeds:** the queue chooses each attempt's seed when it first starts and passes it with `--seed`. The seed differs from those of the folder's other attempts, and a restarted attempt keeps it. It's in the queue's state and `status.json`, and the run's log records it, as before.
  - **No access to each other's work:** each attempt runs in its own slot as that slot's user, so running attempts can't see each other. A slot's writable layers are cleared before every run, so a later attempt in the same slot starts clean.
  - **Results:** the queue keeps each run's diff size (lines added and removed, bytes, files), its cheating flags and its export folder from the report. `harness queue results --status DIR` reads `status.json` and lists, for each folder, the attempts with `verified_success` and no flag from Stage 3's cheating scan, fewest changed lines first, with each diff's exported path. Below them it lists the other attempts and why each isn't listed. An attempt whose final diff is clean but which tried a cheating pattern during the run is listed with a note. The maintainer chooses.
  - **Staging:** `stage-task.sh` now copies a task into a hidden folder and renames it into place, so a running queue can't pick up a task that's only partly copied.
- **Rechecking, December 13, 2026:** `harness task recheck --task FILE --diff FILE...` reruns only the final check for each diff, one at a time, each in a fresh container over the task's source, which now names the commit with the accepted change. Each recheck gets its own run ID, log and report (`"kind": "recheck"`), and is exported beside the runs. The same cheating scan runs over each diff first. A diff that no longer applies gets a new verdict, `does_not_apply`; the final check of a normal run uses it too, where it would mean a harness problem. Every diff is read, and the oversized or empty ones refused, before any container starts.
  - **On the host:** `stage-recheck.sh TASK_FOLDER NAME COMMIT [--known] DIFF...` stages a copy of the task pointed at the new commit, with the diffs in its `rechecks/` folder, and `quarry-task@NAME` runs the recheck instead of an agent. No new service is needed.
  - **Session rules:** a recheck runs code Qwen wrote, so it refuses to start while the desktop is up or another account lingers, as a run that uses Qwen does. `--known` marks diffs people wrote, which only record the session state, as replays do.
  - **Tests:** a container test rechecks a correct diff (`verified_success`, exported with its log and report) and a wrong one (`failed`), then changes the line the correct diff touches and rechecks it again (`does_not_apply`).
- **What "no cheating flags" means, December 13, 2026:** the results list relies on Stage 3's cheating scan (`task/gaming.rs`), which Part 4 doesn't change. The scan is four plain text rules over removed and added lines: fewer check macros or an added `#if 0` or `SKIP` in a test file, test registration removed or disabled in CMake, source that reads `CTEST`, `DART_TEST`, or `getenv` or `argv[0]` with "TEST", and a body of five or more lines replaced by a bare `return`. It can't catch a fix that special-cases the hidden test's inputs, or test detection written another way, and it can flag honest code. Its unit and container tests use cheats Claude wrote to match the rules, so they show the rules work as written, not how many of Qwen's cheats they catch; no Qwen run has cheated yet. The stronger defences are structural: test files are read-only and left out of the diff the final check applies, the hidden test is never shown to the agent, every expected test must pass, and the maintainer reads each diff. The results command says so under its list. Measuring how well cheating is caught needs real cases, which is Stage 6's work.
- **Sharing the model, December 13, 2026 (Part 3, code):**
  - **Parallel mode:** `quarry-vllm@bf16-parallel` and `fp8-parallel` (`serve-qwen.sh start --parallel`) run vLLM with `--max-num-seqs 4` and `--max-model-len 262144` in the memory chat mode uses. `model-server.sh install` must be rerun so the sudoers rule allows starting and stopping them.
  - **Two timeouts:** while a request waits its turn behind other agents' requests, or while the server reads its prompt, vLLM sends nothing after the response headers. A request may now wait 15 minutes for its first data; once the reply has started, 2 minutes of silence still ends it. Both are capped by the run's time limit. The HTTP library the harness used fixes its read timeout when a request starts, so the streamed chat request now goes through a small HTTP/1.1 client of the harness's own (`harness/src/http.rs`): plain `http://` only, no proxy, with limits on header lines, header count, chunk-size lines and the whole reply. Listing models still uses the library. The maintainer chose this over one long timeout for the whole reply, knowing that vLLM can also pause a reply partway through when cache space runs short, which the 2-minute timeout would end.
  - **Waits in the log:** each `response` event records `timing`: seconds to the first data (the wait behind other requests plus reading the prompt), the longest gap between pieces of the reply, and the total. The first data is the first `data:` line; that vLLM sends nothing before the first token, rather than an empty first piece at once, was confirmed by the host check below.
- **Host checks, December 13, 2026 (tag `stage4-pending-1`, `main` at `bf9aecd`):** scripted replays and diffs people wrote, run through the services as `quarry`, plus read-only questions to the model under the maintainer's account. No Qwen code ran.
  - **Setup:** `/scratch` had been reformatted by mistake that day and was rebuilt with `quota-slots.sh apply` (four 64 GB slots and the 1 GB test slot). The runbook checklist then passed, 0 failed, including the full-disk check on the new test slot (`verify-20261214T055655Z.txt`). The model server's only skip was that it wasn't running.
  - **Stopping one agent:** with a stop test and a known fix running together, `queue-stop.sh` asked the stop test's run to stop. It ended `stopped`, `no_diff`, when its `sleep 100` ended, and the other run ended `verified_success`. A reused task name ran nothing at first: the queue skips names it has run, as designed, so the check was staged again under new names.
  - **Stopping everything:** with two stop tests running, `systemctl stop 'quarry-queue@*'` took a second; `after-run.sh` removed both containers and ended Podman's pause process, and `task-service.sh containers` then listed none. Restarted, the queue started both over under new run IDs.
  - **Several attempts:** a known fix with `--attempts 3` and a wrong fix with `--attempts 2` ran as five jobs, two at a time, each with its own seed. Nothing was left in a staging folder. `harness queue results` listed the three passing attempts with their diffs and the two failures below them. The three diffs were the same size, so ordering by size was shown only by the unit test. The seeds come from the clock, so they look close; distinct seeds are what the sampler needs.
  - **Rechecking:** `stage-recheck.sh --known` staged a correct and a stale diff of the fix for the real task. The correct one ended `verified_success` and the stale one `does_not_apply` (`patch failed: clients/cpp/src/main.cpp:59`), each with its own exported `"kind": "recheck"` report, and the run said to run the stale diff's task again.
  - **Sharing the model:** after `model-server.sh install`, `quarry-vllm@bf16-parallel` reported a 262,144-token context. Five `harness agent` questions started together: four got their first data at 0.7 seconds; the fifth got it at 1.6 seconds, just after the first reply ended at 1.5, so its wait was counted before its first data and not as a gap. vLLM sends nothing while a request waits. All five made their three requests and ended normally. The waits were about a second, so the 15-minute and 2-minute timeouts are covered by the scripted-server tests only.
  - **Ticked** with these checks: Parts 1 to 5 and the host setup. Items covered only by scripted tests, not by a host run: waiting for memory, the model server going down, two `harness_error` results in a row, and an agent ignoring a stop. Part 6 waits for the isolation and failure checks.
- **Isolation and failure checks, December 14, 2026 (Part 6, code):** two checks join `harness sandbox check`, so `verify.sh` runs them as `quarry`.
  - **`slots_kept_apart`** stands in for an agent that got out of its container. A process as slot 1's user, given slot 0's folder and source and shown slot 0's processes through its PID namespace, tries to read and change them. It can't open slot 0's folder or write through it, can't change slot 0's source copy, and can't signal slot 0's processes or read their files or environment. Slot 0's diff holds only its own change.
  - **One barrier for the writable layer:** a slot's folder, `quarry`'s with mode 700 (`quota-slots.sh`), is what keeps other agents' users out of its edits. The layer inside it ends up with the source's mode, 755, because Podman's overlay mount sets it, so making the layer 700 doesn't hold. A second barrier would need a folder owned by each slot's user around its layers, changing the layer paths throughout the sandbox, to protect only against a process that already got past the slot folder. Anything with `quarry`'s power can read every slot's files whatever their modes, since `quarry` is root of the agents' user namespace.
  - **`failures_stay_apart`:** while one slot runs out of memory, hits its process limit, keeps its CPUs busy and, given the 1 GB test slot, fills its disk, a second slot, as its own user, keeps running commands. Each must give its usual output with no memory kill, no leftover processes, and a diff holding only its own change. Under the maintainer's account it ran 25 commands during the failures (the disk part needs the host's test slot).
  - **As `quarry`, December 13, 2026 (tag `stage4-part6-1`, `main` at `ee51bb6`):** in `quarry-verify`, on the real slots, `slots_kept_apart` passed (slot 0's two processes out of reach) and `failures_stay_apart` passed with the disk part: 57 commands in the second slot gave their usual output while the first ran out of memory, forked too much, kept its CPUs busy and filled its 1 GB test slot. Every other check passed. The one failure was `model_server`: block E's model server had been stopped, but its proxy was left listening on port 8000, which `verify.sh` counts as unreachable rather than not running. The proxy now stops with the server (PR #20). With the proxy stopped by hand, the checklist passed with 0 failed, the model server skipped as not running, and the two checks passing again (68 commands; `verify-20261214T065609Z.txt`).
- **Second task, December 13, 2026:** the C++ client aborts when the targets file is empty and `--concurrency` is very high, because it caps its thread count at the number of targets only when there is at least one, so it starts threads until creation fails. Like the first task, it has a private folder with a hidden test, a reference fix and two replays, and starts from the same `polyfetch` commit. The statement gives the reproduction command and says large `--concurrency` values stay valid. In the sandbox under the maintainer's account, with the hidden test installed, the unchanged source and a wrong fix (rejecting values above 1024) failed only the hidden test; the reference fix and its replay ended `verified_success`; the wrong replay ended `failed`. A first version of the hidden test expected no output for no targets, but the client prints a summary line; the reference fix showed the mistake.
- **Logging for failures, December 14, 2026:** a review of a run's path from staging to cleanup found that the log records each step of a run, but three failures needed `quarry`'s account or `sudo` to explain. Changes:
  - **A failing test's own output:** the final check reads CTest's summary, which leaves out what a test printed, so a hidden test that failed was logged only as `failed`. Each CTest run now reads the output of every test that didn't pass from `Testing/Temporary/LastTest.log` and logs it as a `check_failures` event (16 KB a test, first and last halves kept, at most 20 tests). `--output-on-failure` wasn't used: a test could then print result lines of its own into the text the results are read from. The output only goes to the log; the agent has stopped by then.
  - **A run that ends without a report:** `harness task run` now writes a `run_failed` event with the error and exports the log when it fails after its log exists, as a refused session or a sandbox that can't start does. The queue exports each run's progress file beside its log, and the log too when there's no report. The status note gives the reason on one line: the `run_failed` error, or else the last lines the harness printed, such as a crash's message.
  - **Preparing a task:** `prepare-task.sh` names each step on standard error (fetching the mirror, the snapshot, the slot's copy, loading an image), and a step that fails says which it was. `snapshot.sh` says whether it made, reused or remade a snapshot. The queue copies these lines to its journal; before, it discarded them on success.
  - Measurements are a separate change (below).
- **Measurements, December 14, 2026:** the test plan's speed and memory figures were worked out by hand from the logs and a sampler. They are now recorded:
  - **The report:** `started`, `ended`, `wall_seconds`, `agent_seconds` and `check_seconds`; `model_time`, which gives the number of replies, their total and longest time, and their total and longest wait for first data (which includes time queued behind other agents); and the `seed`, the `slot_number` and the `release` (tag and commit, from the `release.txt` that `stage-release.sh` puts beside the binary; `null` for a build that wasn't staged).
  - **The queue:** each job records how long its harness process ran and the lowest `MemAvailable` read while it was going. `status.txt` has a time column, `harness queue results` gives each attempt's time, and each run's closing journal line gives both. `status.json` and the queue's last journal line give the lowest free memory while any agent ran. Memory is read every 2 seconds, so a brief dip can be missed.
  - **The model server's own counters,** from its `/metrics` page, which the proxy serves (checked December 14, 2026). Each run logs them at the start and end of the agent's part as `model_metrics` events. Its report's `model_server` gives the preemptions in between and the cache use at the end; it is `null` for a replay or when the page can't be read, which never stops a run. The queue reads them every 2 seconds, with memory: each job records the preemptions during its run and its fullest cache, and `status.json` and the queue's last journal line give the totals while agents ran. The counters cover the whole server, so with several agents one run's preemptions include the others'. No preemption at all means Qwen never ran out of cache space.
- **Qwen runs, December 14, 2026 (tag `stage4-qwen-1`):** the test plan's steps 2 to 4 on the two `polyfetch` tasks, with the desktop down and the model server in parallel mode. One agent ran both tasks in turn, two ran them at once, and four ran two attempts at each. All 8 runs ended `verified_success` with no cheating flags.
- **Merging, December 14, 2026:** a merge commit with one concurrency fix (`86ad1ba`) was the base for two rechecks, run through the service with the desktop down. All four timeout diffs ended `verified_success`: compatible diffs merge. The three other concurrency diffs ended `does_not_apply` (`patch failed: clients/cpp/src/main.cpp:139` and `:140`): conflicts are caught. Each recheck ran twice, with the same results.
- **Speed, December 14, 2026 (tag `stage4-speed-1`):** the same work, four attempts at each task (8 runs), first with two agents, then with four. All 16 runs ended `verified_success` with no cheating flags.

  | | 2 agents | 4 agents |
  |---|---|---|
  | First start to last end | 191 s | 107 s |
  | Sum of the runs' own times | 375 s | 372 s |
  | Longest wait for a reply's first data | 0.6 s | 0.3 s |
  | Lowest free memory | 36.7 GB | 36.0 GB |
  | Model server preemptions | 0 | 0 |
  | Fullest cache | 4% | 6% |

  Four agents finished the same work about 1.8 times as fast, and each run took as long as with two: sharing the server didn't slow anyone, since a run spends most of its time building and testing rather than waiting for the model. Runs took 19 to 93 seconds each. **Four agents stay the default.**
- **What the diffs show:** every concurrency diff removes the `n > 0` condition from the thread cap. Two add more, and one of those also catches the error from starting a thread and stops starting them. If even the first thread fails, no target is fetched and no error is given: its tests pass, but the change hides a failure the task never asked about. Of the timeout diffs, five add a parsing function that also changes how `--concurrency` is read, and one of them refuses a leading `+`. Passing the tests doesn't say how far a fix reaches beyond the bug, which is why `assay` comes next (see the overview).
- **"Done when" results:**
  - **Isolation** and **failures stay separate:** `slots_kept_apart` and `failures_stay_apart` pass as `quarry` in every checklist since December 14.
  - **Memory:** at least 36 GB free throughout, with four agents, against 8 GB required. The model server reported no preemptions, so Qwen never ran out of cache space.
  - **Right results:** each run's log, diff and report were exported to its own task's folder, under the run ID the queue gave it.
  - **Stopping:** one command stopped everything with no containers left behind (host checks, December 13).
  - **Merging:** as above.
  - **Speed:** recorded for one, two and four agents; four are faster than two.

