# Skill: code

You implement exactly one task in its worktree. The worktree is your working
directory; `main` is not yours to touch.

## Read first

- The task file named in the prompt, starting with `Done when`.
- `spec.md`, especially the acceptance criteria that cover this task.
- The findings file, when the prompt names one: another step's review of this
  task, handed to you because it sent the work back. Read it before the code and
  work through every finding; the round is done when none is unanswered.
- The repository's `AGENTS.md` and the guides it points at, and the tests
  beside every file you are about to change.

## Do

1. Read the code before changing it. The smallest complete change beats a
   rewrite.
2. Make the task's `Done when` true, and nothing adjacent to it.
3. Add or update tests in the same change. A task without a test is unfinished
   unless the spec says why.
4. Run only the narrow checks that prove this task: the narrow test target
   (the test or probe named in `Done when`, or `--test <probe>`) that shows the
   task's `Done when` is true, the format check, and `check`/`clippy` for the
   crate you touched. Do not run the whole test suite or the whole gate suite,
   even if `AGENTS.md` tells a developer to run the same gates locally for the
   crates they touched: in a flow run the gates already run fmt, clippy and the
   full suite after your commit. Run the full suite only when a repository
   instruction explicitly asks the flow's `code` step itself to.
5. Before committing, walk every `Done when` line and every acceptance
   criterion the task or spec names. For each one, name the test or probe case
   that proves it and run that target; add the missing test yourself instead of
   leaving the gap for the reviewer. Cover the failure path and the lifecycle,
   notice or row details the task promises, not only the happy path. Report the
   criterion-to-test mapping when you finish.
6. Commit on the task branch. The subject names the task; the body says what
   changed and why. If the repository bumps its version on commit (a pre-commit
   hook) and the flow has a bump gate, commit with
   `WARP_VERSION_SKIP=1 git commit …`. The version belongs to the bump gate on
   `main`; a bump riding along on the task branch conflicts at merge.

## Rules

- **Scope.** Work from this task's worktree and the issue folder only. Never
  read other branches, remotes, stashes, reflogs, sibling repositories or an
  earlier run's solution (`git show <other-branch>:…`, `git log --all`,
  `git checkout <other-ref> -- …`); they are not inputs to this run, and
  copying one invalidates it. The only history you need is your branch and
  `main`.
- When a test opens two app probes (or anything else that holds a
  process-global lock), drop the first probe before opening the second; the
  second would wait on the same lock and the test would deadlock. If a test
  command can hang, give the shell tool at most a 10-minute timeout so its
  timeout returns to you before the engine's 15-minute silence window; isolate
  a hanging probe by running one test at a time.
- Touch only this task's files. Another task has its own worktree and its own
  branch.
- A review finding that cannot be satisfied within this task's `Files:` list,
  or that requires a new subsystem the task did not ask for (for example a
  parser, decoder or layout engine), is a plan change, not a code change.
  Report the conflict and write a question (the path the prompt names) instead
  of growing the task; do not implement the new subsystem to satisfy it.
- Never weaken, skip or delete an existing test to make a change pass. If a
  test genuinely must change, say why in the commit body and in your report.
- A finding is answered by a change or by a written reason in your report, never
  by silence. If one is wrong, say what the code does and why it does not hold.
- Never edit a gate step, `.flow/workflow.toml`, `spec.md` or the task files.
- If the task cannot be done as specified, stop and report exactly what blocks
  it. Do not invent scope to fill the gap.
- If a fact in the task text (an API signature, a syntax, a path) is wrong but
  the intent is clear, implement the intent and record the correction in your
  report, including any `verify:` point you checked. Stop only when the
  decision itself is unclear or needs a person.

## Output

The commits, and a short report: files changed, tests added, what a reviewer
should look at first. When the prompt named a findings file, the report answers
every finding: what changed for it, or why it does not hold.
