# assay: judging a diff

Whether a diff is a fix. Nothing here depends on the agent that wrote it.

- `verify.rs`: the final check. A fresh container over the same source, the diff applied without protected paths, the hidden test added, a build from scratch and every test. A test that fails while running gets two reruns, and both must pass. Gives the verdict (`verified_success`, `failed`, `does_not_apply`, and others) and logs the failing tests' own output.
- `results.rs`: reading compiler messages, CTest's results and each test's output.
- `gaming.rs`: the cheating scan, a few text rules for weakened, skipped or test-detecting code. Its flags are logged and never shown to the model.
- `measure.rs`: measuring a diff.
- `claims.rs`: the agent's claim (finishing) against the verdict, and whether its own tests passed after its last edit.
- `answer_key.rs`: an answer key, the verdict each known diff must get, which `quarry task recheck --expect` grades against.

Coming next: extra tests of behaviour beyond the task's own, and a line on what a diff changed beyond the bug.

**Uses:** `pit`, `task`, `ledger`.

**Tests:** `cargo test -p assay`. The whole-run tests in `foreman` exercise the final check in real containers.
