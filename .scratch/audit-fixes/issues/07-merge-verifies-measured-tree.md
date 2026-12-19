# 07: Merge refuses a worktree or main checkout it did not measure

**Status:** resolved
**Category:** bug
**Blocked by:** 06

## What to build

- After the per-task gates run in the task worktree, verify the worktree is
  still clean (`git status --porcelain` reports no uncommitted/untracked
  files) and still on the recorded branch. A gate that edits files without
  committing must not have those edits silently dropped by a merge of the
  branch ref.
- Before `git merge`, re-check the main checkout: HEAD is still `main` and the
  tree is clean outside `.scratch/`. A gate or other process that switched
  branches or dirtied the main checkout must stop the merge.
- Surface either refusal as a failed merge attempt with a repair naming the
  offending paths/branch, never as a silent success. Map it to a failure
  outcome the runner understands (`dirty` or `failed`) without resolving the
  task.

## Where it lives

- `crates/warp-flow-core/src/merge.rs` — post-gate checks and a new/changed
  `MergeOutcome`
- `crates/warp-flow-core/src/run/merge.rs` — map the outcome to a repair
- `crates/warp-flow-core/tests/merge_probe.rs` — gate that dirties the
  worktree / changes main
- `crates/warp-flow-core/src/run/merge/tests.rs` — runner-level repair/status
  assertions

## Done when

- [x] A per-task gate that leaves an uncommitted file in the task worktree
      blocks with a repair naming the path; main receives no merge commit and
      the task stays unresolved.
- [x] A gate that dirties the main checkout or checks out another branch
      blocks with a repair naming what changed; no merge commit is created.
- [x] A clean rebased branch with passing gates still merges as before.
- [x] Verification: `cargo test --locked -p warp-flow-core` and
      `cargo test --locked -p warp-flow-core --test merge_probe` pass.

## Dependencies

- Task 06 — same merge/runner files and outcome types.

## Estimated scope

Small/Medium — 4 files.

## Comments

- 2026-12-19: post-gate checks reject a dirty task worktree
  (MergeOutcome::DirtyWorktree), a dirty main checkout (DirtyMain) and a main
  checkout no longer on main (NotOnMain); the runner blocks with repairs and
  resolves nothing. merge_probe covers the dirty-worktree, dirty-main and
  branch-switch cases plus the clean path.
