# 14: A run waits instead of blocking while warp-agent's door is unavailable

**Status:** resolved
**Category:** bug
**Blocked by:** 13

## What to build

- Give an unavailable door (endpoint missing, connection refused/unreachable
  before a session is created) a distinct outcome from a step failure or a
  session's `blocked` report. Do not identify it by matching human prose;
  add a typed error/outcome that the driver can recognize.
- When that outcome is reported, the engine stops the run in `Waiting` with a
  note naming the door (`run.md` status `waiting`, no attempt row, no repair,
  no edge, no attempt-budget spend). A later Resume retries the step once the
  door is available and completes normally.
- A transport failure **after** a session exists remains a failed attempt
  (that session's work cannot be trusted); only pre-session unavailability
  waits. Document this boundary in the task/PR description.
- Keep the Host/UI honest: a waiting run with no open question offers Resume
  (existing plan logic should already do this; verify).

## Where it lives

- `crates/warp-flow-core/src/lib.rs` / `harness.rs` — typed availability
  error/outcome
- `crates/warp-flow-core/src/door.rs` / `harness.rs` — classify unavailable
- `crates/warp-flow-core/src/run/steps.rs` — worker/inline handling
- `crates/warp-flow-core/src/run/state.rs` or `run/graph.rs` — Waiting
  status/note handling
- `crates/warp-flow-core/src/run/steps/tests.rs` or `run/state/tests.rs` —
  tests; `tests/actions_probe.rs` if the UI needs a probe

## Done when

- [x] With a factory that reports the door unavailable, a run returns
      `Waiting`, writes `status: waiting` and a note naming the door, records
      no attempt and writes no repair.
- [x] After the door becomes available, resuming the same run completes the
      step and records its normal row.
- [x] An unavailable door never fires a `blocked` edge or consumes an attempt.
- [x] A mid-session connection failure still becomes a failed attempt with a
      repair (and does not silently wait).
- [x] `cargo test --locked -p warp-flow-core` passes.

## Dependencies

- Task 13 — shares `run/steps.rs` error classification.

## Estimated scope

Medium — 4–5 files.

## Comments

- 2026-12-19: added typed `Error::DoorUnavailable` for pre-session endpoint/
  connection failures; the dispatcher/inline paths stop in Waiting with a
  note naming the door, no attempt/repair/edge/budget spend. Mid-session
  transport loss stays a failed attempt. Tests cover missing endpoint then
  resume, no blocked edge, and mid-session loss.
