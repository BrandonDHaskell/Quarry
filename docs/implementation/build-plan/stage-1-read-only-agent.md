# Stage 1: Read-only agent

**Goal:** Qwen answers questions about code by reading and searching one folder. It can't change files or run commands.

**Status:** Done (PR #5, merged December 11, 2026)

**Needs:** Stage 0 finished, the model server running, and ripgrep installed by the maintainer (`sudo apt install ripgrep`).

**Read first:** "Inference plane", "Action plane", "Outcomes" (under "Control plane") and "Event log" (under "Measurement plane") in the [harness design](../harness-design.md).

## How it works

```text
harness agent --root DIR "question"
  -> send the question and tool list to Qwen
  -> Qwen asks for one or more tools -> harness checks and runs each -> results go back
  -> repeat until Qwen calls `finish` or reaches a limit
```

Each run answers one question. The screen shows one line per tool call, then the answer. The command succeeds only if Qwen called `finish`.

| Tool | Arguments | Result |
|---|---|---|
| `view_file` | Path, optional first and last line | Numbered lines; a range is required for large files |
| `search` | Mode (`text` or `files`), pattern, optional path | `text`: matching lines with file and line number. `files`: matching file names, so Qwen can find its way around |
| `finish` | Answer, citing files and line numbers | Ends the run and prints the answer |

## Starting limits

All are settings, and each run records the ones it used.

| Limit | Value |
|---|---|
| Requests to Qwen per run | 40 |
| Tokens per run, counting the full prompt of each request | 500,000 |
| Time per run | 15 minutes |
| Length of one reply, including reasoning | 16,384 tokens |
| `view_file` | 400 lines or 32 KB per call |
| `search` | 100 results or 32 KB per call, and 10 seconds |

## Work items

**Model client**
- [x] Send tool definitions, and assemble tool calls that arrive in pieces. One reply can hold several calls.
- [x] Add tool calls and results to the message history, keeping Qwen's earlier reasoning.
- [x] Send the temperature, seed and reply length explicitly, instead of relying on the server's defaults.
- [x] Stop waiting if the server goes silent or the run's time is up. Today the client can wait forever.
- [x] Retry connection failures up to three attempts, then stop as `harness_error`.
- [x] Build a scripted fake server, so tests don't need Qwen.

**Tools**
- [x] Add `view_file` and `search`, limited to the chosen folder.
- [x] Cap each result's size and say when text was cut.
- [x] Return unknown tools, bad arguments and failed calls to Qwen as errors, without crashing.
- [x] Handle binary files, invalid text and very long lines.
- [x] Install ripgrep in the GitHub checks.

**Agent loop**
- [x] Add `harness agent`, with the limits above.
- [x] Keep the instructions to Qwen in a file in the repo, not inside the code.
- [x] Remind Qwen after a reply with no tool call; stop as `gave_up` after three in a row.
- [x] Treat a reply cut off by its length limit separately from one with no tool call: tell Qwen it was cut off.
- [x] Stop before a request that wouldn't fit in the model's context.
- [x] Record why each run stopped: `finished`, `gave_up`, `budget_exhausted` (with which limit) or `harness_error`.

**Event log**
- [x] Write one JSONL file per run under `~/.local/state/quarry/runs/`, readable only by its owner. Keep logs until the maintainer deletes them.
- [x] Start with the run's settings: question, folder, model, instructions, limits, sampling settings and harness version.
- [x] Use the design's event names. Give each event a format version, run ID, step, both timestamps and token counts.
- [x] Save each event as it happens, so an interrupted run leaves a usable log.

**Model server start-up** (found in Stage 0)
- [x] `serve-qwen.sh start` removes a stopped `quarry-vllm` container, and refuses if one is running.
- [x] `serve-qwen.sh start` waits until the server answers, or reports that it stopped.
- [x] When the server can't be reached, the harness says it may still be loading.

## Design

- **Modules:** `inference.rs` (requests, streaming, tool-call assembly, retries), `tools.rs` (folder rules, `view_file`, `search`), `agent.rs` (loop, limits, stop reasons), `events.rs` (the log). The instructions to Qwen are `harness/prompts/agent.md`, built into the program; the log records their full text.
- **Fake server:** a test-only thread on `127.0.0.1` that plays back scripted streamed replies, or goes silent, or closes the connection. No new dependency.
- **Time limits:** each request may take at most the run's remaining time (`ureq`'s per-request `timeout_global`). A silent server is caught by `timeout_per_read`, 120 seconds by default, long enough for a long prompt to be read.
- **Retries:** only failures before any reply data arrives are retried, with the same request, after 1 and then 2 seconds. Each retry is an event.
- **Context check:** the model's context size comes from `max_model_len` in `/v1/models`. The next request's size is estimated from the last reported prompt and reply tokens, plus about one token per three bytes of new messages. If it might not fit, the run stops as `budget_exhausted` with subtype `context`.
- **Log location:** `$XDG_STATE_HOME/quarry/runs/`, or `~/.local/state/quarry/runs/`. Folders are created with mode `0700` and each file with `0600`, never overwriting. The run ID is the UTC start time plus the process ID.
- **Interrupts:** no signal handling, which would need a new dependency. Each event is written and flushed as it happens, so a log with no `stop` event is an interrupted run.

