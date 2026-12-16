# mason: the agent

The loop that asks the model, runs the tools it calls and stops at a limit, and the tools it may call.

- `agent_loop.rs`: the loop shared by both kinds of agent. Stops on `finish`, giving up, a budget, being stuck, a stop request or a harness error, and reminds the model when it answers without a tool call.
- `agent.rs` and `tools.rs`: `quarry agent`, which only reads and searches one folder on the host.
- `coding.rs`: the coding tools of a task run (`view_file`, `search`, `edit_file`, `shell`, `build`, `run_tests`, `finish`, and `symbol` for a task that has an index), all inside the container. Every path from the model is untrusted.
- `symbol.rs`: the `symbol` tool, and everything particular to clangd, which starts afresh in the container for each question. `lsp.rs`: the language server protocol it speaks, with caps on size and time, since its answers are untrusted.
- `edit.rs`: applying one edit. `stuck.rs`: noticing the agent repeating itself.
- `prompts/`: the instructions to the model.

**Uses:** `model`, `pit`, `task`, `assay` (the cheating scan during a run), `ledger`.

**Tests:** `cargo test -p mason`.
