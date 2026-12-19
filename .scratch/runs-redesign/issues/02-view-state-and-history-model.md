# 02: View state and history models

**Status:** needs-triage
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

- [ ] View state defaults, clamps and invalid-selection fallbacks are
      deterministic and unit-tested; rail ratio/collapse and tab choices are
      session-global; a run's selection is available per run.
- [ ] History dedupes consecutive snapshots (equality ignores scroll), caps at
      40, pops newest-first, exposes an empty check, and never touches the
      filesystem or `.scratch`.
- [ ] No existing UI behavior changes are required by this task.
- [ ] Module unit tests cover the model contracts.

## Verification

- [ ] `cargo test --locked -p warp-flow --lib ui::view_state`
- [ ] `cargo test --locked -p warp-flow --lib ui::history`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/view_state.rs` (new)
- `src/ui/history.rs` (new)
- `src/ui/mod.rs` — module declarations

## Dependencies

None. Task 09 consumes these models.

## Estimated scope

Small — 3 files, pure models and unit tests.
