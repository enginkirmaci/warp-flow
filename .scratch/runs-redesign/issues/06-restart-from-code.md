# 06: Restart from code

**Status:** resolved
**Category:** enhancement
**Blocked by:** 05
**Source:** [`SPEC-review-actions.md`](../../../spec/SPEC-review-actions.md)

## What to build

Implement the task-scoped Restart from code verb through the new engine action
and host API:

- Eligible only for an open run with no open question, no merge
  started/landed/in flight, an existing selected task, a code step in the pinned
  graph and code work already started (a recorded branch or code row). Refuse
  a never-started run and any condition above without mutation.
- Reopen only that task's code and downstream per-task steps, preserving
  plan/analysis, every other task and the prior journal/attempt history. Open
  and durably record a fresh attempt window for that task's lane (analogous to
  a person's retry), then drive the run from code through the host worker.
- Use the workflow's dependency resolver and existing attempt/edge bookkeeping;
  never rewrite the graph, guess an edge target or bypass the merge barrier.
- Extend the core probe and host probe with success, refusal, preservation of
  other tasks, attempt-window recording and resume-after-restart cases.

## Acceptance criteria

- [x] A valid Restart reopens only the selected task's code lane and its
      downstream per-task steps, records a fresh attempt window and drives the
      run.
- [x] Plan/analysis, other tasks, journal and previous attempt history remain;
      the pinned graph is unchanged.
- [x] Refusals (open question, merge started/landed, closed row, missing code
      step, never-started code, wrong branch state) mutate nothing and explain
      why.
- [x] The action is durable across restart and uses the host worker seam from
      Task 05.
- [x] Core and host probes pass.

## Verification

- [x] `cargo test --locked -p warp-flow-core --test review_probe`
- [x] `cargo test --locked -p warp-flow --test review_actions_probe`
- [x] `cargo test --locked -p warp-flow-core`
- [x] `cargo build --locked`

## Where it lives

- `crates/warp-flow-core/src/review.rs` (or `run/review.rs`)
- `crates/warp-flow-core/src/run/state.rs` / `run/graph.rs` — attempt-window/resume hooks only if needed
- `src/host.rs` — typed Restart method
- `crates/warp-flow-core/tests/review_probe.rs`
- `tests/review_actions_probe.rs`

## Dependencies

- 05 — host action worker and eligibility API.

## Estimated scope

Medium — 4–5 files, engine action + host wiring + probes.

## Comments

- 2026-12-19: added the task-scoped Restart from code verb end to end.
  `review::ReviewEligibility` gained a `restart_from_code` field
  (`RestartFromCodeEligibility::{Eligible { code_step, reopened }, Refused}`),
  and `review::restart_from_code(issue, task)` returns
  `RestartFromCodeOutcome::{Applied(RestartFromCodeApplied), Refused}`; the
  applied payload names the task, the code step, the reopened steps, the
  attempt-window row boundary and the durable `restarted:` record. Eligibility
  is read-only and refuses a closed record, an open question, a merge
  started/landed/in flight, an unknown task, a workflow with no enabled
  per-task code step, a task with no recorded branch or code row, and a
  recorded branch that is not this task's or no longer exists in its
  repository; refusals are actionable sentences and write nothing, not even
  the run lock. Request changes keeps its existing wording, ordering and
  behavior.
  The reopened lane comes from the new resolver-based
  `Workflow::per_task_downstream_of` (code plus its downstream per-task steps,
  no plan/analysis, joins or other tasks). The action reuses the scheduler's
  runner/run lock and `uncomplete_span`, records
  `task_attempt_windows: code@01=<rows-before>` and
  `restarted: code@01 @ <timestamp> (restart from code)` in `run.md`'s front
  matter, and opens a fresh attempt window for only that task's lane:
  `replay_run`/`RunReplay::task_windows` replay the boundary, hide the lane's
  earlier rows from its attempt counters and re-apply the un-completion, and
  `task_edge_floor` gives that lane a fresh edge-round window while every other
  task and step keeps its budgets. Prior rows, findings and repairs stay in the
  journal; the prompt tells the restarted task's sessions that it was restarted
  and names the prior review finding, and the pinned graph is never rewritten.
  `Host::restart_from_code(issue, task)` re-exports the typed engine types,
  dispatches `ReviewAction::RestartFromCode` through the Task 05 worker seam and
  per-repository lock, returns `ReviewActionError::{Refused, Driving, Engine}`,
  and drives the continuation from code after the engine applies the action;
  the driving refusal also fills `restart_from_code` with the same sentence.
  Both probes use fake harnesses/drivers and no network. `review_probe.rs` grew
  to 27 tests covering the selected-lane success, fresh attempt/edge windows,
  preservation of plan/tasks/journal/prior attempts and findings, recorded
  branch vs code row, resume after rebuild and every refusal (unstarted run,
  unknown task, closed record, open question, no code step, never-started code,
  wrong/missing branch, merge started/landed/in flight) with byte-for-byte
  unchanged issue folders. `review_actions_probe.rs` grew to 30 tests covering
  worker-driven success and recorded window, survival of a failed turn and
  resume on a fresh host, every refusal class with no driver/slot leak, and the
  driving-worker refusal. Verified after formatting:
  `cargo test --locked -p warp-flow-core --test review_probe` (27 passed),
  `cargo test --locked -p warp-flow --test review_actions_probe` (30 passed),
  `cargo test --locked -p warp-flow-core`, `cargo test --locked -p warp-flow`,
  `cargo build --locked`, both `cargo fmt --all --check` invocations, and
  `cargo clippy --locked --all-targets -- -D warnings` plus the core clippy
  (both pass; only the pre-existing manifest warning for unused
  `warpui-kit-picker` remains).
