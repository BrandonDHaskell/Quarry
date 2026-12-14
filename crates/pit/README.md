# pit: the locked-down container

Where the agent's commands run: a rootless Podman container with no network, a read-only snapshot of the source, a writable layer in the slot's own folder, and limits on time, CPU, memory, processes and disk. The changes come back as a diff. `quarry sandbox` runs one command or the isolation checks.

- `lib.rs`: `Sandbox` (start, run a command, save the diff, remove), `Config` and `Limits`, the container's arguments, cleanup of left containers, finding programs on `PATH`.
- `slots.rs`: slots 0 to 3, each with its own container user (10001 to 10004), writable folder and source copy, and the check that no two overlap.
- `podman.rs`, `exec.rs`, `capture.rs`: calling Podman, running a command in the container, reading its output under a size cap and a time limit.
- `check.rs`: the isolation and failure checks `verify.sh` runs as `quarry`, each trying to break out or interfere and expecting to fail.
- `cli.rs`: `quarry sandbox`.

Scripts: `scripts/pit/` (snapshots, loading the image, the Podman pause process).

**Uses:** `ledger` only, so no change elsewhere can weaken the sandbox by accident.

**Tests:** `cargo test -p pit`. The container tests run only with `QUARRY_SANDBOX_TESTS=1`.
