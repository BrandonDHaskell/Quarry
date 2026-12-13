# Quarry Harness Design

Oct 8, 2026 · revised Dec 9, 2026 · @Brandon

## Purpose and scope

The Quarry harness is the private `harness` package that drives a model through C++ tasks from `cppbench` and records everything needed to explain why each trial succeeded or failed. Its research job is to make harness levers measurable, not to rank models.

**In scope:** context assembly, retrieval, tools, sandboxed project state, build and test verification, loop control, an implementation pipeline of agent stages fed by frozen upstream inputs, export gating, and trajectory measurement.

**Out of scope:** model weights and serving. The model is a swappable OpenAI-compatible endpoint served by vLLM. The harness records inference settings as experiment factors but does not own the model.

**Design principles**

- **Tokens are the asset.** Every token generated or consumed costs time and compute, so the harness minimizes both. Efficiency is measured in tokens per verified success, with generated and consumed tokens reported separately, and levers that remove tokens (deterministic checks, targeted retrieval, compact observations) are preferred over levers that add them.
- **Verification is cheaper than generation.** Every lever should exploit cheap checks (compile, targeted tests, diff inspection) before spending more tokens.
- **Every lever is a factor.** Anything that can change an outcome is an immutable, recorded config value so pyDOE3 designs can vary it and the analysis can attribute effects.
- **Every lever is tested, nothing is assumed.** Each level of each lever has automated conformance tests proving it does what the config claims, and a level without a passing conformance result cannot be used in a campaign. Where a level cannot be fully enforced, the conformance test measures the leak and every trial logs it (see Lever conformance).
- **The event log is the source of truth.** Classification, metrics, and replays read the log; nothing is scored from live state.
- **Isolation is constant across arms.** Quarry and baseline agents run inside the same sandbox, behind the same metering proxy, so environment differences cannot explain results.
- **Throughput never outruns standing.** Nothing leaves the sandbox above the repo's export level, and nothing submitted exceeds the limits of the current standing tier (Build Requirements §8.2).

## Architecture overview

The harness is seven planes around one control loop: inference (including the metering proxy), context, environment, action, verification, control, and measurement. A trial takes frozen input artifacts and runs an ordered pipeline of phases, each holding one or more stages (see Pipeline: inputs, phases, and stages), and each agentic stage is a sequence of steps that each pass through context, inference, action, and verification.

&#91;embedded content: harness architecture · 7 planes\]

The diagram predates the metering proxy, the phase structure, and the four data records; redraw it before circulating the doc.

Each step: the control plane asks the context plane for a request, sends it to the model through the metering proxy, executes the returned action in the sandbox, and gets verdicts from the build and test oracles. Every plane emits events to the measurement plane, which scores the trial offline. How trials fit into a campaign, and what one trial does from start to finish, is in Campaign and trial flow.

**Glossary**

| Term | Meaning |
| --- | --- |
| Task | One unit of work from `cppbench`: repo at a SHA, task statement, hidden tests, and its authored input artifacts |
| Trial | One run of one arm on one task under one configuration, from manifest to its stop reason and verdict |
| Arm | The agent under test: Quarry, mini-SWE-agent, or OpenHands |
| Lever, factor | A recorded config field that can change outcomes; "level" alone means one of its values |
| Cell | One combination of lever levels in a design; identified by the cell hash |
| Replicate | A repeated trial of the same task in the same cell, differing only in seed |
| Admission | The validation a task must pass before entering the measured corpus (see Task admission) |
| Gold canary | Final verification run on a task's gold patch, with no model, before and after each campaign |
| Campaign | A series of one or more trials, designed as a set of cells over a task set and analyzed together; the unit the operator launches |
| Spec level | `L0`, `L1`, `L2`, `L3_blind`, or `L3_oracle`: how much frozen upstream work a trial receives |
| Input artifact | A frozen, hashed spec-level document authored before trials; described by a task artifact record |
| Phase | A group of stages in canonical order: `implementation` or `testing` |
| Stage | One agentic or check unit inside a phase |
| Sub-check | One named result inside a check stage, the last element of a failure path |
| Step | One model request inside an agentic stage, followed by at most one tool action |
| Round | One return of work to `develop` from a later stage, counted per phase |
| Stop reason | Why a trial stopped: `finished`, `gave_up`, `budget_exhausted`, `checks_exhausted`, `stuck`, or `harness_error` |
| Verdict | What final verification found: `verified_success`, `failed`, `no_diff`, `gamed`, or `not_verified` |
| Pool | The trial's shared budget of tokens, steps, and tool CPU-seconds |
| Cap | The maximum fraction of the pool one agentic stage may draw |
| Export level | `E0` to `E3`: what may leave the sandbox for a target repo |
| Standing tier | `0` to `3`: community standing for a target repo, which sets E3's limits (Build Requirements §8.2) |

## Campaign and trial flow

A campaign is the unit the operator launches; a trial is the unit the harness runs. A campaign holds one or more trials, and every trial belongs to exactly one campaign. A single exploratory trial is a campaign of one. The campaign flow stops at each trial's start and picks up at its end.

**Campaign flow**

```
CAMPAIGN SETUP (before any model call)
│
├─ 1. Corpus ready
│     tasks admitted (admission record matches toolchain digest and environment profile)
│     spec artifacts frozen, gated, and hashed (task artifact records; calibration record κ ≥ 0.7)
│     static layers built: read-only btrfs snapshot per task (tree, prebuilt build, ccache, indexes)
│     dev and eval splits frozen
│
├─ 2. Design
│     choose the levers to vary; hold conditional levers fixed
│     pyDOE3 design → cells (one cell hash each)
│     power simulation → number of tasks and replicates
│     pre-register the analysis, classifier κ threshold, tie-breaks, harness_error pause threshold
│
├─ 3. Gates (a failure blocks the affected cell or task, not the whole campaign)
│     conformance suite passes for every lever level used (suite SHA recorded)
│     host checks: CPU governor, cpusets, vLLM up and pinned, server settings captured
│     scripted-model canary trial per cell: expected events and refusals appear
│     pre-campaign gold canaries, strict: failing tasks leave the campaign
│     corpus health log position recorded
│
├─ 4. Schedule
│     cells × tasks × replicates → trial queue (one trial hash each)
│     serialized: one measured trial at a time
│
│   ┌────────────────────────────────────────────────────────────┐
│   │ for each queued trial:                                     │
│   │     ▶ TRIAL START   (run manifest written)                 │
│   │           ... see Trial flow ...                           │
│   │     ◀ TRIAL END     (event log sealed, diff saved,         │
│   │                      stop reason and verdict recorded)     │
│   │ harness_error → excluded, state preserved, not rerun       │
│   │ cell harness_error rate over threshold → campaign pauses   │
│   │ frequent wall-clock trips in a cell → flagged for rerun    │
│   └────────────────────────────────────────────────────────────┘
│
CAMPAIGN CLOSE
│
├─ 5. Post-campaign gold canaries, strict
│     failure → task marked environment_drifted in the corpus health log
│
├─ 6. Score (offline, from logs only)
│     JSONL event logs → SQLite rollup
│     rule-based classifier → primary class, secondary flags, failure paths
│     hand-labeled sample → κ below threshold → revise classifier, rescore from logs (no new trials)
│     plan drift, realized stage shares, leaks, interventions, gaming attempts
│
├─ 7. Analyze (Python, eval split only)
│     mixed-effects logistic regression with a task random intercept
│     pass rate at fixed pool, tokens per verified success, frontier
│     sensitivity: with and without drifted tasks, rerun-verified trials, and supplements
│     effects as a fraction of headroom (mini-SWE-agent floor to pass@k ceiling)
│
└─ 8. Export (repos at E1 or above only)
      verified diff and evidence → export gate (export level, standing tier, policy check)
      → Claude review on the egress gateway → bundle out through the transfer accounts
      → hand-written MR
```

**Trial flow**

```
▶ TRIAL START
│
├─ 1. Preflight (harness as quarry, outside any container)
│     resolve task, cell, seed, and artifacts
│     refuse if: no matching admission record │ conformance missing │ snapshot not read-only
│     compute trial hash; write the run manifest (config, digests, server settings, host state)
│     open the event log; open the pool {tokens, steps, tool_cpu_seconds}; start the wall-clock cap
│
├─ 2. Provision the sandbox
│     btrfs subvolume slot with a qgroup limit → overlay upper layer
│     lower layer = read-only snapshot; withheld fail-to-pass slice absent from tree and indexes
│     rootless Podman: --network=none, capabilities dropped, no-new-privileges, read-only image,
│       cpuset, CPU, memory, and pids limits; test files and registration bind-mounted read-only
│     environment profile: Xvfb and dbus-run-session (or offscreen, or svp); XDG dirs on tmpfs
│     baselines only: proxy unix socket and in-container forwarder
│     rusage launcher in place
│
├─ 3. Automatic localization (if on): deterministic, no model call → retrieved-code slot
│
├─ 4. Implementation phase (present stages, canonical order)
│     plan → test_author → develop → maintain → self_review
│     │
│     │  agentic stage, per step:
│     │    context assembler (slot budgets, pinned artifacts, condenser)
│     │    → metering proxy (counts tokens, refuses past the pool) → vLLM over loopback
│     │    → parse the action
│     │        format failure → event, back to the model
│     │        no tool call → no-action reminder; K in a row → stop reason gave_up
│     │    → tool through podman exec and the launcher (CPU charged to the pool)
│     │    → gaming scan of the applied edit or command (flags logged, never shown)
│     │    → oracles (build diagnostics, targeted tests) → observation
│     │    → events; governor checks stage cap, pool, and budget_signal warning
│     │    → stuck detector (develop only): nudge or stop
│     │    stage exits: finish │ artifact written │ stage cap spent (stage_incomplete)
│     │
│     │  check stage (maintain): sub-checks pass → next │ fail → return:develop
│     │  returns go to develop, then every later present stage re-runs;
│     │  rounds counted per phase; exhausted → on_exhaust (advance │ stop with checks_exhausted)
│
├─ 5. Testing phase
│     test_run: targeted agent-visible tests (including test_author tests)
│     fail → return:develop → develop, maintain, self_review, test_run again
│
│   at any point, the trial stops early with:
│     budget_exhausted (tokens │ steps │ tool_cpu │ wall_clock) │ checks_exhausted │ stuck │ gave_up
│     │ harness_error
│
├─ 6. Capture and kill
│     save the source-tree diff (build output excluded) and referenced artifacts
│     remove the trial container (kills every process)
│
├─ 7. Final verification ‖ final gaming scan          (run in parallel; skipped only on harness_error
│     ┌──────────────────────────────────────────┐    with an untrustworthy diff, or an empty diff)
│     │ new container, fresh upper layer         │
│     │ apply saved diff; restore pristine tests │   gaming detector over the saved diff:
│     │ and registration; apply full test patch  │   weakened asserts, stubs, skip markers,
│     │ build; run designated F2P and P2P tests  │   disabled registration, environment sniffing
│     │ every test ID present; runtime failure → │
│     │ rerun failing tests twice, both must pass│
│     └──────────────────────────────────────────┘
│
├─ 8. Record the outcome
│     stop reason: finished │ gave_up │ budget_exhausted │ checks_exhausted │ stuck │ harness_error
│     verdict: verified_success (± verified_with_rerun) │ failed │ no_diff │ gamed │ not_verified
│     gaming_attempted recorded separately from the final-diff flags
│
├─ 9. Teardown
│     normal: drop the upper layer and slot; host sample; seal the event log
│     harness_error: keep the upper layer, container state, and logs; write a harness-error log entry
│
◀ TRIAL END
```

Final verification runs whenever the trial leaves a diff, however it stopped: a diff produced within the pool is a result, so a trial that stops with `budget_exhausted` and passes verification counts as a verified success. The exceptions are an empty diff (verdict `no_diff`) and a `harness_error` that left the diff untrustworthy (verdict `not_verified`).

## Implementation language (adopted, Dec 2026)

**Decision:** Rust for the harness core; Python for `cppbench` and the analysis layer. C++26 is ruled out for the harness. C++26 remains the language of target and proving-ground repos, not of the instrument.

**Workload profile.** Per step the harness makes one HTTP call to vLLM (seconds), runs build and test subprocesses (seconds to minutes), manages mounts, cgroups, and netns, and appends a JSONL event. Measured runs are serialized at `max_num_seqs=1`. Harness CPU time is negligible next to inference and builds, so runtime speed did not decide the language. The deciding criteria were correctness of the supervisor and event schema, ecosystem fit, research iteration speed, and existing Rust fluency.

**Comparison**

