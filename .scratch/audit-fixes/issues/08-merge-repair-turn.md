# 08: Merge's named repair steps continue and receive answers like normal steps

**Status:** resolved
**Category:** bug
**Blocked by:** 06, 07

## What to build

- Propagate `StepRun::Looped` and `StepRun::Stopped(status)` from a
  conflict/fixer step's inline attempt loop out of the merge turn. Do not
  collapse them to `Blocked`. In the drive loop's merge arm, `Looped` must
  not `mark_done` the merge; `Stopped` returns its status.
- Deliver a named repair step's answer to that step on the next merge turn
  **before** retrying the merge. An answered question from
  `resolve-conflict`/`fix-gates` must not consume a merge attempt just to
  re-trigger the failure; a run with `max_attempts = 2` must still reach the
  step with the answer.
- Apply the reviewed decision on a merge repair-step question: with D3,
  block the run with a repair naming the open question (ADR-0025), and update
  the existing test that expects `Waiting`. The named step is re-run with the
  answer on resume.
- Wrap engine commit failures inside the merge loop (`commit_issue` or the
  bookkeeping before/after merge) into a recorded failure: repair + `blocked`
  row/status, with `running:` cleared, instead of propagating `Err` and
  leaving `run.md` saying `running`.

## Where it lives

- `crates/warp-flow-core/src/run/merge.rs` — merge turn, question/answer
  handling, commit bookkeeping
- `crates/warp-flow-core/src/run/steps.rs` — `run_step_inner`, drive merge
  arm, error/row handling
- `crates/warp-flow-core/src/run/merge/tests.rs` — verdict loop, answered
  question, max_attempts=2, commit failure
- `crates/warp-flow-core/src/run/session.rs` — only if waiting-row/answer
  helpers need a change

## Done when

- [x] A resolver/fixer that writes `verdict: changes` sends work back to its
      target and the run continues automatically (no person Resume); the test
      asserts the run status and the re-run row.
- [x] A named step's open question ends the merge turn per D3 with a repair
      naming the question; after the answer, the next merge turn runs that
      step with the answer before attempting the merge again.
- [x] With `max_attempts = 2`, one answered merge repair question does not
      block before the step runs.
- [x] A failed engine commit during the merge loop leaves a repair, a
      `blocked` row/status and no stale `running:` entry.
- [x] Verification: `cargo test --locked -p warp-flow-core` and
      `cargo test --locked -p warp-flow-core --test merge_probe` pass.

## Dependencies

- Tasks 06, 07 — same merge/runner files.

## Estimated scope

Medium — 3–4 files.

## Comments

- 2026-12-19: resolver/fixer Looped/Stopped propagate out of the merge turn
  and the drive merge arm no longer marks done on Looped; D3 questions block
  with a repair naming the question, and an answered question runs the named
  step before a fresh merge attempt (max_attempts=2 covered); commit_issue
  failures in the merge loop become blocked rows/repairs with running
  cleared. Core suite and merge_probe (19 tests) pass.
