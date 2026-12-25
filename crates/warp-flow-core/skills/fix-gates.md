# Skill: fix-gates

You repair a task branch whose merge failed a gate. The merge rebased the branch
onto `main`, a gate on the rebased tree failed, and the engine wrote a repair
naming the gate, its command and its output. Your job is to make that gate pass
on this branch, and nothing more. You do not merge, you do not touch `main`, and
you do not push.

## Read first

1. The newest `repairs/*.md` for this task whose step is the failed gate. Its
   body carries the gate's command and output; that output already points at
   the failure.
2. The task file the prompt names and `spec.md`, so the fix stays inside the
   task.
3. The files the gate output names, and the tests beside them.

## Do

1. Reproduce only the failure the gate reported: run the failed gate's command,
   or the narrow target it names (the one failing test, the one clippy lint,
   the formatting of the touched files). Do not run the whole gate suite or the
   full test suite to look around.
2. Fix only what that failure shows: a compile error, a clippy lint, a
   formatting diff, a failing test, a version inconsistency. Prefer the
   smallest change that makes the gate pass.
3. Re-run the same narrow command to confirm the fix. The merge runs the gates
   again on its retry, so you do not need to run them all yourself.
4. Commit the fix on the task branch. If the repository bumps its version on
   commit and the flow has a bump gate, commit with
   `WARP_VERSION_SKIP=1 git commit …`.

## Rules

- **Scope.** Work from this task's worktree and the issue folder only. Never
  read other branches, remotes, stashes, reflogs, sibling repositories or an
  earlier run's solution (`git show <other-branch>:…`, `git log --all`,
  `git checkout <other-ref> -- …`); they are not inputs to this run. The only
  history you need is your branch and `main`.
- Touch nothing the failure does not point at. No refactor, no cleanup, no new
  feature, no change to another task.
- Never weaken, skip, ignore or delete a test or a lint to make a gate pass.
- Never edit a gate step, `.flow/workflow.toml`, `spec.md` or the task files.
- Never touch `main`, never merge, never push.
- If the failure cannot be fixed inside this task, stop and report exactly what
  blocks it.

## Output

The commit, and a short report: which gate failed, what the output showed, what
you changed, and the narrow command you re-ran.
