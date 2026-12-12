# Stage 0: Clean start

**Goal:** get the existing work onto `main`, with checks that stop mistakes from being merged.

**Status:** Done

## What this stage delivers

One PR from `feat/harness-core`, containing:

- the campaign flow and build order, which missed PR #1
- the model server script and chat program
- the build plan and Claude instructions
- the checks and small fixes below

It needs no host changes.

## Work items

**Automatic checks**
- [x] Add `rust-toolchain.toml` at the repo root, pinning the Rust version so GitHub and local results match.
- [x] Add a GitHub Actions workflow for PRs and `main`. Run the formatting, Clippy and test commands from `CLAUDE.md`.
- [x] Check shell scripts with ShellCheck, and check that links between documents work.
- [x] Secure the workflow: use the `pull_request` trigger, read-only access, no secrets, no saved Git credentials, a time limit, and actions pinned by commit.

**Harness package**
- [x] Set `publish = false` and the Apache-2.0 license in `Cargo.toml`, so it can't be published to crates.io by accident.
- [x] Remove encryption (TLS) support from the HTTP library. The harness only talks to the model on the same machine, and this removes many dependencies.

**Public repo**
- [x] Add a short status and "how to run" section to `README.md`.
- [x] Keep a private list of names that must not be published in `docs/implementation/site/`. Check every new file, commit message and author address against it.

**Review and merge**
- [x] Review the chat code and model server script for bugs, and fix what matters. Nobody has reviewed them yet.
- [x] With approval, push `feat/harness-core` and open the PR.
- [x] Maintainer: review and merge with a merge commit, as for PR #1.

**After the first checks have run**
- [x] Maintainer: protect `main` on GitHub. Require a PR and passing checks, and block force pushes and deletion. Don't require an approving review.
- [x] Maintainer: turn on Dependabot alerts.
- [x] Update local `main`.
- [x] With approval, delete the merged branches, locally and on GitHub.

## Done when

- The checks pass on the PR without a model server.
- The PR and its commits contain no private details.
- The maintainer has merged the PR, and local `main` matches GitHub.
- A test PR with a deliberate formatting error fails its checks and GitHub blocks the normal merge (only the admin bypass could override it). It's then closed.
- Chat still works with the merged version.

## Not in this stage

Tools for Qwen, containers, host changes, and the Docker fix.

## Decisions and notes

- **Findings, December 11, 2026:** `main` has no protection on GitHub. Secret scanning and push protection are on; Dependabot alerts are off. Removing TLS support takes the dependency list from 64 to 38, and all tests still pass in a trial copy. A search for known private names in the unpushed work found none.
- **Approving reviews:** GitHub won't require one, because the maintainer can't approve their own PRs.
- **One PR:** the existing work goes in together, because the pieces depend on each other.
- **Dependency count:** with TLS removed, `Cargo.lock` lists 79 packages instead of 118, and `cargo tree` shows 33 normal dependencies instead of 48. The earlier "64 to 38" counted differently; the drop is the same packages.
- **CI uses no third-party actions** besides `actions/checkout`, pinned by commit. The runner image already has rustup and ShellCheck, and `rust-toolchain.toml` makes rustup install the pinned version.
- **Link check is a small offline script** (`scripts/check-links.py`), not `lychee`. It checks relative links between tracked Markdown files, including `#anchors`, and skips web links so results don't depend on other sites. The maintainer approved this.
- **Private names:** the list is `site/private-names.txt`, and `site/check-private.sh` scans the diff against `origin/main`, commit messages, author addresses, tracked files and file names. Run it before every push.
- **Review, December 11, 2026:** fixed three things, with tests where there is logic: a chunk with both `reasoning` and `reasoning_content` failed to parse, empty piped input sent a blank prompt, and reasoning cut off with no answer left its line unterminated. The missing read timeout and Ctrl-C losing the conversation are deferred to Stage 1 and recorded there. `serve-qwen.sh` had no bugs.
- **First CI run, PR #2:** both jobs passed without a model server. The Rust job installed 1.100.1 from `rust-toolchain.toml` and ran 11 tests. ShellCheck 0.9.0 checked `serve-qwen.sh`.
- **Merge, December 12, 2026:** PR #2 merged with a merge commit at `4b4f168`, and local `main` matches it.
- **Protection is a ruleset, not classic branch protection.** The ruleset `main` covers the default branch: a PR is required with no approving reviews, the `rust` and `scripts-and-docs` checks from GitHub Actions must pass, and force pushes and deletion are blocked.
- **Admin bypass, kept on purpose:** the maintainer is the only person on the repo and chose to let admins bypass the ruleset on PRs. It doesn't allow direct pushes to `main`. Reviews aren't the reason to need it, since none are required; it allows deliberately merging past failing checks. The "Done when" check above was reworded to match.
- **Test PR #3:** `rust` failed on the deliberate formatting error, `scripts-and-docs` passed, and GitHub reported the PR as blocked. It was closed and its branch deleted.
- **Dependabot alerts** were turned on through the GitHub API with the maintainer's approval, and showed no open alerts. Automatic security-update PRs stay off.
- **Chat check, December 12, 2026:** the maintainer confirmed `harness chat` works with a release build of the merged `main`.
- **Found after the review, not fixed:** `serve-qwen.sh start` fails if a stopped `quarry-vllm` container is still there; run `stop` first. Also, right after `start`, chat reports "cannot reach the model server" until vLLM finishes loading (`logs` shows when it's ready). Possible fixes: `start` removes a stopped container and waits until the server is ready, and the harness error hints that the server may still be loading.
