# Stage 0: Clean start

**Goal:** get the existing work onto `main`, with checks that catch mistakes automatically.

**Status:** Not started

## Work items

- [ ] Add a GitHub Actions workflow that runs formatting, Clippy and tests on each PR, and on `main`.
- [ ] Give the workflow read-only access to the repo and no secrets.
- [ ] Run a check for private details in the files and commits to be pushed.
- [ ] With approval, push `feat/harness-core` and open a PR.
- [ ] The maintainer reviews and merges.

The PR should include the design commit that missed PR #1 (campaign flow and build order), the chat work and these planning documents.

## Done when

- All GitHub checks pass on the PR.
- A deliberate formatting error fails the same commands locally.
- The maintainer has merged the PR, and the next stage branches from the updated `main`.

## Details to settle

- Whether to pin the Rust version in `rust-toolchain.toml`. Recommended: yes, so GitHub and local results match.
- Whether to pin GitHub Actions by commit. Recommended: yes, because this is a public repo.

## Decisions and notes

None yet.
