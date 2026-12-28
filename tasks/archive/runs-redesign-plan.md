# Implementation Plan: Runs section redesign — Warp Flow

Source spec: [`SPEC.md`](../../SPEC.md), [`spec/capability-map.md`](../../spec/capability-map.md)
and the seven module specs under [`spec/`](../../spec/).
Tracker: `.scratch/runs-redesign/issues/` — one local markdown ticket per task
in dependency order (the local tracker from warp-suite's `issue-tracker.md`).
Task list mirror: [`runs-redesign-todo.md`](runs-redesign-todo.md).

## Overview

This plan delivers the OpenDesign Kapsam Runs section in seven independently
testable modules, with tasks ordered so each landing leaves the app buildable
and its focused probes green. The work starts with shared store/readers and the
real engine review actions, then the title-bar shell and seven-lane board, the
New run page and Documents tab, the Run workspace, Changes, and finally the
three-tab routing integration, ADR and documentation. Existing tabs remain
functional while their replacements are built; the three-tab, no-Workflow-tab
state lands in the integration task.

## Architecture Decisions

- **D1 — Review actions are engine-owned.** A new core module applies Request
  changes, Restart from code, Restore last good and held-result approval against
  the pinned workflow and run record under the engine's lock; `Host` exposes
  typed methods and an eligibility query. The host worker calls the engine; no
  view and no host-side command file performs the transition. Durable findings
  for Request changes are engine-written markdown; the run record carries
  `held_result: true` in its front matter after an approve-result `no` (the
  store reads that marker in Task 01, the engine writes it in Task 08). Merge
  started/landed, an open question or a closed record refuses task resets.
  Actions are accepted only when no worker is actively driving the run; the
  eligibility query reports that state and the host refuses without racing a
  second writer, because the engine owns the issue folder. This constraint is
  recorded in the amended `SPEC-review-actions.md`.
- **D2 — One memory-only history/view-state stack.** `History<T>` and `ViewState`
  are pure (Task 02). The concrete `ViewSnapshot` and capture/restore live at
  the window integration seam (Task 09); each surface adds its own selection,
  overlay and scroll fields to the same snapshot and pushes before navigating.
  No history, ratio or selection is persisted.
- **D3 — Shared readers, one diff/document vocabulary.** `task_read` (recorded
  branch, files, gates, conflicts, task intent) and `document` (issue-folder
  markdown list/read/editability) are extracted before the new views consume
  them. Views never read git or files directly.
- **D4 — Kits first.** Reuse `warpui-kit-core`, `warpui-kit-markdown`,
  `warpui-kit-diff` and existing app composites. Add only `warpui-kit-picker`
  for the New-run source picker; new UI code is composition (board, split,
  option cards, task rail) built from kit primitives.
- **D5 — Stage the tab switch.** The existing four tabs stay wired while
  Documents, Changes and the Run workspace are built. Task 25 switches the
  strip to Run/Changes/Documents, removes the top-level Workflow tab and deletes
  the replaced matrix paths; until then each task keeps its existing tab label
  unless its ticket says otherwise.
- **D6 — Real data only.** Seven-lane state, source documents, review actions
  and held state are implemented for real. Prototype PR/Jira/fixture content and
  unsupported question shapes are not brought into the code or tests.
- **D7 — Shared-file ownership.** `src/ui/window.rs`, `src/ui/detail.rs`,
  `src/ui/screens/mod.rs`, `src/ui/mod.rs`, `src/ui/run.rs`, `src/host.rs`,
  `Cargo.toml`/`Cargo.lock` and `src/theme.rs` are serialized. Feature agents
  work in their own files and the integration owner lands shared-file changes
  in the task number order.
- **D8 — Verification is part of every slice.** Every ticket names focused
  probes/tests; each checkpoint runs both packages, and the final checkpoint
  runs both clippy and fmt commands plus the visual checks.

## Dependency Graph

```
01 ─► 03 ─► 17
01 ─► 10 ─► 11
02 ─► 09 ─► 11 ─► 12
09 ─► 13 ─► 14
09 ─► 16 (also needs 11, 15) ; 15 ─► 16
09 ─► 18 ─► 19 ─► 20 (also needs 03) ─► 21
09 ─► 22 (also needs 03) ─► 23 (also needs 05–08) ─► 24 (also needs 08, 18)
04 ─► 05 ─► 06 ─► 07 ; 05 ─► 08 ; 04–08 ─► 26
16,17,18,19,20,21,22,23,24 ─► 25 ; 25,26 ─► 27
```

`25` also requires `16–24` (except it has no direct functional need for
`12/13/14`; the final checkpoint verifies those). Task numbers are in
dependency order.

## Task List

### Phase 0 — Foundation and contracts
- [x] [01 — Seven-lane run model and store contracts](../../.scratch/runs-redesign/issues/01-seven-lane-model.md)
- [x] [02 — View state and history models](../../.scratch/runs-redesign/issues/02-view-state-and-history-model.md)
- [x] [03 — Shared task and document readers](../../.scratch/runs-redesign/issues/03-shared-task-and-document-readers.md)

### Checkpoint: Foundation
- [x] `cargo test --locked -p warp-flow` and `cargo test --locked -p warp-flow-core` pass
- [x] Seven-lane mapping, counts, current step/task, task intent/progress, held marker and door `"paused"` are proven by unit/probe tests
- [x] Shared readers return the same real data the old screens read
- [x] Human review of the foundation contracts before review-action UI work continues

### Phase 1 — Review actions (engine and host)
- [x] [04 — Review-action core and Request changes](../../.scratch/runs-redesign/issues/04-review-core-and-request-changes.md)
- [x] [05 — Host review-action API](../../.scratch/runs-redesign/issues/05-host-review-action-api.md)
- [x] [06 — Restart from code](../../.scratch/runs-redesign/issues/06-restart-from-code.md)
- [x] [07 — Restore last good](../../.scratch/runs-redesign/issues/07-restore-last-good.md)
- [x] [08 — Held-result state and later approval](../../.scratch/runs-redesign/issues/08-held-result-approval.md)

### Checkpoint: Review actions
- [x] Core and host review-action probes pass; refusals mutate nothing
- [x] Both packages pass (`cargo test --locked -p warp-flow`, `cargo test --locked -p warp-flow-core`)
- [x] Merge barrier, branch record, attempt/edge budgets, cleanup order and the two-gate rules are preserved
- [x] Human review of the engine semantics before Changes/Run wiring relies on them

### Phase 2 — Runs shell and board
- [x] [09 — History, Back and title-bar shell wiring](../../.scratch/runs-redesign/issues/09-history-and-back-wiring.md)
- [x] [10 — Board model](../../.scratch/runs-redesign/issues/10-board-model.md)
- [x] [11 — Runs board UI](../../.scratch/runs-redesign/issues/11-runs-board-ui.md)
- [x] [12 — Runs list layout and auto-fold](../../.scratch/runs-redesign/issues/12-runs-list-layout.md)
- [x] [13 — Title-bar lane-status group and detail](../../.scratch/runs-redesign/issues/13-titlebar-lane-status-group.md)
- [x] [14 — Title-bar search (Ctrl K)](../../.scratch/runs-redesign/issues/14-titlebar-search.md)

### Checkpoint: Runs shell
- [x] Board/Reveal/History/Status/Search probes pass; existing shortcut and repo-refresh probes are updated
- [x] Both packages pass and the 1500 px / below-1180 px board checks are done
- [x] No fixture run/repo data appears on the board
- [x] Human review of the board, title-bar status and search before feature tabs consume the shell

### Phase 3 — New run and Documents
- [x] [15 — New-run source model](../../.scratch/runs-redesign/issues/15-new-run-source-model.md)
- [x] [16 — New run page](../../.scratch/runs-redesign/issues/16-new-run-page.md)
- [x] [17 — Documents tab](../../.scratch/runs-redesign/issues/17-documents-tab.md)

### Checkpoint: New run and Documents
- [x] `new_run_probe` and `documents_probe` pass; source-only, repository-document copy and guarded editing are proven
- [x] Both packages pass; no Jira fixture or placeholder source appears
- [x] Human review before the Run workspace replaces the Run tab

### Phase 4 — Run workspace
- [x] [18 — Run workspace frame, state focus and Steps rail](../../.scratch/runs-redesign/issues/18-run-workspace-frame.md)
- [x] [19 — Persistent waiting question and Open brief](../../.scratch/runs-redesign/issues/19-waiting-question-card.md)
- [x] [20 — Selected-step record](../../.scratch/runs-redesign/issues/20-selected-step-record.md)
- [x] [21 — Workflow graph rail and Template link](../../.scratch/runs-redesign/issues/21-workflow-graph-rail.md)

### Checkpoint: Run workspace
- [x] Run workspace/question/record/graph probes pass; `run_probe` rewritten where needed
- [x] Both packages pass; 60/40 split, rail collapse, question yes/no and real-data sections are verified
- [x] Visual check at 1500×960 and below 1180 px
- [x] Human review before Changes starts exposing review actions

### Phase 5 — Changes and held-result approval
- [x] [22 — Changes task rail and diff desk](../../.scratch/runs-redesign/issues/22-changes-task-rail-and-diff.md)
- [x] [23 — Changes review bar, confirmation modal and actions](../../.scratch/runs-redesign/issues/23-changes-review-bar-and-modals.md)
- [x] [24 — Run held-result approval action](../../.scratch/runs-redesign/issues/24-run-held-result-approval.md)

### Checkpoint: Changes
- [x] Task rail, review bar, modal and host-action probes pass; Approve result uses the same question path as Run
- [x] Both packages pass; no ineligible action is enabled; Restore confirmation is destructive and no-op on cancel
- [x] Human review of the review desk and held-result flow before tab integration

### Phase 6 — Integration and documentation
- [x] [25 — Run tabs and routing integration](../../.scratch/runs-redesign/issues/25-tab-and-routing-integration.md)
- [x] [26 — Review-actions ADR](../../.scratch/runs-redesign/issues/26-review-actions-adr.md)
- [x] [27 — README, GLOSSARY and screenshots](../../.scratch/runs-redesign/issues/27-readme-glossary-and-screenshots.md)

### Checkpoint: Complete
- [x] `cargo fmt --all --check` and `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check` pass
- [x] `cargo clippy --locked --all-targets -- -D warnings` and `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings` pass
- [x] `cargo test --locked -p warp-flow` and `cargo test --locked -p warp-flow-core` pass
- [x] Visual pass at 1500×960 and below 1180 px covers board, New run, Run workspace, Changes and Documents
- [x] README, GLOSSARY, ADR and screenshots describe the shipped UI
- [x] Every tracker ticket is resolved; no unchecked box remains in `tasks/plan.md` or `tasks/todo.md`

## Risks and Mitigations

| Risk | Impact | Mitigation |
| --- | --- | --- |
| Review actions break attempt/edge budgets or the merge barrier | High | Engine-only API, explicit eligibility/refusal tests for merge started/landed/open question/closed, ADR, core+host probes in tasks 04–08 |
| History snapshots miss selections/overlays as surfaces land | Medium | Pure model + concrete snapshot seam in task 09; each later task adds its state to capture/restore and pushes history; dedicated history probe at checkpoints |
| Parallel agents race on `window.rs`, `host.rs`, `screens/mod.rs`, `Cargo.lock` | High | D7 single integration owner, serialized task order, module-owned files; agents rebase before integration |
| Old four-tab UI breaks while new screens are incomplete | Medium | D5 staging; keep old routes until task 25; each task updates only its own screen; final probe verifies exactly three tabs |
| Existing probes codify old six-lane/matrix/Artifacts behavior | Medium | Rewrite probe expectations in the task that changes behavior; never delete an invariant without equivalent proof; checkpoints run both suites |
| Door `"paused"` value is part of warp-agent's Flow contract | Medium | Additive value documented and probed in task 01; ask before any further protocol change |
| `warpui-kit-picker` dependency disrupts `--locked` builds | Low | Add the pinned kits tag and lock entry in task 15; verify with `cargo test --locked` |
| Real-data temptation leads to fixture PR/Jira/step prose | Medium | Task acceptance forbids fixture strings; code review/visual checks; docs describe only implemented behavior |
| Restore/Restart destructive actions are accidentally possible after merge or on wrong branch | High | Engine eligibility refuses merge started/landed, uses recorded branch only; UI confirmation modal; host/code tests in tasks 07 and 23 |
| Renaming screens/probes or retiring old files loses editing/path behavior | Medium | Move tests with behavior in tasks 17 and 22; preserve Artifacts save/reveal tests in `documents_probe`, diff kernel tests in `changes_probe` |

## Parallelization Opportunities

Suggested lanes (each lane owns its module files and probe files; shared files
are handed to the integration owner at the checkpoint):

- **Foundation lane:** 01 → 02 → 03; then 12 (list layout) if available.
- **Engine lane:** 04 → 05 → 06 → 07 → 08; 26 after the engine work.
- **Shell/board lane:** 09 → 10 → 11 → 12 → 13 → 14.
- **New run lane:** 15 (can start immediately) → 16 (after 09, 11, 15).
- **Documents lane:** 17 (after 03, 09).
- **Run workspace lane:** 18 → 19 → 20 → 21 (the tasks share `run.rs`/rail
  files; serialize them).
- **Changes/held lane:** 22 → 23 → 24 (after review actions and 03/09).
- **Integration lane:** 25 → 27 (plus the shared-file queued edits from every lane).

**Safe to parallelize:** 01/02/04/15 at the start; after foundation/history,
board work (10–12), status/search (13–14), new run (16), Documents (17) and
the Run workspace lane (18–21) run on disjoint modules. Tests for each lane are
independent.
**Must be serialized:** engine review actions (shared core/host), the concrete
history/route integration, tab switch (25), and any edit to the shared files
named in D7. **Needs coordination:** the shared review confirmation content
(23 → 24) and any task adding fields to the foundation snapshot.
**Review checkpoints:** the human reviews after foundation, review actions,
Runs shell, new run/Documents, Run workspace, Changes and final integration; a
checkpoint may be combined by the Lead only if the user delegates that review.
For this delivery the user delegated every checkpoint with "Hepsinden devam";
the Lead combined them and recorded the verification in each ticket.

## Open Questions

None. Scope, module boundaries, real capabilities, source-only runs, review
semantics, held-result approval and the kit-reuse policy were confirmed before
this plan. Any implementation discovery that changes a boundary must be raised
against the specs before the affected task is merged.
