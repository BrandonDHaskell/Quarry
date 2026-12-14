# Interlude: Quarry's named parts

Between Stage 4 and assay. Approved by the maintainer on December 14, 2026.

**Status:** Done. Merged by PR #25. Release `stage4-parts-1` passed `quarry-verify` with 0 failures, and the queue replays gave their expected verdicts on December 14, 2026.

## Goal

Divide Quarry into named parts a person can read one at a time, and let the compiler keep each part to its own job. Nothing changes in behaviour: log and report fields, file formats, state folders and command verbs stay the same.

## The parts

| Part | What it does |
|---|---|
| `bedrock` | Host setup and its checks: accounts, egress firewall, slot quotas, services, releases |
| `pit` | The locked-down container: limits, slots, snapshots, running commands, isolation checks |
| `model` | Talking to the model server: streaming client, replays, `chat`, the limits on a conversation |
| `task` | The task definition: `task.json`, its source, hidden test, limits, protected paths |
| `assay` | Judging a diff: the final check, test results, the cheating scan |
| `mason` | The agent: its loop, tools, edits, stuck detection and prompts |
| `foreman` | Running work: one task, a recheck, the queue, the session check, status and results |
| `ledger` | The record: event log, export, the build's commit and release, safe display of untrusted text |

`quarry` is the binary, which only reads the command line. `testkit` holds test helpers and is used by tests only. `survey`, the Stage 6 benchmark, joins when that stage starts.

## Rules

- **One crate per part** in a Cargo workspace at the repo root, under `crates/`. Who may use whom:
  - `ledger` uses nothing in Quarry.
  - `pit` and `model` use `ledger`.
  - `task` uses `model`, for the conversation limits.
  - `assay` uses `pit`, `task` and `ledger`.
  - `mason` uses `model`, `pit`, `task`, `assay` and `ledger`.
  - `foreman` uses all of them.
  - Cargo refuses any other dependency, so `pit` can never depend on the agent and `assay` never on `mason` or `foreman`.
- **Plain names inside a part:** files and command verbs keep plain names (`verify.rs`, `queue run`).
- **The binary is `quarry`,** formerly `harness`. Its subcommands are unchanged.
- **Scripts follow the parts:**
  - `scripts/bedrock/` (formerly `scripts/host/`, plus `stage-release.sh` and `verify.sh`).
  - `scripts/pit/`: snapshots, images, the Podman pause process.
  - `scripts/foreman/`: running and staging tasks, the lock, cleanup.
  - The release folder stays flat, so the scripts find each other there as before.

## Differences from the plan discussed

- **The session check and rechecks are in `foreman`,** not `mason` and `assay`. Both start runs. The recheck calls `assay` for the check itself.
- **The conversation limits are in `model`,** not the agent loop, so `task` can use them without depending on the agent.

## Done when

- The workspace builds. `fmt`, `clippy -D warnings` and every test, including the container tests, pass.
- Shellcheck and the link check pass.
- `docs/components.md` describes each part, and each crate has a README.
- After the merge, a staged release passes `quarry-verify` and the queue replays on the host.
