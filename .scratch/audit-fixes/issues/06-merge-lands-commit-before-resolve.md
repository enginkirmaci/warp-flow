# 06: A merge resolves a task only when it landed a commit

**Status:** resolved
**Category:** bug
**Blocked by:** None

## What to build

- Recompute `main..branch` after `git rebase main`. If the rebase dropped
  commits that are already patches on `main` and the branch is now level with
  `main`, return `NothingToDo` (or an explicit refusal), not `Merged`.
- After `git merge --no-ff -m … -- <branch>`, verify that a **new** merge
  commit exists whose second parent is the branch tip and whose first parent
  is the pre-merge `main`; a no-op merge ("Already up to date") must never
  produce `Merged { commit }`.
- Make task resolution safe across the merge record points:
  - resolve the task (`**Status:** resolved`) only after the verified merge
    commit exists;
  - write the `merged` row in an order/reconciliation that cannot leave
    `run.md` saying merged while the task is still ready (which lets
    `resolve-conflict`/`fix-gates` receive ordinary work);
  - `AlreadyMerged` reconciliation remains idempotent and still resolves a
    task whose merge landed before a crash.
- On `AlreadyMerged` with `push = true`, attempt the requested push instead
  of silently finishing without it (and report a push failure like the fresh
  path does).

## Where it lives

- `crates/warp-flow-core/src/merge.rs` — rebase/merge verification, outcome
  handling
- `crates/warp-flow-core/src/run/merge.rs` — record/resolve ordering,
  reconciliation, push
- `crates/warp-flow-core/src/run/merge/tests.rs` — runner-level tests
- `crates/warp-flow-core/tests/merge_probe.rs` — real-git scenarios

## Done when

- [x] A branch whose commits are duplicate patches on `main` (rebase drops
      them) is not reported `Merged`, no task is resolved, and no `merged`
      row is written.
- [x] A merge that creates no new commit cannot produce `Merged`; the test
      fails if the old code is restored.
- [x] A crash/error between the merge commit and the record update leaves
      either (a) no `merged` row but the task resolved, or (b) both; there is
      no state where `merged` is recorded while the task is unresolved and
      can be given to a named repair step.
- [x] `AlreadyMerged` with `push = true` attempts the push and reports a
      failure through the normal failure path.
- [x] Existing merge/chain probes still pass; new tests cover the duplicate
      patch, no-op merge, crash reconciliation and push cases.
- [x] Verification: `cargo test --locked -p warp-flow-core` and
      `cargo test --locked -p warp-flow-core --test merge_probe` pass.

## Dependencies

None.

## Estimated scope

Medium — 4 files.

## Comments

- 2026-12-19: post-rebase ahead check returns NothingToDo when duplicate
  patches were dropped; the merge is verified as a new commit with the
  expected parents; resolve_task runs before the merged row; AlreadyMerged
  reconciliation stays idempotent and honors push=true. New runner and
  merge-probe tests pass (core suite 300 lib + probes).
