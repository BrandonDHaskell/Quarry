# Stage 1: Read-only agent

**Goal:** Qwen answers questions about code by reading and searching one folder. It can't change files or run commands.

**Status:** Not started

**Read first:** "Action plane" and "Outcomes" (under "Control plane") in the [harness design](../harness-design.md).

## How it works

```text
harness agent --root DIR "question"
  -> send the question and tool list to Qwen
  -> Qwen asks for a tool -> harness checks and runs it -> result goes back
  -> repeat until Qwen calls `finish` or reaches a limit
```

| Tool | Arguments | Result |
|---|---|---|
| `view_file` | Path, first line, last line | Numbered lines; a range is required for large files |
| `search` | Pattern, optional path | Matches from ripgrep with file and line |
| `finish` | Answer | Ends the run and prints the answer |

## Work items

**Model client**
- [ ] Send tool definitions, and assemble tool calls that arrive in pieces.
- [ ] Add tool calls and tool results to the message history, keeping Qwen's earlier reasoning.
- [ ] Build a scripted fake server so tests don't need Qwen.

**Tools**
- [ ] Add `view_file` and `search`, limited to the chosen folder.
- [ ] Cap each result's size and say when text was cut.
- [ ] Return bad arguments and failed calls to Qwen as errors, without crashing.

**Agent loop**
- [ ] Add `harness agent`, with step, token and time limits.
- [ ] Remind Qwen after a reply with no tool call; stop as `gave_up` after three in a row.
- [ ] Record why each run stopped.
- [ ] Write a JSONL event log for each run, outside the folder the agent can read.

## Safety details

- Resolve paths, including symbolic links, before checking that they're inside the folder.
- Refuse anything that isn't a regular file, such as a pipe or device.
- Run ripgrep directly, without a shell. Pass the pattern with `-e`, paths after `--`, and use `--no-config`.
- Treat hidden files and `.git` as off limits in both tools.
- Remove terminal control codes from model text and file contents before printing them.

## Done when

- Tests show that `../`, absolute paths and symbolic links can't reach outside the folder, and that a pattern starting with `-` isn't treated as an option.
- Tests cover malformed tool calls, no tool call, oversized results and every limit.
- Qwen correctly answers at least four of five questions about `polyfetch`. The questions and expected answers are written before running them.
- The event log alone shows each request, tool call, result and stop reason.

## Details to settle

- Default step, token and time limits.
- Where logs are stored, and how long they're kept. They contain source code and Qwen's reasoning.
- The size limits for files and search results.

## Not in this stage

Editing, running commands, containers, and finding definitions with clangd (`symbol`).

## Decisions and notes

None yet.
