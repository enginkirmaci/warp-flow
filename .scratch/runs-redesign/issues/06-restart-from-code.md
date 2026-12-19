# 06: Restart from code

**Status:** needs-triage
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

- [ ] A valid Restart reopens only the selected task's code lane and its
      downstream per-task steps, records a fresh attempt window and drives the
      run.
- [ ] Plan/analysis, other tasks, journal and previous attempt history remain;
      the pinned graph is unchanged.
- [ ] Refusals (open question, merge started/landed, closed row, missing code
      step, never-started code, wrong branch state) mutate nothing and explain
      why.
- [ ] The action is durable across restart and uses the host worker seam from
      Task 05.
- [ ] Core and host probes pass.

## Verification

- [ ] `cargo test --locked -p warp-flow-core --test review_probe`
- [ ] `cargo test --locked -p warp-flow --test review_actions_probe`
- [ ] `cargo test --locked -p warp-flow-core`
- [ ] `cargo build --locked`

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