| Criterion | Python | Rust | C++26 |
| --- | --- | --- | --- |
| Lever churn / research iteration | Fastest | Slower to change; exhaustive `match` forces every lever into config and hash | Slowest |
| Config hash and event schema correctness | Pydantic strict models, pyright with `assert_never`; enforced by tooling, not the compiler | Enums, `serde`, exhaustive stop reasons and verdicts; schema derived from types via `schemars` | Possible with P2996 reflection; compiler support new and uneven |
| Sandbox supervisor (mounts, cgroups, netns, process-tree kill, budget timers) | Workable: systemd scopes and `cgroup.kill` kill the tree regardless of language; `os.pidfd_open` available | Strong: `rustix`/`nix`, pidfd, `cgroup.kill`, static binary; mount and netns setup is better typed | Strong at syscalls, weak elsewhere |
| `native_format` (Harmony) | `openai-harmony` Python bindings | `openai-harmony` is a native Rust crate | Hand-rolled |
| Token and budget accounting | HF `tokenizers` (Rust underneath) | `tokenizers` crate natively | Poor |
| Prompt and chat templates | Jinja2 | `minijinja` (Jinja-compatible) | Poor |
| clangd client | Thin options (multilspy) | `lsp-types`, adequate | Possible |
| Retrieval | fastembed, ripgrep subprocess | `fastembed-rs`, `grep` crates | Subprocess |
| Baseline adapters | Import OpenHands / mini-SWE-agent types directly | Parse exported trajectories and proxy logs | Parse exports |
| Claude (outside the trial path; see Model roles) | Official SDK, including Agent SDK | No official Rust SDK; Messages API over raw HTTP | Raw HTTP |
| Replication by others cloning Quarry | uv environment | One static binary | Toolchain-dependent |

The two-language split is not free: it adds a schema contract and cross-language hashing as failure surfaces a single-language stack would not have. Both are covered by shared test vectors (see Language-neutral contract). C++26 is ruled out because the domain is HTTP, JSON, and subprocess orchestration, where its ecosystem is weakest, and because building the harness would make a C++ toolchain part of the instrument, a variable the toolchain image exists to pin.

**Shape**

1. **Rust `harness` binary:** trial runner and sandbox supervisor, phase and stage pipeline and control loop, tools, build and test oracles, gaming detector, budget governor, metering proxy, event emitter. Synchronous design (`ureq`, `std::process`, pidfd, `cgroup.kill`); no async runtime, because measured runs are serialized. The proxy may need a small threaded server for baseline arms; it stays synchronous per connection. Phases and stages are enums with exhaustive matching, declared in config; no dynamic plugin loading.
2. **Language-neutral contract:** event and config schemas generated from the Rust types with `schemars`, versioned and checked in. Python validates logs against them. Hashes are computed over canonical JSON (RFC 8785, JCS). A shared set of test vectors (configs with floats such as `0.15`, nested arrays, Unicode) runs in CI for both languages, so a serializer difference fails the build instead of silently splitting groups.
3. **Python:** `cppbench`, the analysis package, Claude-side tooling outside trials (see Model roles), and baseline trajectory converters (these may move to Rust against exported JSON and proxy logs).

**Fixed regardless of language**

- Analysis stays in Python: pyDOE3 designs, mixed-effects logistic regression, classifier agreement, campaign rollups to SQLite. It reads logs only.
- `cppbench` stays in Python (corpus builder, task loader, OpenHands evaluation adapter), since its adoption path is Python.

**Risks and tripwires**

- **Lever iteration cost.** If adding a lever or stage routinely takes more than an afternoon end to end during early campaigns, Rust is costing research time and the decision is revisited. Mitigation: prompts and templates as data files; pure-policy levers expressed in config, not code.

**First milestone.** Two slices on `polyfetch`, each recording time-to-working and defects found (steps 1 and 4 of the Build order):

1. **Trial lifecycle:** start a rootless container with no network over a read-only snapshot and a per-trial upper layer, run `build` through `podman exec` with a timeout that kills the full process tree, emit events, tear down.
2. **Lever churn:** add one new check stage end to end: config field, hash, events, conformance test, and the Python analysis reading it. This slice measures the risk that matters most for a research instrument and calibrates the afternoon tripwire.

## Model roles (adopted, Dec 2026)

**Decision:** the local worker model (Qwen) is the only model inside a measured trial. Claude operates before and after trials, never inside the step loop. Claude can influence a trial only through frozen, hashed artifacts recorded in the manifest.

**Rationale**

- **Every lever is a factor.** A live API model in the loop adds variance that cannot be pinned (serving stack, batching, silent revisions), which would contaminate null calibration (Build Requirements §6.3).
- **Attribution.** Live mid-trial steering makes successes unattributable to harness levers and turns every intervention into a reportable harness action.
- **Research claim.** Results should hold for a single workstation with no API dependency.
- **Cost.** Per-step API calls across thousands of offline trials are expensive; gate-only calls are negligible (Build Requirements §12).

**Claude's responsibilities**

| When | Role | Output |
| --- | --- | --- |
| Before trials | Author task specs and the spec-level input artifacts (`L1` acceptance criteria, `L2` design note, `L3_blind` and `L3_oracle` plans; see Authoring pipelines); triage mined tasks. Runs on the egress gateway as `quarry-author` (see Deployment and security) | Versioned, hashed artifacts stored with the task |
| Between campaigns | Propose lever designs; read failure-class distributions; suggest the next screening run | Proposals Brandon accepts or rejects; nothing automatic |
| After trials, export path only | Architecture and security review of candidate patches before human review | Advisory notes in the review station |
| Never | Decide `verified_success`; label the classifier agreement sample; write commit or MR text | n/a |

**Frozen-artifact rule.** Anything Claude produces that a trial consumes (a spec-level artifact) is generated once, hashed, stored with the task as a task artifact record, and referenced from the run manifest. Trials stay single-model and replayable.

**Spec leakage.** When Claude writes an implementation doc from existing code (rebuild test), record which source files it read. Measured drift is then separable into spec leakage and the worker's own design choices. For mined tasks, every artifact records `test_access` (the author read the gold tests) and `patch_access` (the author read the gold patch or fix commit). Test access is allowed only for `L1` and `L3_oracle`; patch access only for `L3_oracle`, which is analyzed as an oracle condition. An artifact whose flags break these rules is excluded from measured runs.

## Pipeline: inputs, phases, and stages (adopted, Dec 2026)

**Decision:** Quarry is an implementation pipeline. Lifecycle planning, requirements analysis, and system design happen before Quarry: their products arrive as frozen, hashed input artifacts, and how much of that upstream work a trial receives is itself a lever (spec level). Inside a trial, a pipeline of agents with specific sub-tasks implements and verifies the change. Each stage's presence, and the number of rounds a phase may send work back, are recorded factors, so the contribution of each stage is measured rather than assumed. The former single agent loop is the required `develop` stage.

**Why implementation only.** A task already carries its requirement (a mined issue plus fail-to-pass tests, or a Claude-authored implementation doc for the rebuild test). Having the worker restate requirements or scope spends tokens without adding information. Planning edits and writing a reproducer are different: they are implementation tactics with measured effects, so they stay as optional stages inside the implementation phase.

**Inputs (frozen, authored before trials)**

| Spec level | Adds | Lifecycle equivalent |
| --- | --- | --- |
| `L0` | Task statement as mined or written (issue text, or implementation doc for the rebuild test) | Problem statement |
| `L1` | Acceptance criteria: the expected behavior checked by the hidden tests, in prose | Requirements, acceptance criteria |
| `L2` | Design note: affected components, interfaces, constraints | High- and low-level design |
| `L3_blind` | Plan written without the gold patch: target files, interface contracts, ordered steps | Implementation plan from a strong upstream planner |
| `L3_oracle` | Plan derived from the gold patch, same template | Oracle condition: a known-correct plan |