## Safety details

- **Folder choice:** refuse `/` or the home folder. Don't choose a folder containing passwords or keys, because file contents go into the log.
- **Paths:** resolve symbolic links before checking that a path is inside the folder.
- **Hidden files:** refuse any path with a part starting with `.`, including `.git`, in both tools. Ripgrep's own protection doesn't apply to a path it's given directly.
- **Special files:** refuse anything that isn't a regular file or folder, such as a pipe or device.
- **Ripgrep:** run it without a shell or inherited environment. Pass the pattern with `-e`, paths after `--`, and use `--no-config`.
- **Screen output:** remove terminal control codes from model text and file contents. Fix this in `harness chat` too.
- **Instructions hidden in files:** a file could try to mislead Qwen. At this stage the worst result is a wrong answer. File text can't imitate the model's main control markers: a test on December 11, 2026 showed the server treats them as ordinary text in tool results.

## Done when

- **Folder limits:** tests show that `../`, absolute paths, symbolic links and hidden paths can't be read, and that a pattern starting with `-` isn't treated as an option.
- **Failures:** tests cover malformed and cut-off tool calls, several calls in one reply, no tool call, oversized results, a silent server and every limit.
- **Answers:** Qwen gets at least eight of ten right on `polyfetch`, from five questions asked twice. One question's answer isn't in the folder, and Qwen must say so.
- **Evidence:** the cited files and lines support each correct answer.
- **Log:** it alone shows each request, tool call, result and stop reason.
- **Nothing changed:** `git status` in `polyfetch` is the same before and after.

The questions and expected answers are written, and approved by the maintainer, before Qwen sees them. They're kept outside `polyfetch`, in [stage-1-questions.md](stage-1-questions.md); Qwen never sees the Quarry repo.

## Results

Run on December 11, 2026 at harness commit `fb1e5de`, with the BF16 model in default mode, high reasoning effort and the starting limits. The questions were approved first, then asked once each and again, one run at a time. A smoke run with a question outside the set came first and was correct.

| Question | Run | Answer | Evidence | Requests | Tokens (prompt + completion) | Seconds |
|---|---|---|---|---|---|---|
| 1. Bounded concurrency | a | correct | supports it | 4 | 13,220 | 10 |
| | b | correct; flags the stale mutex comment | supports it | 5 | 19,741 | 10 |
| 2. Streaming processing | a | correct | supports it | 7 | 38,757 | 16 |
| | b | correct | supports it | 4 | 19,469 | 11 |
| 3. Output order and summary | a | correct | supports it | 5 | 29,577 | 8 |
| | b | correct | supports it | 8 | 74,877 | 14 |
| 4. Exit codes | a | correct | supports it | 5 | 19,248 | 11 |
| | b | correct | supports it | 6 | 21,907 | 8 |
| 5. Not in the folder | a | correct: no C++ tests | supports it | 10 | 35,933 | 11 |
| | b | correct: no C++ tests | supports it | 8 | 33,043 | 14 |

