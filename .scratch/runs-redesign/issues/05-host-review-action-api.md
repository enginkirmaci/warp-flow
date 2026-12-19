# 05: Host review-action API

**Status:** resolved
**Category:** enhancement
**Blocked by:** 04
**Source:** [`SPEC-review-actions.md`](../../../spec/SPEC-review-actions.md)

## What to build

Expose the engine's review action through `Host` as the only app-side writer:

- Add typed host methods for the read-only eligibility query and for Request
  changes (the other verbs land in Tasks 06–08). The real action runs in a host
  worker under the existing per-repository lock, prepares the run, invokes the
  core action and drives the run if the action says work should continue.
- If a worker is already actively driving the run/repository, refuse cleanly
  with a sentence (the UI can offer the action again after the run stops);
  do not race the engine or write a command file. Validation errors are
  returned; later engine/turn failures surface through the existing host
  snapshot/log path.
- Keep start/resume/retry/pause/abandon/answer behavior and error wording
  unchanged. Add a host probe for the Request-changes success, each refusal,
  eligibility and no-leaked-worker behavior using a scratch repo and a fake
  harness/driver.

## Acceptance criteria

- [x] `Host` exposes typed eligibility and Request-changes methods; the
      action invokes the Task 04 core engine and returns a clear result.
- [x] No app view or host command file writes `run.md` or task branches; the
      engine is the writer and the action survives restart.
- [x] Actively driving runs are refused without racing the worker; existing
      host verbs keep their behavior and tests.
- [x] `tests/review_actions_probe.rs` proves success, refusals, eligibility
      and worker cleanup; no network or model is used.

## Verification

- [x] `cargo test --locked -p warp-flow --test review_actions_probe --test host_probe`
- [x] `cargo test --locked -p warp-flow-core`
- [x] `cargo build --locked`

## Where it lives

- `src/host.rs` — typed methods, worker action seam, eligibility wiring
- `tests/review_actions_probe.rs` (new)

## Dependencies

- 04 — engine Request-changes and eligibility API.

## Estimated scope

Medium — 2 files, host seam and probe.

## Comments

- 2026-12-19: added the typed host surface:
  `Host::review_eligibility(issue, task) -> Result<ReviewEligibility,
  ReviewActionError>` is the read-only query (no worker, no writes) and
  `Host::request_changes(issue, task, note) -> Result<RequestChangesApplied,
  ReviewActionError>` is the first review verb. `ReviewActionError` is typed
  (`Refused { reason }`, `Driving { reason }`, `Engine(String)` with `Display`
  and `Error`), and the host re-exports the core `review` outcome/eligibility
  types. Empty and whitespace-only notes are refused in the host with the
  engine's sentence before any worker starts.
  The internal seam is event-shaped for Tasks 06–08: `ReviewAction` (`apply`),
  `ReviewActionDecision::{Continue, Refused}`, `ReviewActionApplied` (one
  applied variant per verb) and `ReviewWorkerReport::{Applied, Refused,
  Failed}`. A real action runs on a `warp-flow-review-*` host worker under the
  host's per-repository `runs` lock: the lock is held from the busy check to
  the slot install, the worker calls `prepare` and the Task 04
  `review::request_changes`, reports the engine's decision before driving, and
  only on `Continue` resets the run state, creates the driver with
  `DriveMode::Resume(ResumeReason::Continue)` and drives the continuation.
  Validation/refusals are returned synchronously; a driver/turn failure after
  the action surfaces through the existing snapshot error/log path. The worker
  reports before it drives, so no command file is written and the engine stays
  the only writer of `run.md`, findings and branches. A refused action joins
  its worker and touches no slot or file. A driving worker (this run or
  another issue in the same repository) is refused with a sentence naming the
  repository, run and phase, and the eligibility query reports the same
  refusal; the action is allowed again once that worker stops. Existing
  start/resume/retry/pause/abandon/answer code, wording and tests are
  unchanged.
  `tests/review_actions_probe.rs` (18 tests, scratch repo, fake
  harness/driver, no network/model) proves: read-only eligibility; Request
  changes applied through the worker with only the selected task's code/review
  rerunning, the finding named in the next code prompt and task 02 untouched;
  durability across a fresh host with round 2 applied and the budget then
  spent; every refusal (empty note, unstarted run, unknown task, closed
  record, open question, missing artifact, missing `verdict_changes` edge,
  workflow without a review step, incomplete review, spent budget, merge
  started/landed/in-flight) leaving the issue folder byte-for-byte unchanged
  with no driver and no host slot; an actively driving same-issue worker and a
  driving worker in another issue of the same repository both refused without
  racing, then the action succeeding after the repository worker stops; and a
  later turn failure reaching the snapshot as `Failed`. Verified:
  `cargo test --locked -p warp-flow --test review_actions_probe --test
  host_probe` (18 + 14 passed), `cargo test --locked -p warp-flow-core` (all
  passed), `cargo test --locked -p warp-flow` (all passed), `cargo build
  --locked`, `cargo fmt --all --check`, `cargo clippy --locked --all-targets --
  -D warnings` and core clippy `-D warnings` (the only warning is the
  pre-existing manifest `unused dependency warpui-kit-picker`).
