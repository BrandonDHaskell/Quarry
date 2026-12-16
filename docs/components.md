# Quarry's parts

Quarry is divided into named parts. Each has one job, lives in its own crate under `crates/`, and may use only the parts listed for it, which Cargo enforces. Inside a part, files and commands keep plain names.

| Part | Job | Commands |
|---|---|---|
| [`bedrock`](../scripts/bedrock/README.md) | Host setup and its checks: accounts, egress firewall, slot quotas, services, releases. Scripts only, run by the maintainer | |
| [`pit`](../crates/pit/README.md) | The locked-down container: limits, slots, snapshots, running commands, isolation checks | `quarry sandbox` |
| [`model`](../crates/model/README.md) | Talking to the model server: streaming client, replays, the limits on one conversation | `quarry chat` |
| [`task`](../crates/task/README.md) | The task definition: `task.json`, its source, hidden test, limits, protected paths | |
| [`assay`](../crates/assay/README.md) | Judging a diff: the final check, test results, the cheating scan | |
| [`mason`](../crates/mason/README.md) | The agent: its loop, tools, edits, stuck detection and prompts | `quarry agent` |
| [`foreman`](../crates/foreman/README.md) | Running work: one task, a recheck, the queue, admitting tasks, the session check, status and results | `quarry task`, `quarry queue` |
| [`ledger`](../crates/ledger/README.md) | The record: event log, export, the build's commit and release, safe display of untrusted text | |

[`quarry`](../crates/quarry/README.md) is the binary; it only reads the command line. [`testkit`](../crates/testkit/README.md) holds helpers for tests. `survey`, the Stage 6 benchmark, joins when that stage starts.

## The agent's tools

Each tool has one of three purposes, which decides where a new one belongs:

| Purpose | Tools now | Part |
|---|---|---|
| **Find:** help the agent understand the code | `view_file`, `search`, `symbol` (clangd) | `mason` |
| **Do:** let it change and try things | `edit_file`, `shell`, `build`, `run_tests` | `mason` |
| **Judge:** decide whether the work is good | the final check, the cheating scan, the scope check | `assay` |

A tool that finds or does can be wrong, or be left out, without changing a verdict. A check the agent may run while it works, such as a linter, needs its own copy in `assay` to count towards one.

A new tool should first be measured, then be optional for each task, then be compared with and without (`scripts/foreman/stage-compare.sh`). `symbol` is the first to go through this. It uses the language server protocol, which servers for other languages speak too.

## Who may use whom

Each part uses only parts in the layers below it:

```
5  foreman
4  mason
3  assay
2  task
1  pit    model
0  ledger
```

| Part | May use |
|---|---|
| `ledger` | nothing in Quarry |
| `pit` | `ledger` |
| `model` | `ledger` |
| `task` | `model`, for the conversation limits |
| `assay` | `pit`, `task`, `ledger` |
| `mason` | `model`, `pit`, `task`, `assay`, `ledger` |
| `foreman` | all of the above |

Two rules matter most:
- **`pit` depends on nothing but `ledger`,** so no change to the agent or the runner can weaken the sandbox by accident.
- **`assay` never uses `mason` or `foreman`.** The judge shares no code with the agent it judges. `mason` may call `assay`'s cheating scan during a run; its flags are logged, never shown to the model.

## One run, part by part

What `quarry task run` does, and which part does each step:

1. **foreman** reads the command line and the task (**task**), creates the run's log (**ledger**), and checks the host: no desktop, no other account lingering.
2. **pit** starts a container for the slot, over a read-only snapshot of the task's source.
3. **mason** runs the agent loop: it asks **model** for a reply, runs each tool call inside the container, and stops on `finish`, a limit, being stuck or a stop request.
4. **pit** saves the diff and removes the container.
5. **assay** scans the diff for cheating, then checks it in a fresh container with the hidden test added: build from scratch, run every test, rerun a failure twice.
6. **foreman** writes the report, and **ledger** exports the log, diff and report for the maintainer.

The queue (`quarry queue run`) repeats this for each task, up to four at once, each in its own slot and its own process. Rechecks (`quarry task recheck`) run steps 1 and 5 only.

Before any of this, `quarry task admit` makes a task from one of the project's past fixes. It runs the project's own code in `pit`'s container, and `assay` judges whether the task is fair. `quarry task index` may then give it the `symbol` tool: **mason**'s clangd client reads one module in **pit**'s container, and the index goes in the task's folder.

## Scripts

| Folder | Part | Run by |
|---|---|---|
| `scripts/bedrock/` | Host setup, `stage-release.sh`, `verify.sh` (the checklist) | The maintainer; `verify.sh` runs as `quarry` through `quarry-verify` |
| `scripts/pit/` | Snapshots, image loading, the Podman pause process | `quarry`, from the release folder |
| `scripts/foreman/` | Running tasks and the queue, the lock, cleanup; staging tasks and rechecks | `quarry` from the release folder; the `stage-` and `queue-stop` scripts by the maintainer |
| `scripts/serve-qwen.sh` | Starting and stopping the model server | The maintainer |

`stage-release.sh` copies the binary and the service scripts into one flat folder, `/home/quarry-intake/release`, where they find each other.
