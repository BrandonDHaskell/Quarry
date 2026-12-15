# assay: judging a diff

Whether a diff is a fix. Nothing here depends on the agent that wrote it.

- `verify.rs`: the final check. A fresh container over the same source, the diff applied without protected paths, the hidden test added, a build (from scratch with CMake, from the source's finished build with gbuild) and every test. A test that fails while running gets two reruns, and both must pass. Gives the verdict (`verified_success`, `failed`, `does_not_apply`, and others) and logs the failing tests' own output.
- `testing.rs`: which commands run a task's tests and how to read their results, for CMake with CTest and for LibreOffice's gbuild with CppUnit. The agent's `run_tests` and the final check both use it.
- `results.rs`: reading compiler messages, CTest's results and each test's output.
- `gaming.rs`: the cheating scan, a few text rules for weakened, skipped or test-detecting code. Its flags are logged and never shown to the model.
- `measure.rs`: measuring a diff.
- `claims.rs`: the agent's claim (finishing) against the verdict, and whether its own tests passed after its last edit.
- `admission.rs`: whether a past fix makes a fair task, judged from repeated test runs, and which tests to hide.
- `answer_key.rs`: an answer key, the verdict each known diff must get, which `quarry task recheck --expect` grades against.

Behaviour tests (`assay` in `task.json`) run in `verify.rs` after the verdict: added, built and run once, recorded as `assay_tests`, never changing the verdict.

- `scope.rs`: what a diff touched (files, functions, new functions, flags), and what of it lies beyond the task's `scope`.
- `measure.rs` also gives the diff's SHA-256, which the reports record.

**Uses:** `pit`, `task`, `ledger`.

**Tests:** `cargo test -p assay`. The whole-run tests in `foreman` exercise the final check in real containers.
