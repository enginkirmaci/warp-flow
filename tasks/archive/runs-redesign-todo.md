# Runs section redesign — task list

Plan: [`runs-redesign-plan.md`](runs-redesign-plan.md) · Spec: [`../../SPEC.md`](../../SPEC.md) ·
Tracker: `.scratch/runs-redesign/issues/` (one ticket per task, in dependency
order). Unclaimed tickets stay `needs-triage` until their task is claimed;
each completed task is marked `resolved`. The user delegated the review
checkpoints with "Hepsinden devam"; the Lead combined them.

## Phase 0 — Foundation and contracts

- [x] [01 — Seven-lane run model and store contracts](../../.scratch/runs-redesign/issues/01-seven-lane-model.md)
- [x] [02 — View state and history models](../../.scratch/runs-redesign/issues/02-view-state-and-history-model.md)
- [x] [03 — Shared task and document readers](../../.scratch/runs-redesign/issues/03-shared-task-and-document-readers.md)

### Checkpoint: Foundation
- [x] `cargo test --locked -p warp-flow` and `cargo test --locked -p warp-flow-core` pass
- [x] Lane mapping, counts, current step/task, task intent/progress, held marker and door `"paused"` tests pass
- [x] Shared readers preserve the current data the old screens read
- [x] Human review before the review-action UI work

## Phase 1 — Review actions (engine and host)

- [x] [04 — Review-action core and Request changes](../../.scratch/runs-redesign/issues/04-review-core-and-request-changes.md)
- [x] [05 — Host review-action API](../../.scratch/runs-redesign/issues/05-host-review-action-api.md)
- [x] [06 — Restart from code](../../.scratch/runs-redesign/issues/06-restart-from-code.md)
- [x] [07 — Restore last good](../../.scratch/runs-redesign/issues/07-restore-last-good.md)
- [x] [08 — Held-result state and later approval](../../.scratch/runs-redesign/issues/08-held-result-approval.md)

### Checkpoint: Review actions
- [x] Core and host review-action probes pass; refusals mutate nothing
- [x] Both test packages pass
- [x] Merge barrier, branch record, attempt/edge budgets, cleanup order and gates are preserved
- [x] Human review of the engine semantics

## Phase 2 — Runs shell and board

- [x] [09 — History, Back and title-bar shell wiring](../../.scratch/runs-redesign/issues/09-history-and-back-wiring.md)
- [x] [10 — Board model](../../.scratch/runs-redesign/issues/10-board-model.md)
- [x] [11 — Runs board UI](../../.scratch/runs-redesign/issues/11-runs-board-ui.md)
- [x] [12 — Runs list layout and auto-fold](../../.scratch/runs-redesign/issues/12-runs-list-layout.md)
- [x] [13 — Title-bar lane-status group and detail](../../.scratch/runs-redesign/issues/13-titlebar-lane-status-group.md)
- [x] [14 — Title-bar search (Ctrl K)](../../.scratch/runs-redesign/issues/14-titlebar-search.md)

### Checkpoint: Runs shell
- [x] Board, reveal, history, status and search probes pass
- [x] Both packages pass; 1500 px and below-1180 px visual checks done
- [x] No fixture run/repo data appears
- [x] Human review of the board, status group and search

## Phase 3 — New run and Documents

- [x] [15 — New-run source model](../../.scratch/runs-redesign/issues/15-new-run-source-model.md)
- [x] [16 — New run page](../../.scratch/runs-redesign/issues/16-new-run-page.md)
- [x] [17 — Documents tab](../../.scratch/runs-redesign/issues/17-documents-tab.md)

### Checkpoint: New run and Documents
- [x] `new_run_probe` and `documents_probe` pass
- [x] Source-only, repository-document copy and guarded editing are proven
- [x] Both packages pass; no Jira fixture or placeholder source appears
- [x] Human review before the Run workspace replaces the Run tab

## Phase 4 — Run workspace

- [x] [18 — Run workspace frame, state focus and Steps rail](../../.scratch/runs-redesign/issues/18-run-workspace-frame.md)
- [x] [19 — Persistent waiting question and Open brief](../../.scratch/runs-redesign/issues/19-waiting-question-card.md)
- [x] [20 — Selected-step record](../../.scratch/runs-redesign/issues/20-selected-step-record.md)
- [x] [21 — Workflow graph rail and Template link](../../.scratch/runs-redesign/issues/21-workflow-graph-rail.md)

### Checkpoint: Run workspace
- [x] Run workspace probes pass; `run_probe` rewritten where needed
- [x] Both packages pass; split, rail, question and real-data sections verified
- [x] Visual check at 1500×960 and below 1180 px
- [x] Human review before Changes exposes review actions

## Phase 5 — Changes and held-result approval

- [x] [22 — Changes task rail and diff desk](../../.scratch/runs-redesign/issues/22-changes-task-rail-and-diff.md)
- [x] [23 — Changes review bar, confirmation modal and actions](../../.scratch/runs-redesign/issues/23-changes-review-bar-and-modals.md)
- [x] [24 — Run held-result approval action](../../.scratch/runs-redesign/issues/24-run-held-result-approval.md)

### Checkpoint: Changes
- [x] Task rail, review bar, modal and host-action probes pass
- [x] Approve result uses the same question path as Run; no ineligible action is live
- [x] Both packages pass; cancellation is a no-op and Restore is destructive-styled
- [x] Human review of the review desk and held-result flow

## Phase 6 — Integration and documentation

- [x] [25 — Run tabs and routing integration](../../.scratch/runs-redesign/issues/25-tab-and-routing-integration.md)
- [x] [26 — Review-actions ADR](../../.scratch/runs-redesign/issues/26-review-actions-adr.md)
- [x] [27 — README, GLOSSARY and screenshots](../../.scratch/runs-redesign/issues/27-readme-glossary-and-screenshots.md)

### Checkpoint: Complete
- [x] Both format checks pass
- [x] Both clippy commands pass
- [x] Both test suites pass
- [x] Visual pass at 1500×960 and below 1180 px
- [x] README, GLOSSARY, ADR and screenshots describe the shipped UI
- [x] Every tracker ticket is resolved; no unchecked box remains here or in `plan.md`
