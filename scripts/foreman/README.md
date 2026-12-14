# scripts/foreman

Scripts of [`foreman`](../../crates/foreman/README.md), which runs work. The setup and the service steps are in [`scripts/bedrock/README.md`](../bedrock/README.md).

| Script | Run by | Does |
|---|---|---|
| `run-task.sh` | `quarry-task@` | Prepares one task and runs it, or rechecks its waiting diffs |
| `run-queue.sh` | `quarry-queue@` | Runs the queue |
| `prepare-task.sh` | the two above | Refreshes the mirror, makes the snapshot and slot copy, loads the image |
| `lock.sh` | every service | The one lock that keeps Quarry's services from running together |
| `after-run.sh` | every service, on stop | Removes ended runs' containers and the Podman pause process |
| `stage-task.sh` | the maintainer | Stages a task folder for the task service or the queue |
| `stage-recheck.sh` | the maintainer | Stages waiting diffs to recheck against a new commit |
| `queue-stop.sh` | the maintainer | Asks one agent, or every agent, to stop and report |
