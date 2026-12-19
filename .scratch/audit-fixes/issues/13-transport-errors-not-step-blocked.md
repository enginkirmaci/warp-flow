# 13: A transport failure is not a session's own `blocked` report

**Status:** resolved
**Category:** bug
**Blocked by:** 12

## What to build

- In `apply_report` (and the inline path), a harness/transport `Err` must not
  raise `Trigger::Blocked`. Only a completed session's own
  `StepOutcome::Blocked` raises that trigger. Likewise an `Err` from starting
  a gate command must not raise `gate_failed` (that trigger is an exit code);
  a non-zero gate exit is still `Ok(StepOutcome::Blocked)` → `gate_failed`.
- Keep the failed attempt's repair/reason informative (it already carries the
  error text); do not fire edges on infrastructure errors.
- Clear `running:` and write the record on every error return: dispatch
  spawn/panic/apply errors and inline `run_step` errors must not leave
  `run.md` naming a dead worker (or set status/note that matches the error).

## Where it lives

- `crates/warp-flow-core/src/run/steps.rs` — `apply_report`, `dispatch`,
  `run_step`
- `crates/warp-flow-core/src/run/steps/tests.rs` — edge/trigger and error
  record tests

## Done when

- [x] A harness whose door call returns `Err` with a `blocked` edge declared
      writes no `sent-back:…:blocked` row and takes no edge.
- [x] A gate whose command cannot be spawned with a `gate_failed` edge takes
      no edge; a gate exiting non-zero still does.
- [x] After a worker spawn/panic/apply error and after an inline step error,
      `run.md` has no `running:` entry naming the dead job and reflects the
      failure status/note.
- [x] `cargo test --locked -p warp-flow-core` passes.

## Dependencies

- Task 12 — shares `run/steps.rs` and its tests.

## Estimated scope

Small/Medium — 2 files.

## Comments

- 2026-12-19: `Err` from a harness/gate no longer raises `blocked` or
  `gate_failed`; only an actual `Blocked` outcome/non-zero exit does. Dispatch
  spawn/panic/apply and inline errors clear `running:` and write a blocked
  note/status. New tests cover both edge cases and error record cleanup.
