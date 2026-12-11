# Stage 6: Benchmark

**Goal:** run fair, repeatable experiments that show which harness choices help Qwen.

**Status:** Not started. Outline only; this will probably become several documents.

**Read first:** "Build order" in the [harness design](../harness-design.md). Its exit criteria apply here.

## Work items

| Design step | Work |
|---|---|
| 0 | Shared Rust and Python formats, with matching hashes |
| 1 | Re-run the sandbox checks with trial settings |
| 2 | Metering proxy and exact budgets |
| 3 | A complete measured trial, scored from its log alone |
| 4 | Measure how long it takes to add a new harness option |
| 5 | Prepare the first set of KDE tasks |
| 6 | Compare with simpler agents. **Go or no-go:** stop if there's too little room to improve |
| 7 | Remaining agent stages and task detail levels |
| 8 | Repeat identical trials to measure random variation |
| 9 | First full experiment |
| 10 | Checks before any patch leaves the sandbox |

## Done when

Every exit criterion in the design doc's Build order passes.

## Details to settle

- Whether the LibreOffice work changes which tasks come first.
- The remaining open questions in the design doc.

## Decisions and notes

- **One at a time:** measured trials don't run in parallel.
