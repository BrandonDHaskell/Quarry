# scripts/pit

Scripts of [`pit`](../../crates/pit/README.md), the sandbox. `quarry` runs them from the release folder.

| Script | Does |
|---|---|
| `snapshot.sh` | Turns a Git commit, or a prepared build's archive, into a read-only btrfs snapshot, and makes each slot's own copy |
| `load-image.sh` | Loads the sandbox images the maintainer saved, and checks their IDs |
| `podman-fresh.sh` | Ends `quarry`'s Podman pause process between service runs |
