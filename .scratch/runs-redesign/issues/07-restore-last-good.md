# 07: Restore last good

**Status:** resolved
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

- [x] Restore leaves the selected task with no diff against its base, using its
      recorded branch, while `main`, other tasks, journal and attempts remain.
- [x] The run is durable in Paused at `code` and starts no session; Resume
      recreates/runs code with a clean baseline.
- [x] Closed/merged/in-flight/open-question/wrong-branch/no-code cases are
      refused with no filesystem or branch mutation and an actionable error.
- [x] No force-push and no main-branch modification; host owns dispatch via
      the Task 05 seam.
- [x] Core and host probes pass.

## Verification

- [x] `cargo test --locked -p warp-flow-core --test review_probe`
- [x] `cargo test --locked -p warp-flow --test review_actions_probe`
- [x] `cargo test --locked -p warp-flow-core`
- [x] `cargo build --locked`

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

## Comments

- 2026-12-19: added the task-scoped Restore last good verb end to end, without
  touching held-result approval (Task 08). `review::ReviewEligibility` gained a
  `restore_last_good` field
  (`RestoreLastGoodEligibility::{Eligible { branch, code_step, reopened }, Refused}`),
  and `review::restore_last_good(issue, task)` returns
  `RestoreLastGoodOutcome::{Applied(RestoreLastGoodApplied), Refused}`; the
  applied payload names the task, the recorded branch, its base commit, the
  code step, the reopened per-task lane, the attempt-window row boundary, the
  durable `restored:` record and the removed worktree. Eligibility is
  read-only and refuses a closed record, an open question, a merge started/
  landed/in flight, an unknown task, a workflow with no enabled per-task code
  step, a task with no recorded branch, a recorded branch that is not this
  task's or does not exist, an issue folder outside a repository, a branch
  checked out in the main checkout or outside the task worktrees folder, and
  a task with no code work (no code row and no commits or uncommitted changes
  on its branch). Request changes and Restart from code keep their wording,
  ordering and behavior.
  The new safe helper in `worktree.rs` reads only the task file's recorded
  branch: `restore_task_branch` force-removes that task's worktree (discarding
  its uncommitted changes, including a stale folder at the exact recorded
  branch path), resets the branch to its fork point with `main` via
  `git branch -f`, never touches `main` or another branch, never pushes and
  leaves the branch record in place so Resume reattaches the recorded branch
  at its base. `task_has_changes` and `restore_blocker` provide the read-only
  checks for eligibility. The action reuses the scheduler runner/run lock,
  `per_task_downstream_of`, `uncomplete_span` and the task-window replay:
  `run.md` gains a `restored:` list (loaded/written by the runner), the exact
  `task_attempt_windows` boundary for the task's lane, `status: paused`,
  `running: code@NN` naming the paused position, and a stop note; no log row,
  session, finding, repair, review artifact, task file, plan or graph is
  rewritten, and every prior row stays in the journal.
  `Host::restore_last_good(issue, task)` re-exports the typed engine types,
  dispatches `ReviewAction::RestoreLastGood` through the Task 05 worker seam
  and per-repository lock, and returns `ReviewActionError::{Refused, Driving,
  Engine}`. Its worker reports the applied action with the host phase and
  status set to Paused and returns without building a driver, so no session
  starts; a later `Host::resume` uses the ordinary resume path and recreates
  the task branch/worktree at its base, running code at attempt 1. Driving
  refusals and the eligibility query return the same sentence for all three
  verbs.
  Both probes use fake harnesses/drivers and no network. `review_probe.rs`
  grew to 42 tests covering committed and uncommitted diff removal on the
  recorded branch, preserved `main`/other task/worktrees, byte-for-byte
  preserved issue files other than `run.md`, durable paused state and window,
  resume recreating the branch at base and running code freshly, the never-
  adopt-an-unrecorded-branch case, and every refusal class with issue + git
  state unchanged. `review_actions_probe.rs` grew to 42 tests covering the
  host worker success with zero drivers/sessions, paused host snapshot,
  durability and resume on a fresh host, every refusal class with no issue,
  ref, worktree, driver or slot mutation, and the driving-worker/eligibility
  consistency checks. Verified after formatting:
  `cargo test --locked -p warp-flow-core --test review_probe` (42 passed),
  `cargo test --locked -p warp-flow --test review_actions_probe` (42 passed),
  `cargo test --locked -p warp-flow-core` (all passed),
  `cargo test --locked -p warp-flow` (all passed), `cargo build --locked`,
  `cargo fmt --all --check`, app clippy (`cargo clippy --locked --all-targets
  -- -D warnings`) and core clippy (`cargo clippy --locked --all-targets -p
  warp-flow-core -- -D warnings`); the only warning is the pre-existing
  manifest `unused dependency warpui-kit-picker`.
