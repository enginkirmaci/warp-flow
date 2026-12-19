# 03: Shared task and document readers

**Status:** needs-triage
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

- [ ] `task_read` returns the same task/diff/gate/conflict data the current
      diff screen read, with no git writes and stale-result protection.
- [ ] `document` returns the real issue-folder markdown list in the approved
      order, preserving editability/permission and readable text; workflow and
      attachments are not in its default document list.
- [ ] Existing `diff_probe` and `artifacts_probe` pass unchanged; new pure
      reader tests cover real scratch folders and branch data.
- [ ] No new dependency and no UI redesign is introduced here.

## Verification

- [ ] `cargo test --locked -p warp-flow --test diff_probe --test artifacts_probe`
- [ ] `cargo test --locked -p warp-flow --lib ui::task_read`
- [ ] `cargo test --locked -p warp-flow --lib ui::document`
- [ ] `cargo build --locked`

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
