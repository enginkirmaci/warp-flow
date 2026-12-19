# 08: Held-result state and later approval

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 01, 05
**Source:** [`SPEC-review-actions.md`](../../../spec/SPEC-review-actions.md), [`SPEC-runs-foundation.md`](../../../spec/SPEC-runs-foundation.md)

## What to build

Make an approve-result `no` durable and later approvable, without turning a
`no` into permission:

- Identify the result gate from the workflow (the question step that the
  cleanup step resolves through `Workflow::dependencies`; fall back to the
  canonical `approve-result` role if no cleanup exists), not an unrelated
  question step. Answering it `no` records a durable held result
  (`held_result: true` in `run.md` front matter per Plan D1), consumes the
  question, leaves the run Blocked and preserves branches/worktrees/summary.
  No cleanup starts.
- Add the host/engine `approve_held_result` action: allowed only in that
  durable held state and a still-open run. It records the approval (without
  rewriting the earlier `no` as a new question), marks the result gate
  satisfied and continues at the approve-result boundary so cleanup follows
  summary → approve-result → cleanup. Refuse after cleanup/closed/other states.
- Store scanning from Task 01 already parses `held_result`; add/extend tests in
  core and host proving the state appears after a `no`, survives restart, and
  is cleared by the later approval. Existing approval invariants (a `no`/unknown
  answer is never approval) stay proven.

## Acceptance criteria

- [ ] An approve-result `no` records a durable held marker and blocks without
      cleanup, branch deletion or a new open question.
- [ ] A later approval is accepted only for that held state, records the
      decision durably and continues so cleanup runs in the documented order.
- [ ] The approval action survives restart; applying it after cleanup/closed
      or on an ordinary blocked run is refused without mutation.
- [ ] No existing approval/edge semantics regress; `no` is never treated as
      permission.
- [ ] Host/core probes pass; the store's held field is proven through a scan.

## Verification

- [ ] `cargo test --locked -p warp-flow-core --test review_probe`
- [ ] `cargo test --locked -p warp-flow --test review_actions_probe`
- [ ] `cargo test --locked -p warp-flow --test run_probe`
- [ ] `cargo test --locked -p warp-flow-core`
- [ ] `cargo build --locked`

## Where it lives

- `crates/warp-flow-core/src/review.rs` (or `run/review.rs`)
- `crates/warp-flow-core/src/run/steps.rs` — approve-result no/held path
- `crates/warp-flow-core/src/run/graph.rs` — resolution/result-gate helper if needed
- `src/host.rs` — typed approve-held method
- `crates/warp-flow-core/tests/review_probe.rs`
- `tests/review_actions_probe.rs`

## Dependencies

- 01 — store reads the durable held marker.
- 05 — host action worker seam and eligibility API.

## Estimated scope

Medium-large — 5–6 files, engine gate semantics + host + probes.
