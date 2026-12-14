# Quarry

An AI harness geared towards C++ software development.

Quarry runs a local Qwen4 model as a C++ coding agent inside a sandbox, and will later benchmark which harness choices make it better. The harness is written in Rust, divided into named parts that [docs/components.md](docs/components.md) describes.

## Status

Early. Qwen4 runs locally. `quarry chat` talks to it, and `quarry agent` lets it answer questions about one folder by reading and searching it, without changing anything. A locked-down sandbox for running commands is built and verified, but the agent doesn't use it yet, so it can't edit code or run commands. The [build plan](docs/implementation/build-plan/overview.md) lists the stages and where each one stands, and the [harness design](docs/implementation/harness-design.md) describes the full system.

## How to run

You need Docker with the NVIDIA Container Toolkit, a GPU with 96 GB of memory (`--trial` mode uses about 76 GiB), the Qwen4-35B-A3B weights, and Rust through [rustup](https://rustup.rs/) (`rust-toolchain.toml` picks the version).

The model server runs as a system service, so using it doesn't need the `docker` group. Its container has no network; a small proxy makes it reachable on `127.0.0.1:8000` only. Install it once, with the folder that holds the weights:

```bash
sudo scripts/bedrock/model-server.sh install ~/models "$USER"
```

Then start it. Starting and stopping use `sudo`, which the install allows without a password for these commands only:

```bash
scripts/serve-qwen.sh start           # BF16, longest context that fits; waits until ready
scripts/serve-qwen.sh start --trial   # 256K context, less GPU memory
scripts/serve-qwen.sh status          # also: logs, stop
```

Build Quarry and chat:

```bash
cargo build --release --locked
target/release/quarry chat --hide-reasoning
```

Run `quarry chat --help` for options. In a chat, `/effort LEVEL` changes reasoning effort, `/reset` clears the conversation, and Ctrl-D exits.

Ask a question about a folder. The agent needs [ripgrep](https://github.com/BurntSushi/ripgrep) (`rg`) on `PATH`:

```bash
target/release/quarry agent --root PATH/TO/PROJECT "How does the client limit concurrency?"
```

The answer goes to standard output, with the files and lines it relies on. Progress and the path of the run's log go to standard error. Each run writes one JSONL log, readable only by you, under `$XDG_STATE_HOME/quarry/runs/` (default `~/.local/state/quarry/runs/`). Run `quarry --help` for the limits you can set.

The sandbox runs one command in a rootless Podman container with no network, over a read-only btrfs snapshot of the source, and saves the changes as a diff. It's meant to run under a separate, locked-down account; [`scripts/bedrock/`](scripts/bedrock/README.md) sets up the host, and `scripts/bedrock/verify.sh` checks it. Run `quarry sandbox --help` for its options.

## License

[Apache-2.0](LICENSE)
