# ledger: the record

Everything a run leaves behind, and the rules for showing it.

- `events.rs`: the event log, one JSONL file per run, one unbuffered write per event, so a killed run loses at most the event being written. Run IDs and UTC times.
- `record.rs`: exporting a run's files to the maintainer's folder (group-readable, never changing folder modes), private files for the run's own folder, the build's Git commit (from `build.rs`) and the release it came from (`release.txt` beside the binary).
- `screen.rs`: removing control characters from untrusted text (model output, file contents) before it reaches a terminal.

**Uses:** nothing in Quarry. Every other part uses it.

**Tests:** `cargo test -p ledger`.
