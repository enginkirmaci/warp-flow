# PR merge mode is opt-in, opens a pull request, and never auto-merges

_Status: accepted. 2026-12-27. Implemented in `crates/warp-flow-core/src/run/pr.rs`
and the merge step (schema validation, bounded `git`/`gh` commands, PR facts
on the task file, human-merge wait and resume verification, PR-aware
`merge::verify_task_merge`); covered by `crates/warp-flow-core/tests/pr_probe.rs`
and the workflow/CLI probes. `gh pr create` carries `--fill` so it runs
non-interactively; a PR-mode task's merge evidence is its recorded PR facts
plus the verified merge commit instead of a local `Flow-Branch` trailer, and
PR mode ignores the local merge's conflict/gate-repair steps._

## Context

`merge.mode` is `local` and `pr` is refused as unsupported. A team that
protects its main branch cannot use warp-flow's local merge, and a PR mode
puts network state and a state outside the issue folder into the merge step.
The engine's invariants are that a merge is a barrier, that the engine never
force-pushes, and that nothing (especially not the engine) merges without a
person. A PR mode has to keep all three.

## Decision

`merge.mode = "pr"` is opt-in; `local` remains the default. It needs a git
remote (`origin`) and an authenticated `gh` CLI, and only a real merge dispatch
or an explicit resume invokes `gh` — catalog reads, preflight, rendering and
status never start a process or reach the network.

A `mode = "pr"` merge step may not also declare `push = true`: PR mode already
pushes the task branch, and the remote base is merged by the PR rather than
by a local push of `main`. Validation refuses the combination with a message
naming the two fields.

In `pr` mode the merge step, for one task at a time (the merge barrier is
unchanged):

1. Pushes the task's recorded branch to `origin` without force (`git push
   origin <branch>`), refusing on any non-fast-forward or auth failure with the
   command's error.
2. Creates or reuses the task's pull request with `gh pr create --head <branch>
   --base <base>` (idempotent: an existing PR for the head branch is found and
   reused). The PR number and URL are recorded in the task's `**PR:**` line and
   in the merge row of `run.md`, and shown on the run/task surfaces.
3. **Stops and waits for a person to merge the PR.** The step records the wait
   (`**Run stopped:** waiting for PR #N to be merged`) and the run is blocked;
   the engine does not merge, enable auto-merge, approve the PR, dismiss checks
   or poll in the background. There is no timeout that merges it.

An explicit **Resume** (the app's button or `warp-flow-cli run`/`resume`) on a
PR-waiting run asks `gh pr view <N> --json state,mergeCommit,headRefOid`:

- `OPEN` — the run stays waiting; no failure is recorded.
- `MERGED` — the engine verifies the PR's merge commit is an ancestor of the
  base (or that `headRefOid` matches the recorded head and the merge commit is
  recorded by the PR), records `**Merged:** <mergeCommit>` on the task and a
  `merged` row, then continues to the next step. This is the commit ADR-0031's
  verification accepts for a PR merge, together with the recorded PR number
  and head.
- `CLOSED` (unmerged) — the run blocks with a repair naming the closed PR; the
  branch and worktree stay until cleanup or gc.

Each task's PR is independent: one PR in flight for the merge barrier; after it
lands and the person resumes, the next task's PR is opened. A failure of
`git push`, `gh pr create` or `gh pr view` (auth, network, missing binary)
blocks the run naming the command and its stderr; Retry resumes from the same
step without pushing twice or creating a second PR.

Cleanup after an accepted result removes the local worktree and branch as in
`local` mode; it does not delete the remote branch. Nothing in PR mode ever
force-pushes, auto-merges, approves, bypasses checks, or treats an open PR as
landed.
