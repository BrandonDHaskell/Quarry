# Stage 5: LibreOffice

**Goal:** Qwen completes one small LibreOffice fix.

**Status:** Not started. Outline only.

**Read first:** "Task admission and test environment" in the [harness design](../harness-design.md).

## Work items

- [ ] Choose a LibreOffice version and measure a clean build: time, memory and disk space.
- [ ] Build a container image with everything needed to compile it offline.
- [ ] Prepare a prebuilt, read-only copy, so agents don't start with a full build.
- [ ] Add support for its build system (gbuild) and tests (CppUnit).
- [ ] Add `symbol`, which finds definitions and uses through clangd.
- [ ] Choose one small past fix that has a test. Remove the fix and later history, and hide the test.
- [ ] Decide how many LibreOffice agents fit in memory.

## Done when

- The prepared copy builds and runs its chosen test without network access.
- The hidden test fails before the known fix and passes after it.
- Qwen's fix passes the final check in a fresh container.

Nothing is sent to the LibreOffice project in this stage.

## Details to settle

- Which version and first fix to use.
- Memory, CPU and time limits for each agent.
- How to generate the build information clangd needs.
- Whether indexes can be shared between nearby versions.

## Decisions and notes

None yet.
