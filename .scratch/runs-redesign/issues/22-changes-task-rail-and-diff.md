# 22: Changes task rail and diff desk

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 03, 09
**Source:** [`SPEC-changes.md`](../../../spec/SPEC-changes.md)

## What to build

Evolve the Task & diff screen into the Changes desk without actions yet:

- Rename/move the screen module to `src/ui/screens/changes.rs` (from `diff.rs`,
  update `screens/mod.rs`; keep the internal `Screen` enum stable until Task
  25). Keep the diff kernel, path/branch header, unified/split, wrap, conflict
  handling, copy branch and file list; remove the Task and Gates cards.
- Add `src/ui/changes_model.rs`: pure task-rail cards from real tasks with
  number, title, foundation intent/progress state, real per-task file count
  and diffstat; plan-gate `planned`; invalid/default selection; empty states
  for no tasks/files. Non-selected task summaries load via `task_read` off the
  UI thread and show `—` until known; no fixed numbers.
- `src/ui/screens/changes.rs`: task rail at the top, selected task filters the
  file list/diff, clicking tasks/files pushes history through Task 09, file
  rows show real status/counters, and selecting a file updates the diff and
  header. The selected task's file list/diff is loaded with stale-read
  protection; no fixture files or fake hunks. Keep the existing diff probe
  invariants by moving them into the rewritten `tests/changes_probe.rs`
  (renamed from `diff_probe`).
- Do not add the review bar/modals here (Task 23); the current tab label may
  remain Task & diff until Task 25.

## Acceptance criteria

- [ ] Changes has a real task rail with cards showing number/title/intent/
      progress/file count/diffstat; plan-gate `planned`, no-files and no-tasks
      states are correct; no task state is fabricated.
- [ ] Selecting a task scopes the file list and diff and pushes history; an
      invalid/missing selection falls back; task stats load safely off-thread.
- [ ] The family diff renderer and all existing file/diff/conflict/control
      behaviors remain; Task/Gates cards are gone from this screen.
- [ ] The renamed `changes_probe` preserves the old diff-kernel tests and adds
      task-rail/scoping/history coverage; no fixture data appears.
- [ ] No review-bar/action behavior is added in this task.

## Verification

- [ ] `cargo test --locked -p warp-flow --test changes_probe`
- [ ] `cargo test --locked -p warp-flow --test history_probe`
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/screens/changes.rs` (new; evolved from diff.rs)
- `src/ui/screens/diff.rs` (retired)
- `src/ui/changes_model.rs` (new)
- `src/ui/screens/mod.rs` — module/type wiring
- `tests/changes_probe.rs` (new name)

## Dependencies

- 03 — shared `task_read` reader.
- 09 — history push/restore.

## Estimated scope

Medium-large — 5 files, screen evolution + model + probe.
