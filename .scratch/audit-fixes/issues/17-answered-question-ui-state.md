# 17: The run screen stops showing a resolved session question as waiting

**Status:** resolved
**Category:** bug
**Blocked by:** None

## What to build

- `step_state` for a harness step whose newest row is `waiting` must return
  `Waiting` only while the question file is still open. Once the answer is
  written (state no longer open) the step must not remain "Waiting on you";
  fall through to the normal state reading (running/next row/idle) just as
  `log_steps` already does.
- Keep a question **step** with a closed waiting row resolving to `Done` as
  today. A harness step with an open question still returns `Waiting`.
- Add unit tests for both kinds and both question states.

## Where it lives

- `src/store/views.rs` — `step_state`
- `src/store.rs` — view unit tests (test module lives there)

## Done when

- [x] A harness step with `waiting` row + answered/consumed question is not
      `StepState::Waiting`; a harness step with an open question is still
      `Waiting`; a question step keeps its current non-open → `Done` rule.
- [x] The log-only fallback in `log_steps` and the graph-driven
      `step_state` agree on the same fixture.
- [x] `cargo test --locked -p warp-flow` passes.

## Dependencies

None.

## Estimated scope

Small — 2 files.

## Comments

- 2026-12-19: `step_state` now returns Waiting only while the question is
  open; a closed waiting row resolves to Done/working matching `log_steps`.
  New unit tests cover open/answered for both harness and question steps.
