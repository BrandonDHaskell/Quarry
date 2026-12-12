# Quarry

An AI harness geared towards C++ software development.

Quarry runs a local Qwen4 model as a C++ coding agent inside a sandbox, and will later benchmark which harness choices make it better. The harness is written in Rust.

## Status

Early. Qwen4 runs locally, and `harness chat` can talk to it. The agent has no tools yet. The [build plan](docs/implementation/build-plan/overview.md) lists the stages and where each one stands, and the [harness design](docs/implementation/harness-design.md) describes the full system.

## How to run

You need Docker with the NVIDIA Container Toolkit, a GPU with 96 GB of memory (`--trial` mode uses about 76 GiB), the Qwen4-35B-A3B weights, and Rust through [rustup](https://rustup.rs/) (`rust-toolchain.toml` picks the version).

Start the model server. It listens on `127.0.0.1:8000` only, and reads weights from `$QUARRY_MODELS` (default `~/models`):

```bash
scripts/serve-qwen.sh start           # BF16, longest context that fits
scripts/serve-qwen.sh start --trial   # 256K context, less GPU memory
scripts/serve-qwen.sh status          # also: logs, stop
```

Build the harness and chat:

```bash
cargo build --manifest-path harness/Cargo.toml --release --locked
harness/target/release/harness chat --hide-reasoning
```

Run `harness chat --help` for options. In a chat, `/effort LEVEL` changes reasoning effort, `/reset` clears the conversation, and Ctrl-D exits.

## License

[Apache-2.0](LICENSE)
