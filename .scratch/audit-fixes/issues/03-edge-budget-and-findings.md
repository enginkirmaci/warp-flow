# 03: A spent loop budget or edge finding never lies to the run

**Status:** resolved
**Category:** bug
**Blocked by:** None

## What to build

- **Exhaustion must not launder a failure or rejection.**
  - A `gate_failed` edge with `on_exhausted = "continue"` must, once its
    budget is spent, apply the gate's normal failure consequence (failed
    attempt/repair, then blocked when the attempt budget is spent). It must
    never write `passed`.
  - A question whose `answer_no` edge is exhausted with `continue` must keep
    the rejection: stop with a repair naming the spent budget. It must never
    write `done` or consume the rejection as permission.
  - Success triggers (`gate_passed`, `verdict_ready`, `answer_yes`) may still
    continue as success when their edge budget is spent.
  - Pass the trigger's failure/answer context into the exhaustion path (or
    return an outcome the caller handles with the ordinary failure logic) so
    the row, repair and status match the step's real result.
- **Findings cross task scopes in both directions.** `has_sent_back` must treat
  a run-wide sender (`task = None`) as evidence for a per-task target and a
  per-task sender as evidence for a run-wide target; the prompt then names
  the sender's artifact/repair. Keep `latest_repair`'s existing task-less
  fallback.

## Where it lives

- `crates/warp-flow-core/src/run/graph.rs` — `take_edge`, `has_sent_back`
- `crates/warp-flow-core/src/run/steps.rs` — callers of `take_edge`, prompt
  findings loop
- `crates/warp-flow-core/src/run/graph/tests.rs` — updated/new tests

## Done when

- [x] The old `an_edge_set_to_continue_lets_the_run_walk_on_when_its_budget_is_spent`
      expectation (`test - 1 passed` with `command = "false"`) is replaced by
      failed/blocked behaviour and the repair names the failure.
- [x] A test covers `answer_no` + `on_exhausted = "continue"` and proves the
      approval is never recorded as `done`.
- [x] A test covers a run-wide sender edge feeding a per-task target (and the
      reverse) and the target's prompt names the findings.
- [x] `cargo test --locked -p warp-flow-core` passes.

## Dependencies

None. (The unrecognised-answer rule is D8: blocking is retained.)

## Estimated scope

Small/Medium — 3 files.

## Comments

- 2026-12-19: added `EdgeOutcome`/`EdgeSource`; `on_exhausted="continue"` keeps
  gate/harness failures and rejections (success triggers still finish),
  writes the trigger repair once, and `has_sent_back`/prompt findings handle
  mixed task scopes. Tests replace the old `test - 1 passed` expectation and
  cover answer_no/continue, success triggers and both mixed-scope directions.
  Core suite (286 lib + probes), app suite, fmt and clippy pass.
