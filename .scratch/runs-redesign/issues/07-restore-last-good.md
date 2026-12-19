# 07: Restore last good

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 05, 06
**Source:** [`SPEC-review-actions.md`](../../../spec/SPEC-review-actions.md)

## What to build

Implement the destructive task-scoped Restore last good action:

- Eligible only for an open run with no open question, no merge
  started/landed/in flight, a selected task with a recorded branch/worktree or
  current diff, and code work started. Refuse everything else with no mutation.
- Using the task file's recorded branch only (never a guessed branch), discard
  the selected task's uncommitted and committed changes back to its base state,
  removing its diff. Preserve `main`, every other task, the issue folder,
  attempts, repairs, journal and findings; never force-push.
- Record the decision durably and set the run Paused at code for that task;
  start no session. A later Resume recreates the task branch/worktree from base
  and runs code freshly.
- Add a worktree/safe branch reset helper if needed, and extend core + host
  probes for uncommitted/committed diff removal, preserved other work, paused
  state, resume behavior, and every refusal.

## Acceptance criteria

- [ ] Restore leaves the selected task with no diff against its base, using its
      recorded branch, while `main`, other tasks, journal and attempts remain.
- [ ] The run is durable in Paused at `code` and starts no session; Resume
      recreates/runs code with a clean baseline.
- [ ] Closed/merged/in-flight/open-question/wrong-branch/no-code cases are
      refused with no filesystem or branch mutation and an actionable error.
- [ ] No force-push and no main-branch modification; host owns dispatch via
      the Task 05 seam.
- [ ] Core and host probes pass.

## Verification

- [ ] `cargo test --locked -p warp-flow-core --test review_probe`
- [ ] `cargo test --locked -p warp-flow --test review_actions_probe`
- [ ] `cargo test --locked -p warp-flow-core`
- [ ] `cargo build --locked`

## Where it lives

- `crates/warp-flow-core/src/review.rs` (or `run/review.rs`)
- `crates/warp-flow-core/src/worktree.rs` — safe recorded-branch reset/removal helper if needed
- `src/host.rs` — typed Restore method
- `crates/warp-flow-core/tests/review_probe.rs`
- `tests/review_actions_probe.rs`

## Dependencies

- 05 — host action worker and eligibility API.
- 06 — shared task-reset helpers and host path.

## Estimated scope

Medium — 5 files, engine + worktree helper + host + probes.
