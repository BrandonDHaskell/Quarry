# model: talking to the model server

- `inference.rs`: the streaming client for the OpenAI-style API on `127.0.0.1:8000`, with timeouts for the first data and for silence.
- `http.rs`: the small HTTP/1.1 client it uses for the streamed request.
- `replay.rs`: scripted replies from a file, which stand in for the server in checks and tests.
- `chat.rs`: `quarry chat`.
- `lib.rs`: the `Model` trait (the server or a replay) and `Limits`, the limits on one conversation: requests, tokens, time, reply length.

**Uses:** `ledger`.

**Tests:** `cargo test -p model`. No test needs the real server.