**10 of 10 correct.** Every run ended `finished`. Extra claims were checked against the code too, since a false one would make an answer wrong. All were true. Two point out real mismatches between documentation and code: the C++ client accepts any target line, though the README says a malformed URL exits with 2 (4b), and the README names per-client READMEs that don't exist (5b). Run 3b says `errors` counts records whose status is `error`; the code counts every status other than `ok`. Those are the same, because a record is either `ok` or `error`.

**Log:** each run's log alone shows the settings (with seed and commit), every request, response, tool call, result and the stop reason. All are mode 0600 in a 0700 folder. The answers above were graded from the logs and the printed answer.

**Nothing changed:** `git status` and `HEAD` in `polyfetch` were the same before and after every run.

**What Qwen did:**

- In 1a, 1b and 2a, Qwen first wrote its answer as plain text instead of calling `finish`. The reminder worked each time, so this cost one request per run.
- Two tool errors, both recovered: a `search` call without `mode` (2b), and a 1,003-line file viewed without a line range (3b).
- In question 5, the model searched many terms (10 and 14 searches) before concluding there were no tests, and read Git-ignored CMake output in `clients/cpp/build/` to rule it out. Run 5b correctly said its search skips hidden files, so it couldn't rule out a hidden CI folder.
- Runs used 13,000 to 75,000 tokens and 8 to 16 seconds, far inside the limits.

## Not in this stage

- Editing, running commands and containers
- Finding definitions with clangd (`symbol`) and searching by meaning
- Shortening long histories; a run stops instead
- Follow-up questions within a run (saved for later in the [overview](overview.md#after-all-stages-are-complete))

## Decisions and notes

- **Qwen's tool calls, tested December 11, 2026:** streaming works, as do several calls in one reply and sending results back. When a reply is cut off partway through a call, the server drops the call silently, so it looks like an empty reply.
- **Sampling:** the model's own default temperature is 1.0, so answers vary between runs. That's why each question is asked twice.
- **Ripgrep:** use the installed program, not a Rust library, because Stage 3 will run the same program inside the sandbox.
- **From the Stage 0 review:** the missing read timeout is the "server goes silent" work item above. Separately, Ctrl-C during a reply ends `harness chat` and loses the conversation, because only the line editor handles it. An agent run must instead stop cleanly and save its event log, so give the agent loop its own interrupt handling. *Decided:* no signal handling yet (see Design); a log with no `stop` event marks an interrupted run.
- **Sampling:** the agent sends Qwen4's recommended thinking-mode settings: temperature 1.0, top_p 0.95, top_k 20, min_p 0. The seed is new each run unless `--seed` is given, and is recorded.
- **Harness version:** `build.rs` records the Git commit, with `-dirty` if tracked files had uncommitted changes, and each log's `settings` event carries it.
- **Event names:** the design's names where it has one (`request`, `response`, `retry`, `tool_call`, `tool_result`, `no_action_response`, `no_action_reminder`). Added: `settings` (the run's settings), `model` (the model and its context size), `cut_off_reminder`, `context_check`, and `stop` (the stop reason). A request event holds only the messages added since the last request; the log rebuilds the full conversation from them.
- **Files Git ignores:** `search` in mode `text` skips them, as ripgrep does by default. Mode `files` lists them, because ripgrep treats a glob as an override of its ignore rules, and `view_file` reads them if asked for one by path. They aren't secret in `polyfetch`, so this is allowed; revisit for other folders.
- **Hidden paths in file listings:** the smoke run showed that the same override made mode `files` list hidden paths such as `.git/config` (names only; `view_file` still refused them). Mode `files` now adds `--iglob=!.*` after the model's glob, and ripgrep applies the last matching glob. The harness also drops any listed path with a hidden part. A test tries globs such as `*`, `.git/*` and `{.git,src}/**`.
- **`serve-qwen.sh`, tested December 11, 2026:** a stopped container was replaced and the script waited until the server answered; with the server running, `start` refused and left it alone.
