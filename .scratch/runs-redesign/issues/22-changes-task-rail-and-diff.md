# 22: Changes task rail and diff desk

**Status:** resolved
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

- [x] Changes has a real task rail with cards showing number/title/intent/
      progress/file count/diffstat; plan-gate `planned`, no-files and no-tasks
      states are correct; no task state is fabricated.
- [x] Selecting a task scopes the file list and diff and pushes history; an
      invalid/missing selection falls back; task stats load safely off-thread.
- [x] The family diff renderer and all existing file/diff/conflict/control
      behaviors remain; Task/Gates cards are gone from this screen.
- [x] The renamed `changes_probe` preserves the old diff-kernel tests and adds
      task-rail/scoping/history coverage; no fixture data appears.
- [x] No review-bar/action behavior is added in this task.

## Verification

- [x] `cargo test --locked -p warp-flow --test changes_probe`
- [x] `cargo test --locked -p warp-flow --test history_probe`
- [x] `cargo test --locked -p warp-flow`
- [x] `cargo build --locked`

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

## Comments

- 2026-12-19: evolved `screens/diff.rs` into `screens/changes.rs` (keeping the
  internal `Screen::Diff` enum stable for Task 25) and added the pure
  `ui::changes_model` with real task-rail cards (number/title/foundation
  `TaskRow.intent` and `Run::task_progress`, loaded file count and `+/-`
  diffstat, plan-gate `planned`), selection fallback (stored → current → first)
  and the no-tasks/no-files empty state carrying the real planned task count.
  The screen now shows a horizontal task rail, keeps the selected task's head,
  conflict bar, path/branch header, real file list (status letters/counters),
  unified/split, wrap, copy-branch and family conflict block, and removes the
  old task chips, Task card and Gates card (plus the now-unused markdown task
  file renderer). Selecting a task or file updates the local selection,
  resolves the default file conflict-first, and pushes history through
  `window.rs` (`select_changes_task`/`select_changes_file`); the window passes
  the stored `ViewState` task/file back on each `refresh_screens`, so Back and
  tab switches restore the exact selection and invalid/missing selections fall
  back without panicking. The selected diff loads through `task_read` on the
  background executor with `ReadGeneration` stale-read protection; non-selected
  task stats load through `task_read` off the UI thread and their cards show
  `—` until known, never a fixed number. Empty/missing branches read as honest
  no-files states. Renamed `tests/diff_probe.rs` to `tests/changes_probe.rs`
  and preserved the diff-kernel probes (selected branch/base/files/patch,
  keyboard task switching, no tasks, git read error, resolved/open conflict
  rules), dropping the retired gate-card probes and adding task-rail/card
  stats/pre-load unknown/plan-gate planned/scoping/invalid fallback/file-row
  and FlowApp history push+Back restore coverage (11 scenarios, all real
  temporary repositories). Added `#[cfg_attr(not(test), expect(dead_code))]`
  notes to the shared `task_read` fields whose Task/Gates consumers moved out
  of this screen. Verification: `cargo test --locked -p warp-flow --test
  changes_probe` (11 passed), `cargo test --locked -p warp-flow --test
  history_probe` (7 passed), `cargo test --locked -p warp-flow` (all passed),
  `cargo test --locked -p warp-flow-core` (all passed), `cargo build --locked`,
  `cargo fmt --all --check` and `cargo clippy --locked --all-targets -- -D
  warnings` (clean; the only manifest warning is the pre-existing unused
  `warpui-kit-picker` dependency). No review bar or action behavior was added.
