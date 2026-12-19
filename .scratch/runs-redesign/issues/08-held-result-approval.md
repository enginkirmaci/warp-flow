# 08: Held-result state and later approval

**Status:** resolved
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

- [x] An approve-result `no` records a durable held marker and blocks without
      cleanup, branch deletion or a new open question.
- [x] A later approval is accepted only for that held state, records the
      decision durably and continues so cleanup runs in the documented order.
- [x] The approval action survives restart; applying it after cleanup/closed
      or on an ordinary blocked run is refused without mutation.
- [x] No existing approval/edge semantics regress; `no` is never treated as
      permission.
- [x] Host/core probes pass; the store's held field is proven through a scan.

## Verification

- [x] `cargo test --locked -p warp-flow-core --test review_probe`
- [x] `cargo test --locked -p warp-flow --test review_actions_probe`
- [x] `cargo test --locked -p warp-flow --test run_probe`
- [x] `cargo test --locked -p warp-flow-core`
- [x] `cargo build --locked`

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

## Comments

- 2026-12-19: implemented held-result state and later approval end to end on
  `task/08-held-result-approval`, without changing the existing review verbs'
  semantics. `Workflow::result_gate()` identifies the result gate from the
  pinned graph: the enabled question step reachable through
  `Workflow::dependencies` from the enabled cleanup step (the closure is
  followed so a chain or disabled wrapper cannot hide it), preferring the
  canonical `approve-result` id when present and otherwise the question
  declared closest to cleanup, with the canonical `approve-result` role as the
  fallback when there is no enabled cleanup. An unrelated question's `no`
  therefore stays on the existing missing-edge block path.
  In `run/steps.rs`, answering the result gate `no` (with no `answer_no`
  edge, as the canonical gate declares none) consumes the question, writes
  `held_result: true` in `run.md` front matter plus a `held` log row, sets
  `status: blocked` and the held stop note, and returns Blocked; it starts no
  cleanup and touches no branch, worktree or summary. `Runner` loads/writes
  the marker (`HELD_RESULT_KEY`), and a resume while held re-blocks without
  adding a row, asking a new question or running cleanup; cleanup is also
  filtered out while the marker is set. A `no` with a declared `answer_no`
  edge still takes that edge, and an unknown answer still blocks with the
  "neither yes nor no" repair and no held marker.
  `review.rs` adds `ApproveHeldResultEligibility::{Eligible { gate }, Refused
  { reason }}`, `ApproveHeldResultOutcome::{Applied(ApproveHeldResultApplied {
  gate, record }), Refused { reason }}`, `approve_held_result(issue)` and the
  run-scoped read-only `held_result_eligibility(issue)`, and extends
  `ReviewEligibility` with the run-scoped `approve_held_result` field (same
  verdict for every task). Eligibility/refusals cover closed records, cleanup
  started or completed, an open question, a merge in flight, a missing held
  marker (ordinary blocked runs and wrong states) and a missing result gate;
  all refusals preserve the exact issue/git state. An accepted approval
  re-checks under the run lock, keeps the earlier `no` question consumed and
  untouched, clears `held_result`, records a durable
  `**Record:** <gate> @ <timestamp> (held result approved)` line, and appends
  the gate's `done` row so replay marks it satisfied and the continuation runs
  cleanup in summary -> approve-result -> cleanup order. The core action
  writes the approval only; the host drives the cleanup continuation.
  `Host::approve_held_result(&self, issue: &Path) ->
  Result<ApproveHeldResultApplied, ReviewActionError>` dispatches
  `ReviewAction::ApproveHeldResult` through the Task 05 worker seam and
  per-repository lock, reporting applied/refused/driving/engine errors and
  driving the continuation; `Host::held_result_eligibility(&self, issue:
  &Path) -> Result<ApproveHeldResultEligibility, ReviewActionError>` is the
  typed companion to the existing `Host::review_eligibility(issue, task)`
  (whose `approve_held_result` field carries the same verdict). Both queries
  report a driving worker with the same sentence the action returns as
  `Driving`.
  Probes: `review_probe.rs` grew to 48 tests and `review_actions_probe.rs` to
  48. They prove the durable marker, consumed question, no cleanup/branch
  deletion/new question on `no`, held-resume idempotence, cleanup order and
  branch/worktree removal only after the later approval, restart durability
  across a fresh host, gate identification through cleanup dependencies (a
  non-canonical gate and an unrelated question, plus the no-cleanup canonical
  fallback), unknown-answer safety, and byte-for-byte/git no-mutation for
  ordinary-blocked, closed, after-cleanup, open-question and in-flight-merge
  refusals. The app probe also scans the real engine-held repository through
  `warp_flow::store::scan` and asserts `Run::held_result` is true after `no`
  and false after the approval/cleanup (the existing store unit test continues
  to prove the front-matter parse).
  Verified after formatting: `cargo test --locked -p warp-flow-core --test
  review_probe` (48 passed), `cargo test --locked -p warp-flow --test
  review_actions_probe` (48 passed), `cargo test --locked -p warp-flow --test
  run_probe` (14 passed), `cargo test --locked -p warp-flow-core` (all
  passed), `cargo test --locked -p warp-flow` (all passed), `cargo build
  --locked`, `cargo fmt --all --check`, core `cargo fmt --all --manifest-path
  crates/warp-flow-core/Cargo.toml --check`, app clippy (`cargo clippy
  --locked --all-targets -- -D warnings`) and core clippy (`cargo clippy
  --locked --all-targets -p warp-flow-core -- -D warnings`); the only warning
  is the pre-existing manifest `unused dependency warpui-kit-picker`.
