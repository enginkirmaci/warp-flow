# 02: View state and history models

**Status:** resolved
**Category:** enhancement
**Blocked by:** None
**Source:** [`SPEC.md`](../../../SPEC.md), [`SPEC-runs-foundation.md`](../../../spec/SPEC-runs-foundation.md)

## What to build

Create the pure, memory-only models the Run pages and title-bar Back use:

- `src/ui/view_state.rs`: per-run selections (selected step, selected task per
  step/run, selected file, selected document, Steps/Workflow rail view,
  expanded step groups/files/artifacts) with deterministic fallbacks when a
  selection disappears; session-global rail ratio (default 0.40, clamp
  0.25–0.60), rail collapsed flag and current Run tab. Reset behavior is
  explicit; nothing is written to disk.
- `src/ui/history.rs`: a pure `History<T: Clone + PartialEq>` with push, pop
  and back/empty checks; consecutive duplicates collapse (the concrete
  snapshot's equality ignores scroll), the stack caps at 40, and no history is
  persisted. The concrete `ViewSnapshot` and capture/restore seam are wired in
  Task 09; this task defines the stack contract and tests it with a test
  snapshot.
- Declare the two modules in `src/ui/mod.rs`.

## Acceptance criteria

- [x] View state defaults, clamps and invalid-selection fallbacks are
      deterministic and unit-tested; rail ratio/collapse and tab choices are
      session-global; a run's selection is available per run.
- [x] History dedupes consecutive snapshots (equality ignores scroll), caps at
      40, pops newest-first, exposes an empty check, and never touches the
      filesystem or `.scratch`.
- [x] No existing UI behavior changes are required by this task.
- [x] Module unit tests cover the model contracts.

## Verification

- [x] `cargo test --locked -p warp-flow --lib ui::view_state`
- [x] `cargo test --locked -p warp-flow --lib ui::history`
- [x] `cargo build --locked`

## Where it lives

- `src/ui/view_state.rs` (new)
- `src/ui/history.rs` (new)
- `src/ui/mod.rs` — module declarations

## Dependencies

None. Task 09 consumes these models.

## Estimated scope

Small — 3 files, pure models and unit tests.

## Comments

- 2026-12-19: added the pure, memory-only `ViewState` (`src/ui/view_state.rs`)
  with per-run selections and deterministic resolution fallbacks, per-run
  Steps/Workflow rail view and expansion sets, session-global rail ratio
  (default 0.40, clamped 0.25–0.60), collapse flag and three-tab `RunTab`
  contract, plus explicit reset. Added the pure `History<T>` stack
  (`src/ui/history.rs`) with consecutive-duplicate collapse, newest-first
  `back`/`pop`, empty/len checks and the 40-entry cap, and declared both
  modules in `src/ui/mod.rs`. No UI wiring or persistence was added.
  Verification: `cargo test --locked -p warp-flow --lib ui::view_state` (15
  passed), `cargo test --locked -p warp-flow --lib ui::history` (7 passed),
  `cargo test --locked -p warp-flow --lib` (164 passed), `cargo build --locked`,
  `cargo clippy --locked -p warp-flow --lib --tests -- -D warnings` and
  `cargo fmt` passed.
