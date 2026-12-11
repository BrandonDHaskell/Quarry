# Stage 4: Parallel agents

**Goal:** run two, then four, agents at once without letting them affect each other.

**Status:** Not started. Outline only.

## Approach

- Start with unrelated tasks, then try several independent attempts at one task.
- All agents share one copy of Qwen.
- Diffs are tested and merged one at a time.
- Agents splitting one task between them is out of scope.

## Work items

- [ ] Give each agent its own range of host user IDs.
- [ ] Give each agent its own writable layer, event log and limits.
- [ ] Add a task queue with a setting for how many run at once.
- [ ] Allow the model server to handle several requests, with enough cache for each agent.
- [ ] Check free memory before starting another agent.
- [ ] Make stopping the queue stop every agent and clean up.
- [ ] When several agents attempt one task, choose the best diff that passes the final check.
- [ ] Measure speed and memory with one, two and four agents.

## Done when

- A process running as one agent's host user can't read or change another agent's files.
- Crashing, filling the disk or running out of memory in one sandbox doesn't stop another.
- Two agents, then four, complete tasks with memory to spare.
- Each run's log and result match what that agent did.

## Known problem to solve

Today every container would use the same host user. Giving each agent its own means that shared source files, owned by one user, aren't writable through another agent's layer. Options to test are ID-mapped mounts, or a separate snapshot for each agent.

## Details to settle

- Memory per agent. Four at 8 GB each would leave only about 10 GB free with Qwen loaded.
- Whether four agents are faster overall than two.
- How to choose between several passing diffs.

## Decisions and notes

- **Isolation:** agents are always isolated, even on unrelated tasks.