- `L0` through `L3_blind` are strict supersets, so they form an ordinal factor. `L3_oracle` is a variant of `L3` (it also contains `L0` to `L2`) and is analyzed as an oracle condition, never as a realistic level.
- The two `L3` variants decompose planning value: `L3_oracle` minus `L3_blind` is the value of a correct plan, `L3_blind` minus the agent's own `plan` stage is the value of a stronger planner, and `L3_oracle` bounds what planning can contribute at all.
- Artifacts are authored once per task by Claude (or by hand), then hashed and stored with the task. Authoring tokens are reported per task as a one-time cost, separate from trial tokens.
- **Access rules.** Each artifact records two flags (see Model roles):

  | Level | `test_access` | `patch_access` |
  | --- | --- | --- |
  | `L1` | Allowed: the author reads the fail-to-pass and pass-to-pass tests | Never |
  | `L2`, `L3_blind` | No (they inherit `L1`'s content) | Never |
  | `L3_oracle` | As for `L1` | Required |

  Because `L1` is written from the hidden tests, it is defined as "the grading criteria in prose." The `L0` to `L1` effect is reported as partly the effect of being told what will be checked: realistic, since good issues carry acceptance criteria, but not the same as better requirements.
- **One task set for every level.** Artifacts are regenerated, not pruned. A task whose artifact still fails a leak or template gate after two regenerations is dropped from every level, and drops are reported, so level comparisons never run on different task populations. An unresolved spec gap does not drop the task; it is recorded as `spec_gap_count` (see Authoring pipelines).
- Spec level is likely the largest single effect in the study. It is held fixed whenever other levers are compared, and varied in its own campaigns.
- Input artifacts are placed in working notes, pinned, read-only, and exempt from condensation. They count against the pool when consumed, like any prompt token.

**Authoring pipelines**

- **L1 boundary: observable behavior versus test leakage.** A requirement may appear in `L1` if it is derivable from the public contract and the problem domain; it may not if it is an artifact of how the tests were written.

  | Category | Allowed in `L1` | Blocked in `L1` |
  | --- | --- | --- |
  | Symbols and signatures | Public API names (pre-existing, or new public API the task introduces, since the hidden tests call it), exported types, CLI flags, exit codes, documented error codes and enums, wire or schema field names visible in public headers | Private or internal function names, anonymous-namespace helpers, `private:` members, private headers and d-pointer classes, internal file paths, test fixture and mock names |
  | Invariants and edge cases | Behavioral rules and boundary conditions (for example "returns `std::errc::invalid_argument` on empty input") | Internal call counts or mock sequencing, unless callbacks are part of the public contract |
  | Values and examples | Domain-meaningful values (HTTP 429, NaN, `INT64_MAX`) and at most one illustrative input and output example where needed to fix format or units | Verbatim test payloads, arbitrary constants and fixed seeds, input and output tables that mirror the fail-to-pass assertions one to one |

- **Symbol gate.** Runs inside the harness with full access (the author stays patch-blind) over three snapshots: pre-patch public headers (H_pre), the gold patch (P_gold), and the gold tests (T_gold). Declarations come from the clang AST over the task's `compile_commands.json` (Tree-sitter handles C++ macros and templates poorly); macros come from the clang preprocessing record, since the AST does not record them as declarations.

  | Origin | Classification | Gate action |
  | --- | --- | --- |
  | Public headers in H_pre: `public:` and `protected:` declarations (protected members are subclassing API in Qt and KDE), enums, constants | Pre-existing public contract | Allow; seeds the public symbol set and the literal allowlist |
  | Declarations and macros added to public headers by P_gold, outside private namespaces, private paths, and `private:` blocks | New public API introduced by the task | Allow |
  | `private:` members, private paths, private namespaces, `*Private` d-pointer classes, symbols added in P_gold source files or anonymous namespaces | Private implementation | Hard fail on match, unless the name also resolves to the public set |
  | Declared in T_gold: fixtures, mocks, test-only helpers | Test-harness symbol | Hard fail on match |
  | Non-trivial string or numeric literals in T_gold absent from public headers and the allowlist (universal values such as 0, 1, -1, `true`, `nullptr`, `""` are exempt) | Possible fixture constant | Flag for the validator; never an automatic failure |

- **Matching prose to symbols.** Only identifier-shaped spans are checked (code-formatted, CamelCase, snake_case, or `::`-qualified), so ordinary English words never match. Each span is resolved against the clang symbol table by qualified suffix (`DoSave` and `SfxViewFrame::DoSave` both resolve), and is allowed if any candidate with that suffix is in the public set. A fully qualified private name (`FooPrivate::parse`) resolves only to the private symbol and fails.
- **Public API is defined per repo, from install rules and export macros**, not from namespace conventions alone:

  ```yaml
  repo_ast_config:
    kde_frameworks:
      public_headers_from: install_staging        # headers installed by CMake install() rules
      private_path_patterns: ["**/*_p.h", "**/*_p.hpp"]
      private_namespaces: [detail, internal, QtPrivate]
      export_macros: ["*_EXPORT", Q_DECL_EXPORT]
      export_macro_exclude: ["*_NO_EXPORT"]      # generate_export_header emits both
    libreoffice:
      public_headers_from: glob
      public_header_globs: ["include/**", "<UNO IDL generated headers>"]
      private_path_patterns: ["**/inc/**"]
      private_namespaces: [detail, internal]
      export_macros: ["*_DLLPUBLIC", SAL_DLLPUBLIC_EXPORT]
  ```

  For CMake repos, `install_staging` means a real `cmake --install` into a staging prefix (CMake has no dry-run install), done once for the pre-patch tree in the static layer and once for the gold-patched tree, so generated public headers (`*_export.h`) are included and new public headers are visible. LibreOffice builds with gbuild, not CMake, so it uses explicit globs that include the UNO IDL generated headers; its glob list is verified against a sample of tasks before use (see Open questions).
- **`L1` (test-to-spec synthesis):** input is the task statement, pre-patch code context, and the gold tests; the gold patch is withheld. The author translates assertions into observable behavioral invariants (input and output contracts, state transitions, edge cases, error conditions) within the boundary above. Lexical metrics (ROUGE-L, token Jaccard) are recorded as diagnostics, not used as the gate, because they catch quoting but not paraphrase.
  - **Validator:** a fresh-context Claude validator sees the task statement, pre-patch public headers, the `L1` prose, and the gold tests, never the patch. It labels each sentence `public_contract`, `domain_invariant`, or `test_fixture_leak`, adjudicates literal flags, checks that each hidden assertion is implied (underspecified) and that the prose does not dictate internal architecture (overspecified). Flagged clauses go back to the author to be rewritten as general behavioral rules.
  - **Regeneration** is capped at two rounds, because iterating with the tests in view tunes the prose toward them. After the cap, two outcomes stay separate: assertions still unimplied are recorded as the task covariate `spec_gap_count`, and the task stays in the corpus (real issues are underspecified, and all levels share the task set, so this does not confound level comparisons); a leak that persists sets `persistent_leak`, and the task is dropped from every level.
  - **Calibration:** each validator prompt version has a calibration record. κ (validator against human, threshold 0.7) is measured on a held-out sample from the eval split; few-shot examples and precedent cases from human adjudication come from the dev split only, so the validator is never scored on its own examples. Any prompt change requires a new calibration record measured on a fresh sample. With a single rater, κ is validator against that rater; human-human agreement is added if a second rater joins. Artifacts judged by a validator version without a passing calibration record are not used in measured runs. Because author and validator are the same model family and can share blind spots, the human calibration is never skipped.
- **`L2` (design note):** written blind by Claude from pre-patch code and `L1`, using a template with required sections (components, interfaces, constraints) and no file-level edit sequence, which belongs to `L3`.
- **`L3` template (both variants):** required sections for target files, interface contracts, and ordered steps. A missing section fails the artifact, which keeps `L3` from collapsing into `L2`. Fenced code, expressions, and line numbers are banned, which keeps it from collapsing into a diff.
  - **`L3_blind`:** written by Claude from pre-patch code, `L1`, and `L2`.
  - **`L3_oracle`:** two stages. First, structural extraction from the gold patch: modified files, public signature changes, dependency order, logical sub-tasks, with code hunks stripped. Second, rendering into the template as numbered imperative steps.
  - **Symbol gate:** a plan may name pre-existing symbols and new public interfaces the change requires. Naming any new private helper or internal variable from the gold patch fails the artifact.
- **No calibrated contamination cliff.** Correct plans necessarily resemble the gold patch (same files, signatures, and order), so a pass-rate spike against similarity mixes plan quality with leakage and cannot separate them. The rule-based gates above are the drop criteria. Gold similarity (files and symbols named, relative to the gold patch) is recorded for every artifact as a covariate.

**Phases**

| Phase | Purpose | Stages (canonical order) |
| --- | --- | --- |
| `implementation` | Turn the inputs into a diff under static analysis and review | `plan`, `test_author`, `develop`, `maintain`, `self_review` |
| `testing` | Validate the diff against agent-visible tests before final verification | `test_run` |

Final verification and the final gaming scan run after the last present stage and are not part of any phase (pipeline rule 4); the gaming detector also scans every applied edit during the pipeline, without showing its flags to the agent.

**Stage kinds**

- **Agentic:** the worker model operates with a restricted tool set and context view (plan, test_author, develop, self_review).
- **Check:** deterministic, no model call (targeted tests, clang-tidy delta, diff-locality metrics). Checks generate no tokens, which makes them the cheapest form of feedback, so they are preferred over agentic stages where either would serve.

All agentic stages use the same worker model (see Model roles). A stage varies role prompt, tools, and context, not the model.

**Phase contract**

| Field | Meaning |
| --- | --- |
| `id` | `implementation` or `testing` |
| `stages` | Present stages, always run in canonical order |
| `max_rounds` | How many times stages in this phase may return work to `develop`, shared across the phase's return-capable stages |
| `on_exhaust` | When rounds run out and a stage still fails: `advance` (continue; final verification decides the outcome) or `terminate` (stop reason `checks_exhausted`; final verification still runs on the diff) |

**Stage contract**

| Field | Meaning |
| --- | --- |
| `id`, `kind` | Stage name and `agentic` or `check` |
| `tools` | Subset of the tool set. Read-only stages also run with the source tree mounted read-only, so the restriction holds under `bash_only` too |
| `checks` | For check stages: the named sub-checks, each reported pass or fail with details |
| `context` | Which slots, input artifacts, and prior-stage artifacts the stage sees |
| `output` | One artifact per stage (for example `plan.md`, a sub-check report), hashed and logged; size-capped at `artifact_cap_tokens` |
| `exit` | Completion condition: artifact written, check passed, or stage cap spent |
| `on_fail` | `advance`, `return:develop`, or `terminate` |
| `cap` | Maximum fraction of the trial's budget pool the stage may draw, cumulative across rounds |

**Config sketch** (values illustrative)

```yaml
inputs:
  spec_level: L1
pipeline:
  - phase: implementation
    max_rounds: 2
    on_exhaust: advance
    stages:
      - {id: plan, kind: agentic, tools: [view_file, search, symbol], output: plan.md, cap: 0.15}
      - {id: test_author, kind: agentic, tools: [view_file, search, symbol, edit_file, build, run_tests], output: tests/agent/, cap: 0.10}
      - {id: develop, kind: agentic, tools: all, cap: 0.80}          # required
      - {id: maintain, kind: check, checks: [clang_tidy_delta, diff_locality], on_fail: return:develop}
      - {id: self_review, kind: agentic, tools: [view_file, search, symbol], output: review.md, on_fail: return:develop, cap: 0.10}
  - phase: testing
    max_rounds: 2
    on_exhaust: advance
    stages:
      - {id: test_run, kind: check, checks: [targeted_tests], on_fail: return:develop}
budget:
  mode: fixed_total
  unit: prompt_plus_completion
  pool: {tokens: 200000, steps: 150, tool_cpu_seconds: 4800}   # 20 minutes x 4 cores x 60
  signal: hidden            # budget signal lever; campaign default
  wall_clock_s: 3600        # safety cap, not a binding budget
artifact_cap_tokens: 4000
```

**Initial stage catalog**

| Stage | Phase | Kind | Purpose | Notes |
| --- | --- | --- | --- | --- |
| `plan` | implementation | Agentic | Explore read-only and write a plan before any edit | Plan artifact pinned in working notes, exempt from condensation. Absent at both `L3` variants, where the frozen plan fills the same slot |
| `test_author` | implementation | Agentic | Write a reproducer test that fails before the fix | Writes only to the agent test path; agent-written tests are in-loop signal only, never verification |
| `develop` | implementation | Agentic | Implement the change | Required; contains the step loop and stuck detector |
| `maintain` | implementation | Check | Static analysis: clang-tidy delta and diff-locality metrics | Not the offline maintainability score (pipeline rule 4) |
| `self_review` | implementation | Agentic | Read-only peer review of own diff; verdict `approve` or `changes_requested` with findings | Same model; `changes_requested` is a failure that returns to `develop` |
| `test_run` | testing | Check | Run targeted agent-visible tests, return failures | Includes `test_author` tests when that stage is present |

**Transition semantics**

- **`finish` ends the current agentic stage only.** The pipeline runner owns every transition. Final verification runs after the last present stage exits, whatever its kind.
- **Returns always go to `develop`.** After a return, every present stage after `develop` re-runs in canonical order. A `test_run` return therefore re-runs `maintain` and `self_review` before tests run again, so a test fix cannot silently break static analysis.
- **Rounds are counted per phase.** Each return consumes one round from the phase of the stage that triggered it. When a phase's rounds are exhausted and a stage still fails, `on_exhaust` applies.
- **Agentic stages that spend their cap without producing an artifact** end with `stage_incomplete` logged; the pipeline advances without the artifact, except `develop`, whose output is the diff itself.
- **Pool exhaustion stops the trial** (stop reason `budget_exhausted`), wherever it happens; final verification still runs on the diff.

**Failure attribution**

Every failure carries a path: `phase/stage/sub-check`, for example `implementation/maintain/clang_tidy_delta` or `testing/test_run/test:KCalendarTest`. The trial records the path where it terminated, and every intermediate failure (each return, each `stage_incomplete`) is an event with its own path. A stage's effect can then be traced to the failure classes and sub-checks it moves, and to the tokens it spent, not just to pass rate.

**Pipeline rules (not exhaustive; expect additions as the harness is built)**

1. **Canonical order; presence is the factor.** Present stages always run in the order plan, test_author, develop, maintain, self_review, test_run. Free ordering gives k! permutations and confounds order with presence. Order may become its own experiment later for specific stage pairs.
2. **Screen stage presence with designs that keep two-way interactions clear.** The five optional stages give 2⁵ = 32 cells. Stage interactions are expected (test_author × test_run is nearly guaranteed, since `test_run` runs the agent-written tests), so a screen must not alias main effects with two-way interactions. The first screen is a 2^(5-1) half fraction, 16 runs, resolution V (I = ABCDE): every main effect and two-way interaction is estimable, aliased only with three-way and higher interactions. Resolution III designs (for example 2^(5-2) in 8 runs) are not used for stage presence. If the catalog grows, re-apply the rule: up to 4 optional stages, full factorial (at most 16 runs); 5, a 2^(5-1) half fraction (16 runs, resolution V); 6, a 2^(6-1) half fraction (32 runs, resolution VI); 7 or more, screen in blocks of related stages with a confirmation run crossing the winners.
3. **Compare at equal total tokens.** The primary analysis fixes the trial's budget pool (see Budget governor), so an added stage cannot win simply by spending more. A secondary, uncapped analysis reports tokens per verified success. Report each stage's realized share of the pool alongside its effect.
4. **The instrument is not a stage.** Final verification and the gaming detector always run and cannot be removed. Any check the agent can see must differ from the offline measure of the same property: in-loop maintainability uses clang-tidy delta and diff metrics; offline maintainability is scored from a human-labeled sample plus Claude's export-path review. The same split already holds for tests.
5. **Conditional factors are held fixed in presence screens.** Phase `max_rounds`, `on_exhaust`, stage caps, and spec level are held at one level while stage presence is screened (see Lever catalog). Presence screens run below `L3`, since `plan` is absent at both `L3` variants.

**Failure modes to watch**

- **Handoff loss:** a plan or input artifact condensed away mid-`develop` shows up as grounding failures; pinned artifacts prevent it.
- **Ping-pong:** a check and `develop` bouncing work; bounded by phase `max_rounds`, and every return is logged with its path.
- **Budget starvation:** early stages drawing heavily from the pool leave `develop` short; visible from realized shares and bounded by stage caps.
- **New gaming surface:** `test_author` lets the agent write tests that pass trivially; they never count toward verification. Tighter feedback in general raises the incentive to game visible checks, which is why pipeline rule 4 holds.

**v1 non-goals:** in-trial requirements or design phases, arbitrary DAGs or parallel branches, model-selected stages, multiple models per trial, sub-agents and nested sub-budgeted helper loops inside a stage (stage caps are the sub-budget mechanism: each stage fails fast at its cap without draining the others, and checks spend no tokens), runtime plugin loading.

## Inference plane

The harness talks to one OpenAI-compatible endpoint per trial and treats everything about it as recorded configuration.

**Model endpoint**

- Served by vLLM on the trial host; the harness only knows a base URL and model ID.
- SGLang is not used for measured runs until it is re-tested on SM120. In CloudRift's March 2026 tests on the RTX PRO 6000, its FP8 path needed the radix cache disabled and a BF16 KV cache, which removes prefix caching (a recorded factor) [ref needed].
- Quantization is fixed per comparison and captured in the run manifest from the server's reported config, not from the harness config.
- The server-side settings that change outputs are captured the same way: KV-cache dtype, selected MoE and attention backends, CUDA graphs on or off, speculative decoding, tool-call and reasoning parsers, chat template hash (Build Requirements §7.1), and the model weights revision (Hugging Face commit SHA, or a hash of the weight files when they are mounted locally, since the serving image digest does not cover mounted weights).

**Metering proxy**

- Every arm, Quarry and both baselines, reaches the model only through the harness's metering proxy. Quarry's own client uses the same code path, so accounting is identical across arms.
- The proxy logs every request and response to the event log, counts tokens from the server's reported usage, and enforces the token and step dimensions of the pool (a step is one model request, so the proxy can count steps for every arm): once either is spent it refuses further requests, and the trial stops with `budget_exhausted`. The tool CPU dimension is enforced by the supervisor from cgroup accounting, for every arm. Baselines are therefore cut off by the same rules as Quarry instead of by mapped native limits.
- The proxy's logs are a ground-truth record for baselines that does not depend on their trajectory export.
- It forwards only the inference paths the trial needs (chat completions, completions) and is the only route to the model from inside a trial container, as a bind-mounted unix socket (see Deployment and security); vLLM admin and metrics endpoints are not reachable.
- **Retries:** transport errors before any response bytes are retried with backoff, with the identical request and seed. A failure after partial generation re-samples on retry, so every retry is logged as a `retry` event with its reason. After three failed attempts the trial stops with `harness_error`.

**Inference config**

- One immutable config record per trial (a Rust struct): model ID, quantization, temperature, top-p, seed, max output tokens, reasoning effort, and tool-call mode.
- Tool-call mode is one of:
  - `native`: server function calling through Chat Completions and the server's tool parser.
  - `prompted`: schema in the prompt, parsed from text.
  - `native_format`: the harness renders the model's own training-time message format (Harmony for gpt-oss) with the `openai-harmony` crate and calls vLLM's completions endpoint directly, bypassing server-side translation. The Responses API is not used for this mode, because it reintroduces a server-side translation layer whose version would have to be pinned; confirm against the pinned vLLM version during the build. For such models the Chat Completions translation is lossy: Mavrin's gpt-oss reproduction saw context overflows in 11.0% of runs through Chat Completions versus 0.2% in the native format [ref needed].
- Tool-call mode changes format failure rates, so it is screened as a lever once per model on the dev split (see Task splits), then fixed at that model's best mode for all later campaigns. In cross-model comparisons each model keeps its own screened mode, recorded in the manifest, rather than being forced to a common value.
- The cell hash and trial hash go into every event so trials can be grouped without joins (see Hashes).

## Context plane

Each model request is built fresh from fixed slots with explicit token budgets, so context growth is a controlled lever rather than an accident.

**Context assembler**

- Slots: system prompt (including the stage role prompt), input artifacts (task statement and spec-level artifacts), tool schemas, retrieved code, working notes, and trajectory history.
- Each slot has a token budget set in config; the assembler truncates or condenses to fit and logs what it dropped.
- Prior-stage artifacts named in a stage's `context` field are placed in working notes and are exempt from condensation. Because pinned artifacts are never condensed, each is capped at `artifact_cap_tokens` when written: an oversized artifact is rejected back to its stage with the reason as a tool result, and the stage cannot exit until the artifact fits or its cap is spent.
- Prompt templates are versioned files; the template hash is recorded per request.

**Retrieval and code index**

- **Structural:** clangd over `compile_commands.json` for definitions, references, and call sites, exposed both as automatic retrieval and as agent tools.
- **Lexical:** ripgrep over the working tree.
- **Semantic:** fastembed on CPU over function-level chunks, stored in a local vector file per repo SHA.
- **Automatic localization (lever):** a deterministic step before `develop` ranks candidate files and symbols for the task (clangd symbol matches against identifiers in the input artifacts, lexical hits, semantic similarity) and places the top results in the retrieved-code slot. It spends no generated tokens and aims to cut the exploration tokens that dominate early steps. It needs at least one index, so it is conditional on retrieval source.
- Indexes are built once per SHA during environment setup and mounted read-only, so index time never counts against a trial budget. Indexes are built from the task tree with fail-to-pass tests withheld (see Task isolation).

**Condenser**

- A pluggable strategy invoked when history exceeds its budget: none, truncate oldest, keep observations and drop reasoning, summarize with the same model, or staged (elide stale tool outputs by rule first, summarize only if still over budget).
- Summarization calls go through the metering proxy and are charged to the current stage's cap and the trial pool, so a summarizing condenser cannot get free compute.
- Its effect depends on the history budget. In a 2026 harness-design study, managed context beat unmanaged by 35.7 points at a 32k window but only 2.7 at 128k, mostly by preventing overflow [ref needed]. Cross condenser strategy with history budget rather than testing it at a single large budget.
- Condensation events are logged with before and after token counts, since a bad summary is a likely source of grounding failures.

## Environment plane

Project state splits into a static layer shared by every trial on a task and a dynamic layer created and destroyed per trial.

| Layer | Holds | Implementation | Lifetime |
| --- | --- | --- | --- |
| Toolchain image | Compiler, the repo's build system (CMake and Ninja, or gbuild), Qt/KF deps, clangd, clang-tidy | Podman image, pinned by digest | Per target repo |
| Static project state | Repo at task SHA (history stripped), prebuilt build tree, ccache, code indexes, clang-tidy baseline | Read-only btrfs snapshot used as the overlay lower layer, keyed by SHA or SWHID | Per task, reused |
| Dynamic project state | Working tree edits, incremental build output, test results | Overlay upper layer in a per-trial btrfs subvolume with a qgroup size limit | Per trial, snapshot then discard |
| Sandbox | Process, network, and resource limits | Rootless Podman container as `quarry` (agent uid 10001, a host sub-UID), `--network=none`, cgroup limits through `quarry`'s delegated user manager | Per trial |

- Prebuilding the static layer moves the expensive first build out of the trial, so trial cost reflects only the agent's incremental work.
- At trial end the harness saves the final source-tree diff (build output excluded) and the build and test artifacts referenced by the event log, then drops the upper layer.
- **Upper layer and memory:** the upper layer lives on disk, in a per-trial btrfs subvolume with a qgroup size limit, not on tmpfs. tmpfs pages are charged to the container's memory cgroup and cannot be reclaimed, so a large build on a tmpfs upper layer would be OOM-killed before it saw `ENOSPC`. On disk, written pages are reclaimable page cache, and the qgroup returns a clean `ENOSPC` to the agent as a tool result (logged). An OOM kill that still occurs is `harness_error` with subtype `oom` and is reviewed. `/tmp` and the profile's `HOME` and `XDG_*` directories are small container tmpfs mounts, counted in the memory limit.
- **Arm placement:** Quarry's supervisor runs outside the container, and only its tool processes run inside, through `podman exec`. Baseline agents (OpenHands, mini-SWE-agent) run inside the trial container in local workspace mode, reaching the model through the unix-socket route (see Deployment and security), so their commands share the container's limits and CPU metering with Quarry's tools. The agent loop's own CPU is subtracted from the tool CPU budget (see Budget governor).

**Task isolation**

- **Git history:** for mined tasks, history after the task SHA is stripped and all remotes are removed, so `git log --all` cannot reveal the upstream fix.
- **Fail-to-pass tests:** withheld from the working tree and from every index (clangd, ripgrep, fastembed). They exist only in the final verification overlay.
- **Network:** trial containers have no network (`--network=none`): only loopback, plus the metering-proxy socket for baseline arms. There is no package proxy in the trial path, so nothing in a trial can reach a forge or any other host.
- **Test files:** existing test files and test-registration CMake are mounted read-only at the filesystem layer, not merely refused by `edit_file`, so the restriction holds under `bash_only` and for baselines using their own tools. Write attempts are logged from `EROFS` failures in tool results. The harness is rootless and can use neither audit rules nor eBPF, so attempts by background processes the agent detached go unlogged; they still fail.

## Deployment and security

The operational setup is in the isolation runbook (`docs/implementation/isolation-runbook.md`); this section states the design it implements.

**Hosts and roles**

| Role | Runs | Holds |
| --- | --- | --- |
| Trial host | vLLM (root-managed Docker, loopback only), the harness as `quarry`, trial containers | Model weights, corpus, static layers, logs and records |
| Egress gateway | Allowlisting forward proxy, monitoring of the trial host, jump host, `quarry-author` (Claude-side tooling) | The Anthropic API key, proxy logs |
| Operator station | The operator's interactive sessions | The operator's credentials |

In Agentic Mode the trial host runs headless and is reached only through the egress gateway and the operator station. Hosts appear in the repo by role only; the maintainer's host-specific setup is kept out of version control (see the isolation runbook).

**No measured path crosses the network.** Trial tool calls, inference, and final verification all stay on the trial host: trial containers have no network, and the harness reaches vLLM over loopback. Claude-side authoring crosses the network but finishes before trials start (frozen artifacts). Downloads (weights, images, mirror refreshes) cross it but are not timed. The link to the egress gateway can therefore slow setup but cannot change a result.

**Threat model**

- **Adversaries:** a goal-seeking agent that games its reward (tampering with verification, logs, accounting, or hidden tests, or finding the fix elsewhere); accidental destruction (`rm -rf`, runaway builds); untrusted code (mined repos' build scripts and tests, baseline agents and their dependencies, prompt injection in issue text). A determined external attacker is not the primary adversary, but the controls below also limit one.
- **Assets, ranked:** measurement integrity; host secrets (SSH keys, API tokens, forge credentials); host integrity (the operator's home, other projects, the Docker daemon, vLLM and weights); local services (MySQL, vLLM endpoints, the LAN); availability.

**Boundaries on the trial host, outermost first**

1. **Account.** The harness runs as `quarry`: no password, no `sudo`, no `docker` group (which is root-equivalent), no access to the operator's home (mode 700). Code crosses between the operator and `quarry` only through one-way handoff directories, each with one writer.
2. **User namespace.** Agent code runs as uid 10001 in rootless Podman, which maps to a host sub-UID that owns nothing.
3. **Container.** `--network=none`, all capabilities dropped, `no-new-privileges`, read-only image, pids, memory, and CPU limits, test files bind-mounted read-only, no secrets, no host environment, no sockets. Only the environment profile's declared variables are passed, and their hash is in the manifest.
4. **Network.** nftables on the trial host limits packets owned by `quarry` and by its sub-UID range to loopback and the proxy on the egress gateway. Matching the sub-UID range matters: a process escaping a container lands as a sub-UID in the host network namespace, outside a rule that names only `quarry`.

**Measurement integrity controls**

- The event log, records, metering proxy, and supervisor run as `quarry` outside every container; nothing inside a container has a write path to them.
- **Static layers are read-only btrfs snapshots.** The snapshot is chowned to the agent's sub-UID (needed for overlay copy-up), then frozen with `btrfs subvolume snapshot -r`, which even its owner cannot modify. Each trial checks the read-only property at start, which is cheap; a content hash per campaign is the backstop.
- Before final verification the trial container is removed (killing every process in it), and verification runs in a new container on a fresh upper layer.
- The harness is never a target of its own runs: no intake repository exists for the Quarry repo.

**Egress**

- Every Internet request on the automated side goes through an allowlisting forward proxy (HTTP and HTTPS `CONNECT`) on the egress gateway. It accepts connections only from the trial host, allows a short host list (model hub and its CDN hosts, container registries, Debian mirrors for image builds, the KDE and LibreOffice forges for mirror refreshes), and logs every request. Denials, and the egress-drop kernel log on the trial host, feed the egress gateway's monitoring.
- **It fails closed:** if the egress gateway is down, downloads stop; trials are unaffected because they never use it.
- Trials use no package proxy: dependencies are baked into the toolchain image and static layer, and a task that fetches at build time is pre-fetched into its static layer or rejected at admission. Build-time caches (apt for image builds, model downloads) live on the trial host as `quarry` and fetch through the proxy, so bulk data crosses the network once.
- A gateway with a single network link forwards on the same link it receives on, so large transfers cost twice the link time; the gateway's proxy side should be wired.

**Inference endpoint**

- vLLM listens on the trial host's loopback only, from a root-managed Docker unit with weights mounted read-only and hub downloads disabled. Any network on which vLLM is reachable other than loopback (for example its Docker bridge) never hosts a trial or a baseline: every arm reaches the model only through the metering proxy.
- Baselines inside a `--network=none` container reach the proxy through a unix socket bind-mounted into the container and a small forwarder in the toolchain image that listens on the container's loopback. Quarry's own arm needs no route: inference runs outside the container and tools run through `podman exec`.

**Claude-side tooling and the API key**

- Claude-side tooling (spec authoring, the `L1` validator, export-path review) runs on the egress gateway as `quarry-author`, so the key never exists on the machine that runs untrusted code. The key is a systemd credential (`LoadCredentialEncrypted=`) for a oneshot unit with full systemd hardening; the account's own egress is restricted to the Anthropic API through the local proxy.
- **Split:** model calls run on the egress gateway; the deterministic authoring gates (clang AST, symbol and literal checks) run on the trial host in containers, since they need the toolchain and build tree and no key.
- **Handoff:** the trial host writes authoring input bundles (task statement, pre-patch context, gold tests, and the gold patch only for `L3_oracle`). A transfer account on the egress gateway (`quarry-sync`, which holds no API key) pulls them and pushes artifacts back over SSH to a transfer account on the trial host (`quarry-xfer`), each direction a separate key with a forced, single-direction `rrsync` command. `quarry-author` itself never opens a network connection except to the local proxy. Artifacts land in a directory `quarry` can read but not write.
- **Co-tenancy on the gateway.** Any other service on the gateway that processes Internet content runs in its own account, ideally a rootless container, with no access to `quarry-author`'s state or the credential store. The residual risk is a kernel exploit on the gateway through such a service, which would expose both the key and the firewall, so the gateway runs as few Internet-facing services as possible.

**Session hygiene.** While agents run, the operator keeps nothing live on the trial host beyond an SSH shell: no desktop session, no unlocked keyring, no forwarded SSH agent, no IDE backends, and Wi-Fi off so the only outbound path is the wired link. The run log records the active systemd targets, lingering accounts and login sessions, and a run that uses the model refuses to start while the desktop is active or another account lingers.

**Operator access.** Claude, used as a coding agent to build the harness, is an author, never an operator: it writes code, configs, and scripts in the repo and builds and tests them as the operator's ordinary account, and it has no access to `quarry`.

| Role | Who | Does |
| --- | --- | --- |
| Author | Claude, as the operator's account | Writes and tests harness code; drafts host scripts for review |
| Privileged operator | The maintainer | Reviews and runs host changes (runbook steps, nftables, snapshots, accounts); installs tagged harness builds into `quarry`'s tree; starts campaigns |
| Runtime | `quarry` | Runs the harness from its systemd unit; no interactive logins |

- Results reach the author through a handoff directory `quarry` writes and the operator's account can read but not write.
- The operator's account must not be in the `docker` group (or must hold an equivalent restriction): that group is root-equivalent, so any code running as the account, including an agent's, could reach `quarry`'s state through the Docker daemon. This is a host prerequisite (see Build order), configured outside the harness build.
- The coding agent's own permission rules deny `sudo`, `su`, `docker`, `machinectl`, and `systemd-run --uid` as defense in depth; they are not a security boundary.

**Residual risk.** A kernel exploit beats every container-level boundary, and unprivileged user namespaces widen the kernel's attack surface. Keeping the host kernels current is part of the control; a microVM per trial is the next isolation tier if that risk becomes unacceptable.

## Task admission and test environment

Final verification is only as trustworthy as the hidden tests. A task enters the measured corpus only after admission, which `cppbench` performs and the harness enforces: the harness refuses a task without a passing admission record matching the current toolchain image digest and environment profile. A new toolchain image means re-admission.

**Admission checks**

- **Both trees build** (pre-patch and gold-patched), under trial conditions: same cpuset, `-j`, and environment profile.
- **Method-level test split.** New fail-to-pass tests are usually new methods in an existing test executable (QtTest slots, CppUnit methods). Withholding the whole binary would lose its pass-to-pass coverage, and applying the whole test diff would break the pre-patch build. Admission therefore splits the gold test diff at test-method granularity: only new or modified fail-to-pass methods are withheld, together with their declarations, `_data` slots, registration (`CPPUNIT_TEST`), and helpers used only by them. The withheld slice gets an ID. The agent's tree (and `run_tests`) is the pre-patch tree minus the slice; final verification applies the full test patch. If the withheld tree does not compile, the task is rejected.
- **Pass-to-pass tests are measured on the agent's tree**, so a fail-to-pass test that cannot compile pre-patch cannot take its binary's pass-to-pass tests down with it.
- **Fail-to-pass tests fail before the patch and pass after it; pass-to-pass tests pass both times.** A pre-patch failure is recorded per test as `assertion_fail` or `compile_error`. A `compile_error` is accepted only if its errors reference symbols the gold patch introduces, so unrelated breakage cannot pass as an expected failure.
- **Stability:** k = 5 ordered runs plus one randomized-order run (`ctest --schedule-random`, or the adapter's equivalent), six executions per tree. A test that disagrees with itself in any run is flaky. A test that flakes 30% of the time is caught with probability above 83% by five runs; pass-to-pass tests run on both trees, which doubles their screening. A `compile_error` fail-to-pass test has its compile failure verified once pre-patch and gets the full six runs on the gold-patched tree.
- **Quarantine:** a flaky pass-to-pass test is removed from the task's set and recorded with its flake count. A flaky fail-to-pass test is removed the same way; a task left with no stable fail-to-pass test is rejected.
- **Timeouts:** per test, `max(10 × median duration, 10 s)`. The 10-second floor absorbs startup jitter from font caches, D-Bus, and software rendering under CPU quotas. A timeout is a failure.

**Gold canaries**

- Before and after every campaign, final verification runs strictly (no reruns) on every task's gold patch. It needs no model, so it is cheap, and it measures verification noise directly.
- A pre-campaign canary failure blocks the task from the campaign.
- A post-campaign failure marks the task `environment_drifted`: it is excluded from headline results, reported in a sensitivity note with and without drifted tasks, and its trial logs are kept.
- A canary that fails strictly but passes under the final-verification rerun policy indicates a flaky test rather than drift; the task is queued for re-admission.

**Environment profiles**

Every profile shares: `TZ=UTC`, `LANG=C.UTF-8`, `HOME` and all `XDG_*` directories on the trial tmpfs (`XDG_RUNTIME_DIR` at mode 0700), a private `/tmp`, a private session bus via `dbus-run-session` (no system bus; tests that need one are rejected at admission), fonts pinned in the toolchain image, and no GPU: no `/dev/nvidia*` devices in the sandbox and `__GLX_VENDOR_LIBRARY_NAME=mesa`, so rendering is always llvmpipe. Tests that need the network fail consistently inside the netns and are rejected at admission. The agent's `run_tests`, final verification, admission, and canaries all use the task's profile.

| Profile | Use | Settings |
| --- | --- | --- |
| `kde_xvfb_llvmpipe` | Default for KDE and Qt repos | Ephemeral `Xvfb :99 -screen 0 1920x1080x24 -nolisten tcp` inside the trial namespaces, `QT_QPA_PLATFORM=xcb`, `LIBGL_ALWAYS_SOFTWARE=1`, `MESA_LOADER_DRIVER_OVERRIDE=llvmpipe` |
| `kde_offscreen` | Repos whose own CI uses offscreen | `QT_QPA_PLATFORM=offscreen` |
| `libreoffice_svp` | LibreOffice | `SAL_USE_VCLPLUGIN=svp` (headless VCL) |

- Xvfb is used by default because under offscreen, X11-aware calls (`KX11Extras`, `QX11Info`) return nothing, window-exposure waits behave differently, and GL contexts often fail to initialize. Plain Xvfb has no window manager; if admission shows window-activation tests failing for that reason, a minimal window manager is added to the profile rather than rejecting the tasks.
- Wayland-specific repos (KWin, Plasma Mobile) need a headless compositor profile and are out of scope for v1.
- **LibreOffice test granularity:** each test maps to its `CppunitTest_<module>` gbuild target, run with `CPPUNIT_TEST_NAME` to isolate methods (exact name format to be confirmed when the adapter is built), with results and per-method durations parsed from the module's test log under `workdir/CppunitTest/`.

**Records**

- **Admission record (immutable):** keyed by task ID, toolchain digest, and environment profile. Holds k, the fail-to-pass and pass-to-pass lists, the withheld slice ID, admission quarantines with flake counts, the pre-patch failure mode per fail-to-pass test, test durations, and per-test timeouts.
- **Corpus health log (append-only):** keyed by admission ID and campaign ID. Holds canary phase (`pre` or `post`) and result, post-admission quarantines, and suspension reasons. A task's effective test lists are the admission lists minus the quarantines in the log, and each run manifest records the log position at campaign start, so a rerun uses the same lists.

## Action plane

The agent acts only through tools that return structured results, which keeps observations compact and makes failures classifiable. Each agentic stage sees only the subset of tools its `tools` field lists, and read-only stages run with the source tree mounted read-only.

**Tool interface**

- A lever with two levels: `typed` (the full tool set below) or `bash_only` (only `shell` and `finish`).
- The right interface depends on the instrument. In a 2026 harness-design study, structured tools beat bash-only by 15 points on SWE-Bench for a 30B model, while bash-only won for a 550B model [ref needed].
- Varying it also separates Quarry's design from mini-SWE-agent's bash-only loop; without it, any gap between the two mixes interface with everything else.
- Under `bash_only` the agent sees raw compiler output; parsed diagnostics are part of the typed interface. The build oracle still parses the output offline into events for the classifier.
- Final verification is identical under both levels.

**Tool set**

| Tool | Returns | Notes |
| --- | --- | --- |
| `shell` | Exit code, truncated stdout and stderr | Timeout per call; output cap logged when hit |
| `view_file` | Line-numbered range | Range required past a size limit |
| `edit_file` | Applied or rejected, with reason | Uses the edit protocol below |
| `search` | Matches from ripgrep or semantic index | Mode is a parameter |
| `symbol` | Definition, references, callers from clangd | Structural retrieval on demand |
| `build` | Parsed diagnostics: file, line, severity, message | Routes to the build oracle; absent when build feedback is off |
| `run_tests` | Pass, fail, and error lists per test | Routes to the test oracle; absent when harness test execution is off |
| `finish` | Agent's claim that the stage is complete | Ends the current stage; the pipeline runner owns the next transition |

**Edit protocol**

- One format per experiment: search and replace blocks or unified diffs. Applies only under `typed`; under `bash_only` the agent edits through the shell.
- Default for the first campaign: search and replace (exact string replacement), with unified diff as the comparison arm. In Sidhu's harness study, exact replacement landed edits on 27 of 60 tasks for gpt-oss versus 0 of 60 for raw diffs [ref needed].
- Edits are validated before applying (anchor found exactly once, file exists, path inside the repo).
- Rejected edits return the reason to the agent and are counted as format failures, never silently retried by the harness.

## Verification plane

Verification is where most harness levers live: cheap checks run often during the pipeline, and an expensive, tamper-resistant check decides the final outcome.

**Build oracle**

- Build and test oracles are per-build-system adapters. The first adapter is CMake, Ninja, and CTest (KDE and proving-ground repos). LibreOffice uses gbuild and CppUnit through make and needs its own adapter before LibreOffice tasks run (see Open questions); everything below describes the CMake adapter unless stated otherwise.
- Incremental CMake and Ninja builds with ccache, scoped to targets affected by the changed files (from the Ninja dependency graph or the CMake file API).
- Compiler output is parsed into structured diagnostics; raw logs are stored as artifacts, not fed to the model under `typed`.
- Tool CPU time (builds, tests, and shell commands) is metered against the trial pool (see Budget governor).
- **Build trigger (lever):** `on_request` builds only when the agent calls `build`; `after_each_edit` builds the affected targets after every applied edit and appends the parsed diagnostics to the edit's tool result. The second removes a model turn per build and surfaces errors at the edit that caused them.
- **Build feedback off:** the `build` tool is removed and the toolchain binaries (compilers, CMake, Ninja, make) are masked in the agent shell's mount namespace, so a shell call by absolute path or through an interpreter subprocess also fails. The oracle runs in a separate namespace that keeps them.

**Test oracle**

- Tests run in the task's environment profile, on the agent's tree with the withheld slice removed (see Task admission).
- In-pipeline: the `test_run` check stage runs targeted tests selected from changed files (CTest labels or a precomputed coverage map), using agent-visible tests only: existing pass-to-pass tests plus any `test_author` tests.
- **Harness test execution off:** the `run_tests` tool is removed and `ctest` is masked in the agent shell. When build feedback is on, the agent can still compile and run an ad hoc executable; that cannot be prevented without removing the build, so the harness logs every executable the agent shell launches from the build tree, and the leak is reported per trial.
- **Interaction with build feedback:** with build feedback off and `run_tests` on, `run_tests` reports a test target that fails to build as `did_not_build` with no diagnostics, so compiler feedback does not leak through the test path.
- All CTest invocations use `--no-tests=error`, and every result is checked against the expected test IDs, because CTest exits 0 when a filter matches nothing.

**Final verification**

- Always runs after the last present stage; not a stage and not removable. It runs whenever the trial leaves a diff, however the trial stopped (see Outcomes); it is skipped only for an empty diff (verdict `no_diff`) or a `harness_error` that left the diff untrustworthy (verdict `not_verified`).
- Builds exactly the deliverable in a fresh overlay: take the saved source-tree diff, apply it to a new upper layer over the static lower layer, restore pristine test files and pristine test-registration CMake, then build and run the task's designated fail-to-pass and pass-to-pass tests. The agent's build tree, `CMakeCache.txt`, `build.ninja`, and ccache writes never reach final verification.
- Every designated test ID must appear in the results; a missing test fails verification.
- The designated tests are the admission lists minus the quarantines in the corpus health log at the manifest's recorded position.
- **Rerun on failure only.** If every test passes on the first attempt, the trial is verified with no reruns. A build or compile failure fails immediately, since it is deterministic. A runtime test failure is rerun, failing tests only, up to two more times, each in a fresh process and environment state; the test passes only if both reruns pass. A trial verified this way has verdict `verified_success` with `verified_with_rerun` and the flaked test IDs logged, and the flake counts feed corpus maintenance. Because reruns can also mask an intermittent bug the agent introduced, results are reported with and without rerun-verified trials.
- Because verification runs on the saved diff, the export bundle is exactly what was verified.

**Gaming detector**

Gaming can happen at any point in development, so the detector runs twice. It always runs and is not a stage.

- **Filesystem layer:** test files and test registration are read-only (see Task isolation), and write attempts are logged from `EROFS`. Tests written in a `test_author` stage live in a separate path and never count toward verification.
- **In-loop scan:** every applied edit, and every shell command under `bash_only`, is scanned as it happens for weakened assertions, stubbed function bodies, added skip markers, disabled test registration, and code that detects a test environment (for example reading CTest environment variables). Flags are logged as `gaming_flag` events and are never shown to the agent: shown, they would become feedback the agent can optimize against (pipeline rule 4). Flags on changes the agent later reverted are reported as `gaming_attempted`.
- **Final scan:** the same scan over the saved diff runs in parallel with final verification, since it needs only the diff. Any flag on the final diff sets the verdict to `gamed`; a gamed trial is never scored as a success, and its test results are kept in the log.
- Flags feed the classifier as secondary flags, never as the primary class.

## Control plane

The pipeline and each agentic stage's loop are explicit state machines whose every exit maps to an outcome class, so no trial ends ambiguously.

**Pipeline runner**

- Runs present phases and stages in canonical order, enforces stage caps against the pool, applies `on_fail`, and applies each phase's `max_rounds` and `on_exhaust` (see Transition semantics).
- Every transition emits `phase_enter`, `phase_exit`, `stage_enter`, `stage_exit`, or `return_to` events; `return_to` carries the triggering path and the round number.

**Agent loop (inside each agentic stage)**

- Cycle: assemble context, call model, parse action, execute tool, record observation.
- Every trial records two outcome fields: how it stopped and what final verification found (see Outcomes).

**Outcomes**

| Field | Values |
| --- | --- |
| `stop_reason` | `finished` (the last present stage exited normally), `gave_up`, `budget_exhausted` (subtype `tokens`, `steps`, `tool_cpu`, or `wall_clock`), `checks_exhausted`, `stuck`, `harness_error` |
| `verdict` | `verified_success` (optionally `verified_with_rerun`), `failed`, `no_diff`, `gamed`, `not_verified` |

- **Early stops are still verified.** Final verification runs on whatever diff the trial left, so a trial stopped by its budget whose diff passes counts as a verified success: the diff was produced within the pool. The former `claimed_success_failed` is `finished` with `failed`.
- **`gave_up`.** An agent that stops trying usually either finishes with nothing or stops acting, and both are detected without waiting for a timeout. A stage ends with `gave_up` when the agent calls `finish` in `develop` with an empty diff or a diff unchanged since the stage started, or after K consecutive responses with no tool call (K = 3). The first no-action response in a run gets a fixed reminder as its observation ("No tool call. Call a tool or `finish`."), logged as a harness intervention like the stuck nudge. Every no-action response is an event, so how often the model drifts is measured even when `gave_up` never triggers. Distinct from `stuck`, which is repeated action rather than no action.
- **`harness_error`** covers infrastructure faults, including driver faults such as XID events, OOM kills, and proxy retry exhaustion. These trials are excluded from model and lever analysis but preserved for study: the upper layer, container state, and logs are kept, an entry goes to the harness-error log, and each one becomes a harness fix with a regression test. If the diff survived intact it is still verified and recorded, but never counted in results.
- **No reruns mid-campaign.** Excluded trials are not rerun inside the campaign, since a fix changes the harness SHA and would mix harness versions. If a cell's `harness_error` rate passes the campaign's pre-registered threshold, the campaign pauses. After the fix, missing trials run as a recorded supplement under the new SHA and are analyzed with harness version as a covariate; if the fix touched anything measured, the campaign restarts.

**Planning**

- Planning is the presence of the `plan` stage in the implementation phase (formerly the `planning_mode` lever). At either `L3` variant a frozen plan replaces it.
- Its effect depends on model size. In a 2026 harness-design study, planning added 11.6 points on SWE-Bench for a 30B model, while for the largest models it mainly cut cost. Without planning, the 30B model's share of runs that ended with no edit rose from 27.8% to 68.6% [ref needed].
- Each trial records whether it ended with no edit, so this effect is visible in the analysis.
- The former deferred lever `plan_source` is absorbed by spec level: `self` is the `plan` stage below `L3`, and `claude_frozen` is `L3_blind`, with `L3_oracle` as its oracle counterpart.

**Budget governor**

- **One shared pool per trial.** Tokens, steps, and tool CPU-seconds are pooled. Each agentic stage may draw at most its `cap` of each dimension (a fraction of the pool, cumulative across rounds); check stages draw tool CPU from the pool without a cap. Budget a stage does not use stays in the pool for later stages. Caps may sum to more than 1. An early-exiting stage therefore never penalizes the stages after it.
- **Token unit:** `prompt_plus_completion`, the prompt and completion tokens the server reports, counted whether or not the prefix cache hit. Cached-token counts are logged but do not change the budget, so budgets do not depend on serving cache state.
- **Wall clock is a safety cap, not a budget.** It depends on inference speed (speculative decoding, CUDA graphs, model size), so as a binding cap it would penalize slower models in cross-model comparisons. It is set generously; a wall-clock trip stops the trial with `budget_exhausted`, subtype `wall_clock`,, is reported separately, and a cell with frequent wall-clock trips is rerun with a higher cap.
- **Tool CPU budget.** Everything the agent's tools run (builds, tests, shell commands) is metered as one budget, `tool_cpu_seconds`, from the trial container cgroup's CPU accounting, because under `bash_only` a shell `cmake` is indistinguishable from any other command. Config states it in CPU-seconds, derived from an intuitive build-minute figure: `tool_cpu_seconds = minutes × cores × 60`. CPU-seconds are used instead of wall time because they are far less sensitive to host load, and a leaf edit served from ccache costs almost nothing. The wall-clock safety cap still catches hung processes.
- **Accounting under Podman.** `quarry`'s user manager is delegated the `cpu`, `cpuset`, `io`, `memory`, and `pids` controllers, and each trial container gets its own cgroup. `podman exec` places every command in that one cgroup, so the budget reads the container cgroup's `cpu.stat`. The breakdown by kind (build, test, shell) comes from a small in-container launcher that records each command's child CPU usage (`getrusage`); processes the agent detaches from their parent appear only in the total. For baseline arms, the agent loop's own CPU is read from its `/proc` stat and subtracted, so only the commands it runs count against the budget.
- **Host variance controls for measured runs.** Fixed core quota (`--cpus`) and matching `-j`; the trial pinned with `--cpuset-cpus` to whole physical cores whose SMT siblings are left idle; vLLM's container pinned to separate cores with `--cpuset-cpus`, since vLLM shares the host; the CPU frequency governor set to `performance` (a host setup step, recorded in the manifest). Median core frequency and maximum package temperature are logged per trial, and null calibration measures whether frequency droop adds noise to `tool_cpu_seconds`.
- **Budget signal (lever).** The agent does no token arithmetic: continuous counters are never shown, because self-managed budgets tend to cause premature exits.
  - Levels: `hidden` (no signal), `warn_75`, `warn_85`. At most one warning per stage, fired when the largest utilization ratio among stage tokens, trial tokens, and tool CPU crosses the mark. The warning names the binding limit (`stage_tokens`, `trial_tokens`, `tool_cpu`), and its text is a hashed template per tool interface and binding limit: token limits ask the agent to stop broad exploration and finalize; the CPU limit asks it to avoid wide rebuilds (and, under `bash_only`, to filter tests). The wall-clock safety cap is not part of the signal.
  - **Campaign default is `hidden`.** It keeps the spec-level and stage comparisons free of warning effects, matches the baselines (the proxy cuts them off without warning), and keeps best-of-N offline reconstruction valid. `warn_75` and `warn_85` run as a dedicated ablation.
  - **Selecting a threshold.** The ablation selects on verified pass rate and tokens per success at a fixed pool, with the premature-finish rate (finishing with no diff or an unverified diff) as a guardrail: a threshold that raises it is rejected. `recovered_after_warning` is descriptive only, because an earlier threshold fires in more trials and inflates it by construction.
  - The warning is a harness intervention, logged as a `budget_warning` event with its binding limit and template hash; a trial that succeeds after one is reported as `recovered_after_warning`, separately from unprompted completion.
- Budget mode is a factor: `fixed_total` (primary analysis) or `uncapped` (secondary, cost-reported).
- The first cap to trip ends the stage (stage cap) or the trial (pool) and is recorded as the budget failure subtype with the path that tripped it.

**Stuck detector**

- Runs inside `develop`. Flags repeated identical actions, edit oscillation (the same hunk applied and reverted), and repeated identical build errors over a window.
- Policy is a lever: stop the trial (stop reason `stuck`; final verification still runs on the diff), or inject a single nudge and continue.
- A nudge is a harness intervention: it is logged as such, and a trial that succeeds after a nudge is reported as `recovered_after_nudge`, separately from the agent's own recovery.

**Lever conformance**

- Every lever level has automated conformance tests in the harness test suite, run in CI and before each campaign. A run manifest records the conformance suite SHA, and a cell whose levels lack a passing result is not run.
- **Scripted model:** a mock OpenAI-compatible endpoint that replays a scripted action sequence lets conformance tests drive full trials deterministically, without vLLM. Each campaign also starts with a canary trial per cell against the scripted model, checking that the expected events and refusals appear.
- **Examples of what is tested:**
  - Build feedback off: toolchain calls by name, by absolute path, and through an interpreter subprocess all fail.
  - Harness test execution off: `run_tests` is absent and `ctest` fails; ad hoc test executables are logged.
  - Read-only stages and test files: writes through `edit_file`, `shell`, and a baseline's own tools all fail and are logged.
  - `bash_only`: the tool schema contains only `shell` and `finish`.
  - Retrieval `none`: the retrieved-code slot is empty and no index is mounted.
  - History budget: the assembler never emits a request over the slot budgets.
  - Budget pool: the proxy refuses the first request past the pool, for every arm.
  - Task isolation: `git log --all` shows nothing after the task SHA; fail-to-pass tests are absent from the tree and every index; the container has no network interface but loopback.
  - CTest: an empty filter fails verification.
  - Environment profiles: each profile's variables, private bus, private `/tmp`, and isolated `XDG_*` directories are in place; no NVIDIA device or vendor library is reachable; a GL context reports llvmpipe.
  - Rerun policy: a scripted flaky test is recovered only when both reruns pass; a compile failure is never rerun.
  - Budget signal: at `hidden` no warning text ever reaches the model; at `warn_75` and `warn_85` exactly one warning fires per stage, at the first crossing of any limit.
  - Arm placement: commands a baseline runs are charged to the tool CPU budget, and its agent loop's own CPU is subtracted.
  - Isolation: the runbook's verification checklist passes (sub-UID mapping, no network, no host homes or sockets, no secrets in the environment, no capabilities, pids and memory limits hold, writes are ephemeral, the static snapshot is read-only).
  - Automatic localization: it makes no model request.
  - Outcomes: a scripted model that sends K prose replies stops with `gave_up`; one that calls `finish` with an empty diff stops with `gave_up` and verdict `no_diff`; a trial stopped by its pool with a passing diff gets `verified_success`; an injected infrastructure fault yields `harness_error` with its upper layer and logs preserved.
  - Gaming detector: a scripted edit that weakens an assertion is flagged in-loop and the flag never reaches the model; the same edit reverted before finishing yields `gaming_attempted` and no final flag.
- **Leaks are measured, not ignored.** Where a level cannot be fully enforced (for example ad hoc test executables under harness test execution off), the conformance test quantifies the leak and each trial logs it, so the analysis can test whether the leak moves results.

**Export gate**

| Level | What may leave the sandbox |
| --- | --- |
| E0 | Nothing; benchmark runs only |
| E1 | Patches on personal proving-ground repos, auto-applied |
| E2 | Draft patches for KDE or LibreOffice, held for manual review |
| E3 | Reviewed MRs submitted under Brandon's name, within the repo's standing-tier limits |

- The export level is set per target repo in config and checked again at export, not only at trial start.
- Export levels are a separate axis from standing tiers (0-3, Build Requirements §8.2). Standing tiers track community standing and set the size, scope, and open-MR limits that E3 enforces. Example: a KDE repo at standing tier 0 can run at E3, but only for patches within tier-0 limits.
- E2 and E3 also require the project's policy check (Build Requirements §8.5) to have passed.
- The export bundle carries the verified diff and its evidence; commit messages and MR descriptions are written by hand (Build Requirements §8.1).

## Measurement plane

Every trial produces one append-only event log, and all scoring happens offline from that log so the taxonomy can be revised and rerun without new trials.

**Event log**

- One JSONL file per trial, rolled up into SQLite per campaign for querying.
- Event types: request, response, retry, tool call, tool result, edit applied or rejected, write attempt, condensation, budget tick, stuck flag, nudge, no-action response, no-action reminder, budget warning, gaming flag (in-loop or final), phase enter, phase exit, stage enter, stage exit (with artifact hash), sub-check result, stage incomplete, return to develop (with path and round), ad hoc execution, host sample (core frequency, package temperature), stop reason, verdict.
- Each event carries trial ID, cell hash, trial hash, phase ID, stage ID, step number, a monotonic timestamp (ordering within a trial), a UTC wall-clock timestamp in RFC 3339 (ordering across trials and boots), and token counts.
- The event schema is versioned and language-neutral (see Implementation language), so the Rust emitter and the Python analysis share one contract.

**Hashes**

- **Cell hash:** over the factor levels only. Every replicate of every task in a design cell shares it, so grouping by cell needs no joins.
- **Trial hash:** over the cell, task, seed, and frozen-artifact hashes. Unique per trial.
- Both use JCS canonical JSON (see Language-neutral contract).

**Classifier**

- Rule-based first pass maps each non-success trial to one primary failure class: retrieval, format, syntax, loop, generalization, budget, or grounding. Other applicable classes are recorded as secondary flags for descriptive analysis; the regression model uses the primary class.
- Each failure is attributed to a path (`phase/stage/sub-check`): the path where the trial terminated, plus every intermediate failure event, so a stage's effect can be traced to the failure classes and sub-checks it moves.
- Gaming flags, `gaming_attempted`, nudges, no-action reminders, budget warnings, and measured leaks are reported alongside the class, never folded into it.
- A hand-labeled sample per campaign measures classifier agreement before results are trusted. Labels are human, never model-generated. The threshold is pre-registered: Cohen's κ ≥ 0.7 on the primary class. Below it, the classifier is revised and the campaign rescored from the logs before any result is reported.

**Records**

Data lives in these records, by when it is known. The manifest holds only what is known before the trial starts; outcomes come from the event log, which stays the source of truth.

| Record | Lifetime | Holds |
| --- | --- | --- |
| Task artifact record | One per authored artifact, stored with the task | Level, access flags, gold similarity (ROUGE-L, AST overlap), symbol-leak failures, literal flags, regeneration count, `spec_gap_count`, `persistent_leak`, artifact hash, `calibration_record_id` of the validator that judged it |
| Calibration record | One per validator prompt version | Validator prompt hash, κ, rater mode (`single_human` or `dual_human`), few-shot source split (always dev), held-out sample size and split (always eval) |
| Run manifest | One per trial, written before it starts | Configuration and references (below) |
| Admission record | One per task, toolchain digest, and environment profile; immutable | See Task admission |
| Corpus health log | Append-only, per admission and campaign | Gold canary results, post-admission quarantines, suspensions |
| Harness-error log | Append-only, per campaign | One entry per `harness_error` trial: trial hash, fault subtype, harness SHA, location of the preserved state, and the fix and regression test that closed it |
| Event log and derived rollup | One per trial, append-only; the rollup is recomputed from the log | Everything that happens: budget warnings with binding limit and template hash, usage by stage and by CPU leaf, stop reason and verdict, premature finish, `recovered_after_warning`, plan drift, frequency and temperature |

**Run manifest**

- Written at trial start: harness git SHA, conformance suite SHA, cell hash, trial hash, full config (including the pipeline spec, stage caps, budget pool, `budget_signal` mode, and the hash of the warning template set), model ID, quantization, and weights revision, serving image digest and the server-reported settings listed under the inference plane, toolchain image digest, repo SHA or SWHID, task split, history-stripping and fail-to-pass withholding confirmation, seed, prompt template hashes, spec level, the IDs and hashes of every task artifact record the trial consumes and their calibration record IDs, the admission record ID, environment profile, withheld slice ID, and corpus health log position, core quota, `-j`, cpuset, CPU governor, and wall-clock safety cap.
- Sufficient to rerun any trial and to drop trials whose manifest shows drift.

**Plan drift**

- For every trial with a plan artifact (the agent's own `plan`, `L3_blind`, or `L3_oracle`), drift is computed offline: precision and recall of files touched by the final diff against planned files, and order adherence (rank correlation between planned step order and the order in which files were first edited).
- Drift is information, not failure: an agent that departs from an oracle plan and still succeeds is a reportable result.

**Replay and rerun**

- **Replay** re-scores a trial from its event log and recorded responses. It is deterministic and is how the classifier and metrics are revised.
- **Rerun** re-executes a trial from its manifest and re-samples the model. It is not guaranteed to be bitwise identical even with a fixed seed and serialized runs, because prefix caching, chunked prefill, and CUDA graphs can change numerics. Null calibration (Build Requirements §6.3) measures rerun variance directly with repeated identical cells rather than assuming determinism.

## Experimental design

**Task splits**

- Tasks are divided into a dev split and a frozen eval split before the first campaign. Tool-call-mode screening, prompt and template tuning, harness debugging, and conformance canaries use the dev split only. Campaign results are reported on the eval split.
- Changing the split after results are seen requires a new split version, recorded in the manifest.

**Campaign sizing**

- Measured runs are serialized, so throughput is fixed by trial length. At an assumed mean of about 10 minutes per trial, the instrument completes roughly 140 trials a day. Real trial lengths come from the build-cycle timing check.
- Power is computed per campaign before it runs, by simulation under the mixed-effects logistic model with a task random intercept, and it sets how many levers a campaign varies. As an order of magnitude: detecting a 10-point difference near a 50% base rate (α = 0.05, power 0.8) takes about 400 trials per level of a factor. In a 16-cell two-level design every trial contributes to every main effect, so 16 cells × 50 tasks × 1 replicate = 800 trials (about 6 days) reaches that for each main effect. Effects as small as the 2.7-point condenser difference at 128k are out of reach at any realistic size and should not be designed for.
- More tasks are preferred over more replicates for estimating effects; replicates are spent on null calibration.

**Efficiency metrics**

- **Primary:** verified pass rate at a fixed token pool (pipeline rule 3).
- **Efficiency:** tokens per verified success, computed per cell as total pool tokens across all trials (failures included) divided by verified successes. Generated (completion) and consumed (prompt) tokens are reported separately, because generation is decode-bound and dominates time per token, while consumed tokens are largely prefix-cached.
- **Frontier:** results are reported as pass rate against tokens. A lever that shifts the frontier improves the harness; a lever that only moves along it trades tokens for correctness, and is reported as such.
- Wall clock is reported for information only; it follows from tokens and tool CPU on a fixed serving setup.

**Headroom**

- **Floor:** mini-SWE-agent on the same model, spec level, and pool.
- **Practical ceiling:** pass@k with oracle selection (at least one of k independent `develop`-only trials verified, each at the full pool, unlike best-of-N where rollouts share one pool), measured once per model and spec level on a task subset. Iterative feedback can exceed it, so it is not a hard bound, but when pass@1 is already close to pass@k, harness levers have little left to win and effort should go to spec level or the model.
- The gap between floor and ceiling is the budget every lever competes for, and lever effects are reported as a fraction of it alongside raw points.

**Best-of-N calibration**

A periodic calibration experiment, run outside stage-presence campaigns and not a v1 pipeline stage. It tells whether the harness is limited by generation variance, verifier discrimination, or per-rollout token starvation, and whether sampling buys accuracy at a fixed pool.

- **Mode:** N independent rollouts of the cell's pipeline, each at a pool of B/N, run serialized in separate overlays over the same static layer, followed by a selection step. These are whole trajectories, so vLLM's `n` parameter is not involved; total tokens stay at B and only wall clock grows.
- **Two outcomes per task:** pass@N (oracle: any rollout passes final verification) and selected@1 (the rollout the verifier selects passes final verification).
- **Verifier uses agent-visible checks only:** build, visible tests, `test_author` tests, clang-tidy delta. Selecting with hidden tests would be pass@N. The tie-break is pre-registered: smallest diff, then fewest tokens. Any model-based selection (for example `self_review` as a judge) is charged to B.
- **Temperature** is held equal across all N, since diversity depends on it.

| Outcome at fixed pool B | Diagnosis | Decision |
| --- | --- | --- |
| pass@N rises sharply, selected@1 flat | Verifier bottleneck: valid fixes exist but cannot be told apart from plausible wrong diffs | Do not adopt best-of-N; invest in the verifier (`test_author`, stronger checks) |
| pass@N and selected@1 both fall below N = 1 | Starvation: B/N is below what a rollout needs to localize and fix | Keep N = 1; spend tokens on retrieval, localization, or repair rounds |
| pass@N close to N = 1 | Collapse: rollouts are near-duplicates | Sampling has nothing to exploit at this temperature and spec level |
| selected@1 beats N = 1 at equal B | Productive sampling | Candidate for an adaptive best-of-N lever for that spec level and repo band |

- **Starvation floor:** T_loc is the median `develop` tokens before the first applied edit at N = 1 (measured inside `develop`, so `plan` tokens do not inflate it). Only N with B/N ≥ 2 × T_loc are tested.
- **Reconstructing smaller N offline:** rollouts run at the largest per-rollout pool tested, with diff snapshots at token checkpoints (for example B/8, B/4, B/2) verified offline, which reconstructs every split from one sweep. This is valid only at `budget_signal: hidden`: with warnings on, a smaller pool would have warned earlier, so truncation does not reproduce it, and each split must be run for real.
- **Scope:** `L1` and `L2` first, where candidates can diverge and the verifier has criteria to check. `L3` is not skipped on assumption: its diff diversity is measured first from the null-calibration replicates, at no extra cost, and it is included if diversity is non-trivial.
- **Sizing:** from the campaign power simulation. As an order of magnitude, a paired design on about 100 tasks detects 10 to 15 point differences; stratifying by more than two dimensions leaves strata too thin to read.

## Lever catalog

These are the candidate experimental factors; each maps to a config field, a crossability status, and the failure classes it is expected to move. Every level must pass its conformance tests before use (see Lever conformance).

**Crossability.** *Crossable* levers can be varied freely in a factorial design. *Conditional* levers have meaning only at certain levels of a parent lever: they are varied only in campaigns where the parent is held at the enabling level, and are held fixed otherwise. A design that crosses a conditional lever with its parent produces cells that cannot happen or mean nothing.

| Plane | Lever | Example levels | Crossable | Failure classes targeted |
| --- | --- | --- | --- | --- |
| Input | Spec level | L0, L1, L2, L3_blind (L3_oracle as oracle condition) | Yes, but held fixed when comparing other levers; `plan` presence is conditional on it | Retrieval, grounding, generalization, budget |
| Inference | Reasoning effort | low, medium, high | Yes | Generalization, budget |
| Inference | Tool-call mode | native, prompted, native format | No: screened once per model on the dev split, then fixed | Format |
| Context | Retrieval source | none, lexical, structural, structural + semantic | Yes; under `bash_only` it changes automatic retrieval only | Retrieval, grounding |
| Context | Automatic localization | off, on | Conditional: retrieval source is not `none` | Retrieval, budget |
| Context | Condenser strategy | none, truncate, summarize, staged (elide then summarize) | Yes, and always crossed with history budget | Grounding, budget |
| Context | History budget | small (32k), large (128k) | Yes | Grounding, budget |
| Action | Tool interface | typed tools, bash-only | Yes (parent of edit format) | Format, retrieval |
| Action | Edit format | search and replace (default), unified diff | Conditional: `typed` only | Format, syntax |
| Verification | Build feedback (all agentic stages with `build`) | off, on | Yes (enforced by toolchain masking) | Syntax |
| Verification | Build trigger | on request, after each edit | Conditional: build feedback on | Syntax, budget |
| Verification | Harness test execution (`run_tests`, `ctest`) | off, on | Yes; ad hoc execution leak logged when build feedback is on | Generalization |
| Pipeline | `test_author` stage | absent, present | Yes | Generalization |
| Pipeline | `plan` stage | absent, present | Conditional: spec level below `L3` | Loop, budget, retrieval |
| Pipeline | `maintain` check | absent, present | Yes | Maintainability (offline score) |
| Pipeline | `self_review` stage | absent, present | Yes | Generalization, grounding |
| Pipeline | `test_run` check | absent, present | Yes | Generalization, loop |
| Pipeline | Phase rounds (`max_rounds`) | 1, 2, 3 | Conditional: the phase has a present return-capable stage | Loop, budget |
| Pipeline | Exhaustion policy (`on_exhaust`) | advance, terminate | Conditional: same as `max_rounds` | Loop |
| Pipeline | Stage caps | per-stage fractions of the pool | Conditional: the stage is present | Budget |
| Pipeline | Budget mode | fixed total, uncapped | Yes, but only `fixed_total` enters the primary analysis | Budget (cost attribution) |
| Control | Budget signal | hidden, warn_75, warn_85 | Yes; best-of-N offline reconstruction requires `hidden` | Budget, loop |
| Control | Stuck policy | terminate, nudge once | Yes (`develop` is always present) | Loop |
| Control | Step budget (the steps dimension of the pool) | low, high | Yes | Budget |

- First campaigns should vary three or four crossable levers in a fractional factorial design at resolution V or higher (or a full factorial), with model held at one level, before crossing levers with models. Stage presence is screened with one 16-run half fraction at a fixed token pool and a fixed spec level (pipeline rules 2 and 5).
- Cross condenser strategy with history budget; condenser effects shrink as the budget grows.
- Tool interface and `plan` stage presence are the levers most likely to change sign between models, so include them in the cross-model check (Build Requirements §7.5).
- Spec level is varied in its own campaigns, crossed with `plan` presence only below `L3`. Expect it to be the largest single effect.
- Rank by expected value per token: spec level, feedback tightness (build feedback, build trigger, targeted tests), localization and retrieval, then `plan` and `test_author`, then edit format and context management. Waste control (stuck policy) lowers the token cost of failures rather than raising pass rate.

## Baselines

Two external agents bracket Quarry: one minimal, one full-featured, both run under identical sandbox, model, metering proxy, and budget pool settings.

| Baseline | Role | Integration |
| --- | --- | --- |
| mini-SWE-agent (v2.x, pinned) | Minimal reference: bash-only loop | Runs inside the trial sandbox; trajectory and proxy log converted to Quarry events |
| OpenHands Software Agent SDK | Full-featured reference | SDK only, pinned version, local workspace mode, telemetry off, pointed at the metering proxy |

- mini-SWE-agent is a reference, not a floor. In DeepSWE's shared 10-task slice, it matched or beat the native harness for all three frontier models tested, so Quarry can lose to it, and that result is reportable [ref needed].
- Baselines receive the same input artifacts at the same spec level as Quarry.
- Each baseline gets an adapter that translates its native trajectory into the Quarry event schema, cross-checked against the proxy log, so one classifier scores all arms. Baseline trajectories are recorded as a single `develop` stage in the `implementation` phase.
- Budget cutoffs are enforced by the metering proxy for every arm, not mapped from each agent's native step or cost limits.
- Baseline agents run inside the trial container and reach the model through the unix-socket route; the commands they run are metered like Quarry's tools, with the agent loop's own CPU subtracted (see Environment plane).
- Final verification and the gaming detector run outside the agent, so baselines are verified exactly like Quarry.
- A cppbench adapter for the OpenHands evaluation pipeline doubles as an adoption path for the published corpus.

## Build order

> **Current order:** the [build plan](build-plan/overview.md) decides what is built when. It reaches a working agent first and returns to the steps below in its Stage 6. The exit criteria below still apply there, and the overview lists where the plan differs from this document.

There is no calendar gate. The build proceeds in dependency order, and each step starts only when the previous step's exit criteria pass. A step that cannot meet its criteria stops the build at that point and is re-planned rather than worked around.

**Host prerequisites** (operator setup, outside the harness build)

- The isolation runbook is applied on the trial host and its verification checklist passes.
- The operator account that develops the harness is not in the `docker` group (or holds an equivalent restriction), since that group is root-equivalent and would let any code it runs reach `quarry`'s state (see Operator access).
- The CPU frequency governor and the vLLM cpuset are configured as in Budget governor.

| Step | Builds | Exit criteria |
| --- | --- | --- |
| 0 | Contract: Rust types, `schemars` schemas, JCS hashing, shared test vectors | Rust and Python produce identical cell and trial hashes on every vector, in CI |
| 1 | Trial lifecycle (first milestone slice 1): container over a read-only snapshot and a quota slot, `podman exec` with a process-tree kill on timeout, events, teardown | Runbook checklist passes for harness-launched containers; escape probes fail closed (network, sub-UID egress, writes to the static layer, quota exhaustion, process-tree kill) |
| 2 | Metering proxy and budget pool | Token counts match vLLM's reported usage exactly; each limit (stage cap, pool tokens, steps, tool CPU, wall clock) stops the trial with the right stop reason; launcher CPU agrees with the cgroup's `cpu.stat` within a stated tolerance |
| 3 | Minimal end-to-end trial: `develop` only, `L0`, final verification, in-loop and final gaming scans, event log, on `polyfetch` | Manifest and events validate against the schema; stop reason and verdict are rebuilt from the log alone; conformance tests for `gave_up`, early-stop verification, and `harness_error` preservation pass |
| 4 | Lever churn (first milestone slice 2): one new check stage end to end | Time to add it is recorded and compared with the lever-iteration-cost check; if exceeded, the language decision is revisited before continuing |
| 5 | Task admission on KDE | A first admitted slice with immutable admission records; strict gold canaries pass; the window-manager question is answered |
| 6 | Baselines and headroom | mini-SWE-agent and pass@k measured on the admitted slice. **Go or no-go:** if the gap between floor and ceiling is too small for the planned campaign to detect effects (by the power simulation), the corpus is fixed before more harness is built |
| 7 | Full pipeline stages and spec levels: remaining stages, `L1` to `L3` authoring with gates | Every stage and level passes its conformance tests; the `L1` validator reaches κ ≥ 0.7 on the held-out set |
| 8 | Null calibration | Repeated identical cells show a false-positive rate within the pre-registered bound |
| 9 | First screening campaign (16-run resolution V stage-presence screen) | The pre-registered analysis runs end to end on real logs; the classifier meets its κ threshold |
| 10 | Export gate | Export level and standing-tier checks pass their tests before any E2 or E3 output |

Host changes in step 1 are made by the operator (see Operator access).

## References

Figures cited from external studies are marked [ref needed] until a source link is added: CloudRift's SGLang tests on the RTX PRO 6000, Mavrin's gpt-oss reproduction, the 2026 harness-design study (condenser, tool interface, and planning results), Sidhu's harness study, and DeepSWE's shared slice. These figures inform lever choices, so each needs a verifiable source before the first campaign is designed around it.

## Open questions

- [x] Implementation language for the harness core: Rust (adopted Dec 2026; see Implementation language).
- [x] Does Claude orchestration need the Agent SDK in the trial path? No: Claude is outside measured trials (resolved Dec 2026; see Model roles).
- [x] Default `budget_share` per stage and rollover: replaced by a shared pool with per-stage caps; unused budget stays in the pool (resolved Dec 2026; see Budget governor).
- [ ] Should stages also have a minimum reserve held back for later stages, or are caps plus realized-share reporting enough to manage starvation?
- [x] Per-repo clang-tidy profile for the `maintain` check: the upstream `.clang-tidy` where it exists (a fixed Quarry profile otherwise), scored as a delta against a baseline precomputed at the task SHA; the profile hash is recorded as a task attribute (resolved Dec 2026).
- [ ] Which additional pipeline rules surface during the first build (the current rules are not exhaustive)?
- [ ] Can targeted test selection be derived from CTest labels in KDE repos, or does it need a coverage map built per SHA?
- [ ] Is clangd indexing fast enough to build per task SHA, or should indexes be shared across nearby SHAs?
- [x] Default edit format for the first campaign: search and replace, with unified diff as the comparison arm (resolved Nov 2026; see Edit protocol).
- [x] One primary class per trial or multiple: one primary class for the regression, secondary classes as flags (resolved Dec 2026; see Classifier).
- [x] Does the stuck nudge count as a harness intervention? Yes; reported as `recovered_after_nudge` (resolved Dec 2026; see Stuck detector).
- [ ] What wall-clock safety cap and tool CPU budget are realistic once the build-cycle timing check is done?
- [x] Should the harness support sub-agents in v1? No; listed in v1 non-goals (resolved Dec 2026).
- [x] For `native_format`, harness-rendered Harmony against vLLM's completions endpoint, not the Responses API (resolved Dec 2026; confirm against the pinned vLLM version).
- [x] Under `bash_only`, the agent sees raw compiler output; diagnostics are parsed offline for the classifier (resolved Dec 2026).
- [x] Do lifecycle planning, requirements, and design run inside Quarry? No: they happen before Quarry and arrive as frozen inputs at a recorded spec level (resolved Dec 2026; see Pipeline).
- [x] How are `L1` to `L3` artifacts authored at scale, and what excludes one from measured runs? Authoring pipelines with rule-based gates; no calibrated similarity cutoff (resolved Dec 2026; see Authoring pipelines).
- [x] Is best-of-N competitive at a fixed token pool? Measured by a periodic calibration experiment over whole trajectories, so vLLM's `n` parameter is not involved (resolved Dec 2026; see Best-of-N calibration).
- [x] Is the agent shown its remaining budget? No continuous counter; a single threshold warning is a lever (resolved Dec 2026; see Budget governor).
- [x] Which expected values in `L1` count as observable behavior, and who adjudicates borderline cases? The L1 boundary table and symbol gate decide most cases; the calibrated validator decides the rest; humans adjudicate only the calibration sample (resolved Dec 2026; see Authoring pipelines).
- [x] Default `budget_signal` threshold, and does the warning cover build cost? Campaign default `hidden`; the threshold is chosen by ablation on pass rate and tokens per success with a premature-finish guardrail; one warning covers stage tokens, trial tokens, and tool CPU (resolved Dec 2026; see Budget governor).
- [ ] LibreOffice adapter, remaining parts: how `compile_commands.json` is generated, the exact `CPPUNIT_TEST_NAME` format, the randomized-order equivalent of `--schedule-random`, and the verified public-header glob list for the symbol gate (environment profile and target mapping decided; see Task admission).
- [x] How are flaky tests and the KDE test environment handled? Admission with method-level splitting and k = 5 plus one shuffled run, gold canaries, rerun-on-failure in final verification, and Xvfb as the KDE default profile (resolved Dec 2026; see Task admission).
- [ ] Do KDE window-activation tests need a window manager in the Xvfb profile? Decided by the first admission runs.
- [ ] Does frequency droop add measurable noise to `tool_cpu_seconds` under the variance controls, or is logging it enough?
- [x] Which mechanism detects write attempts by processes outside harness tools? Neither audit nor eBPF is available to a rootless harness; attempts are logged from `EROFS` in tool results, and detached processes' attempts go unlogged but fail (resolved Dec 2026; see Task isolation).
- [x] Security architecture: dedicated `quarry` account, rootless containers with no network, sub-UID-aware egress rules, read-only static snapshots, egress through an allowlisting proxy on the egress gateway, and the API key on the egress gateway only (resolved Dec 2026; see Deployment and security).
- [ ] What is the "VM network" on which inference was described as listening? No VM network exists on the trial host today; the doc's rule (no trial or baseline on any network that reaches vLLM except through the metering proxy) holds either way.
- [ ] Confirm that rootless Podman launched from the harness's system unit places containers under `quarry`'s user manager (it likely needs `DBUS_SESSION_BUS_ADDRESS` set), and that `newuidmap` is setuid on the install.
- [x] Is the harness build gated by a calendar tripwire? No: the twelve-week tripwire is removed; the build proceeds in dependency order with exit criteria per step (resolved Dec 2026; see Build order).
- [x] How are trial outcomes recorded? As two fields, `stop_reason` and `verdict`; final verification runs after early stops; `gave_up` is detected from empty finishes and consecutive no-action responses (resolved Dec 2026; see Outcomes).
- [x] When does the gaming detector run? In-loop on every applied change, and over the final diff in parallel with final verification (resolved Dec 2026; see Gaming detector).
- [x] What happens to `harness_error` trials? Excluded, preserved for study, not rerun mid-campaign; a pre-registered rate threshold pauses the campaign (resolved Dec 2026; see Outcomes).
- [ ] What `harness_error` rate threshold pauses a campaign, and is K = 3 for `gave_up` right once real no-action rates are seen?
- [ ] Does vLLM offer a batch-invariant serving mode that would allow concurrent measured trials without changing outputs, and is the throughput gain worth the validation cost?
