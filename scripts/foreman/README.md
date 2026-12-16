# scripts/foreman

Scripts of [`foreman`](../../crates/foreman/README.md), which runs work. The setup and the service steps are in [`scripts/bedrock/README.md`](../bedrock/README.md).

| Script | Run by | Does |
|---|---|---|
| `run-task.sh` | `quarry-task@` | Prepares one task and runs it, or rechecks its waiting diffs |
| `run-queue.sh` | `quarry-queue@` | Runs the queue |
| `prepare-task.sh` | the two above | Refreshes the mirror, makes the snapshot and slot copy, loads the images |
| `lock.sh` | every service | The one lock that keeps Quarry's services from running together |
| `after-run.sh` | every service, on stop | Removes ended runs' containers and the Podman pause process |
| `stage-prepared.sh` | the maintainer | Packs a source folder with its finished build into the intake folder |
| `stage-task.sh` | the maintainer | Stages a task folder for the task service or the queue |
| `stage-compare.sh` | the maintainer | Stages runs of some tasks with and without the `symbol` tool, in a balanced order |
| `compare.py` | the maintainer | Says what the tool changed, from those runs' reports and logs. With `--earlier`, compares a new release's runs with an earlier comparison's. `compare_test.py` tests it |
| `stage-recheck.sh` | the maintainer | Stages waiting diffs to recheck against a new commit |
| `queue-stop.sh` | the maintainer | Asks one agent, or every agent, to stop and report |
| `watch.sh` | the maintainer | Opens `tmux` with the queue, the model server, the hardware, the services' log and a free shell, and a second window with each agent's latest steps. It only reads; `watch.sh stop` closes it, and runs carry on |
