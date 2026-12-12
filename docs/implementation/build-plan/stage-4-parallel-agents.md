# Stage 4: Parallel agents

**Goal:** run two, then four, agents at once without letting them affect each other.

**Status:** Not started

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

**Separate users:** agents in slots 1 to 4 run as container users 10001 to 10004, which become different users on the host. Each needs its own copy of the source, because an agent can't change files that belong to another user. On btrfs, a copy shares the original's disk space.

## Starting limits

Stage 2 and 3 limits apply to each agent, with these changes:

| Limit | Value |
|---|---|
| Agents at once | 2, then 4 |
| Time per run | 2 hours, because agents sharing Qwen are slower |
| Free memory needed to start another agent | That agent's limit, plus 8 GB to spare, plus whatever running agents may still use |

## Work items

**1. Separate the agents**
- [ ] Give each slot its own user, source copies and writable space.
- [ ] Check at startup that no two slots share a user or folder.
- [ ] Give each run a unique ID for its container, log and results.
- [ ] Run each agent in its own harness process, so one crash doesn't stop the rest.

**2. Queue**
- [ ] Run the tasks in the intake folder in a predictable order, with a setting for how many run at once.
- [ ] Save the queue's state, so a restart doesn't repeat finished tasks or lose unfinished ones. An interrupted task starts over.
- [ ] Start another agent only when there's enough free memory.
- [ ] If the model server stops working, stop the queue instead of failing every task.
- [ ] If two tasks in a row end in `harness_error`, stop the queue.
- [ ] Give the maintainer commands to see progress, stop one agent or stop everything. Stopping leaves no containers behind.

**3. Share Qwen**
- [ ] Add a parallel mode to the model server: four requests at once, 256K context, and the same memory chat mode uses now. That holds about four full conversations.
- [ ] Make sure waiting for other agents isn't mistaken for a silent server.
- [ ] Record how long each request waited.
- [ ] Refuse to start a benchmark trial while other agents are running.

**4. Several attempts at one task**
- [ ] Give each attempt a different random seed, and no access to the others' work.
- [ ] List the attempts that passed the final check without cheating flags, smallest diff first. The maintainer chooses.

**5. Merging**
- [ ] After the maintainer accepts a diff, recheck each waiting one in the sandbox against the updated source.
- [ ] If a diff no longer applies or passes, report it so the task can be run again. Don't fix it automatically.

**6. Tests**
- [ ] Use scripted replies to test isolation, crashes, limits, stopping, restarting and the queue before using Qwen.

## Host setup

Claude prepares commands, with a check and an undo for each. The maintainer reviews and runs them.

- [ ] Add writable space for four slots. Stage 2 makes enough for one.
- [ ] Create each slot's source copy.
- [ ] Install the new version of the service and the model server's parallel mode.
- [ ] Rerun the runbook's checklist, since the accounts and service have changed.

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
