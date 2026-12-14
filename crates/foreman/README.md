# foreman: running work

Decides what runs, where and when, and enforces the rules while it runs. It never writes code and never judges a result. No model runs here.

- `run.rs`: one task run. Checks the host, starts the sandbox, hands it to the agent, saves the diff, calls the final check, writes the report and exports it. A run that fails early still logs why and exports its log.
- `recheck.rs`: rechecking waiting diffs against a newer commit, with the final check only.
- `session.rs`: refusing a run that uses Qwen while the desktop is up or another account lingers.
- `queue/`: the queue. Tasks and attempts, a slot and seed each, starting only when memory allows and the model answers, stop requests, halting after errors, free memory and the model server's preemptions while agents run, status files and `quarry queue results`.
- `task_cli.rs`: `quarry task run` and `quarry task recheck`.
- `scripted.rs`: whole runs with scripted replies in real containers.

Scripts: `scripts/foreman/` (the services' run scripts, the lock, cleanup, staging tasks and rechecks).

**Uses:** every other part.

**Tests:** `cargo test -p foreman`. The whole-run tests need `QUARRY_SANDBOX_TESTS=1`. The queue tests use a stand-in shell script for each run.
