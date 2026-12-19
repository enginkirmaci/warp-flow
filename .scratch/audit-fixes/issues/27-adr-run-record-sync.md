# 27: The run, merge and question ADRs state the contracts the code enforces

**Status:** resolved
**Category:** enhancement
**Blocked by:** 03, 06, 07, 08, 09, 10, 11, 12, 13, 14, 23, 24

## What to build

- Bring the run/merge/question ADRs in line with the post-task behaviour:
  - **ADR-0009:** the per-task artifact is `review-NN.md` and task state is
    read from the bold `Status:` line, not the task checkboxes.
  - **ADR-0010:** record the approved pinned-at-start decision and revision
    metadata limitation; live reload plus author/reason metadata stays a
    future feature.
  - **ADR-0013:** the two-file half is superseded by ADR-0015; add the status
    note and remove current-tense `.flow/flow.toml`/`Repos › Gates` claims.
  - **ADR-0021:** the cleanup chain is as implemented; `flow gc` is not a
    command in this tree — remove or mark it future.
  - **ADR-0025:** merge repair-step questions follow D3 (block with a repair
    naming the question); note the CLI `answer` limitation if still present.
  - Any other sentence in these five records contradicted by Tasks 03–14.

## Where it lives

- `docs/adr/0009-the-issue-folder-is-the-protocol.md`
- `docs/adr/0010-workflows-are-declarative-and-revisable.md`
- `docs/adr/0013-a-repository-keeps-its-flow-files-in-one-folder.md`
- `docs/adr/0021-a-run-cleans-up-after-itself.md`
- `docs/adr/0025-a-session-may-stop-and-ask.md`

## Done when

- [x] Each of the five ADRs either matches the implemented contract or carries
      an explicit amendment/supersession note.
- [x] No current-tense claim names `review.md` (singular), task checkboxes,
      `flow.toml`, `Repos › Gates`, `flow gc` or live workflow reload.
- [x] Task 08's D3 choice is recorded in ADR-0025.
- [x] `cargo test --locked -p warp-flow-core --test template_probe` still
      passes.

## Dependencies

- Tasks 03, 06–14, 23, 24 — the behaviours these records describe.
- D3 (merge repair question blocks) and the adopted pinned-at-start decision
  apply to the affected wording.

## Estimated scope

Small (docs-only) — 5 files.

## Comments

- 2026-12-19: amended ADR-0009 (review-NN + bold Status), ADR-0010
  (pinned-at-start; live reload/revision metadata future), ADR-0013
  (flow.toml/Gates superseded by ADR-0015), ADR-0021 (cleanup chain; flow gc
  not a command), ADR-0025 (D3 merge-repair block; CLI answer limitation).
