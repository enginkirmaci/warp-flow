# 03: Shared task and document readers

**Status:** resolved
**Category:** enhancement
**Blocked by:** 01, 02
**Source:** [`SPEC.md`](../../../SPEC.md), [`SPEC-runs-foundation.md`](../../../spec/SPEC-runs-foundation.md)

## What to build

Extract the read paths the new Run workspace, Changes and Documents share:

- `src/ui/task_read.rs`: move the background diff/task loader out of
  `screens/diff.rs` — task file/body/intent, `TaskDiff` against the recorded
  branch, per-file patch data, gates/last outcomes and conflicts, with
  stale-read protection. Read-only; no git writes.
- `src/ui/document.rs`: move the issue-folder reader out of
  `screens/artifacts.rs` — list real markdown documents in the approved order
  (spec, tasks, task files, produced docs, run.md, questions, sessions,
  repairs), read text, expose editable/lock state and edit permission. The
  list excludes `workflow.toml` and `attachments/`; until Task 17 retires the
  legacy screen, it may append its workflow row explicitly so existing
  Artifacts behavior/tests stay green.
- Declare the modules in `src/ui/mod.rs`; switch the current diff and artifacts
  screens onto these readers without changing their user-visible behavior or
  selectors.
- Add direct tests for the readers (scratch repo/issue folder, ordering,
  editability, stale result guard) and keep the existing diff/artifacts probes
  passing.

## Acceptance criteria

- [x] `task_read` returns the same task/diff/gate/conflict data the current
      diff screen read, with no git writes and stale-result protection.
- [x] `document` returns the real issue-folder markdown list in the approved
      order, preserving editability/permission and readable text; workflow and
      attachments are not in its default document list.
- [x] Existing `diff_probe` and `artifacts_probe` pass unchanged; new pure
      reader tests cover real scratch folders and branch data.
- [x] No new dependency and no UI redesign is introduced here.

## Verification

- [x] `cargo test --locked -p warp-flow --test diff_probe --test artifacts_probe`
- [x] `cargo test --locked -p warp-flow --lib ui::task_read`
- [x] `cargo test --locked -p warp-flow --lib ui::document`
- [x] `cargo build --locked`

## Where it lives

- `src/ui/task_read.rs` (new)
- `src/ui/document.rs` (new)
- `src/ui/mod.rs` — module declarations
- `src/ui/screens/diff.rs` — use `task_read`
- `src/ui/screens/artifacts.rs` — use `document`

## Dependencies

- 01 — seven-lane `Run`/task model this reader builds on.
- 02 — shares `src/ui/mod.rs`; land after the pure models.

## Estimated scope

Medium — 5 files, extraction with existing probes as regression proof.

## Comments

- 2026-12-19: extracted the read-only task loader into `src/ui/task_read.rs`
  (`read_task`: task file/body and scanned intent, `TaskDiff` against the
  recorded branch, per-file `patch_section`/`parse_patch_section` data,
  conflict records with the resolved-task rule, pinned-workflow gates with
  last outcomes, plus the shared `ReadGeneration` stale-read guard) and the
  issue-folder reader into `src/ui/document.rs` (`read_folder` in the approved
  order with whole text, labels, editability/lock notes,
  `Document::edit_permission`/`lock_note_for`, `engine_owns`, `read_text` and
  `order_documents`; `workflow.toml` and `attachments/` excluded). Declared
  both modules in `src/ui/mod.rs`; `screens/diff.rs` and
  `screens/artifacts.rs` now load through the readers with their behavior and
  selectors unchanged (the legacy Artifacts strip keeps its old order and
  appends its Spec/Run/workflow rows explicitly). Added 6 `ui::task_read` and
  7 `ui::document` unit tests over scratch git repositories and issue folders
  (approved order, absent files, editability/permission, stale guard, branch
  data, conflicts, pinned gates, read errors). Verified: `diff_probe` (8) and
  `artifacts_probe` (7) unchanged and passing; full `cargo test --locked -p
  warp-flow` (199 lib tests + all probes) and `cargo test --locked -p
  warp-flow-core` (all tests) pass; `cargo build --locked` and `cargo fmt --all
  --check` pass; `cargo clippy --locked --all-targets -- -D warnings` passes
  for the code (only the pre-existing manifest warning about unused
  `warpui-kit-picker` remains).
