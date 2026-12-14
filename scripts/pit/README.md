# scripts/pit

Scripts of [`pit`](../../crates/pit/README.md), the sandbox. `quarry` runs them from the release folder.

| Script | Does |
|---|---|
| `snapshot.sh` | Turns a Git commit into a read-only btrfs snapshot, and makes each slot's own copy |
| `load-image.sh` | Loads the sandbox image the maintainer saved, and checks its ID |
| `podman-fresh.sh` | Ends `quarry`'s Podman pause process between service runs |
