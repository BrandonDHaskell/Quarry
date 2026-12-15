# task: the task definition

What a task is: `task.json`, checked when it loads, and the hidden test files it names. The agent sees only `Task::prompt`; the hidden parts go only to the final check.

- `Task::load` refuses anything missing, unsafe or malformed: paths that climb out or are hidden, unplain test names, a hidden test with a visible test's name, oversized hidden files.
- `build_system` is `cmake` (the default, with `test_dir`) or `gbuild` (with `test_programs`, and tests named `Class::method`). `build_output` lists what the build writes, to leave out of the diff. `sandbox` can set `memory_gb`, `cpus` and `build_minutes`, up to 32, 16 and 240.
- `Task::draft` checks a task without its tests, which `quarry task admit` adds.
- `refuse_quarry` refuses Quarry itself as a task's source.

**Uses:** `model`, for the conversation limits a task may override.

**Tests:** `cargo test -p task`.
