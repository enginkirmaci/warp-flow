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
- The flow's gate commands, named in the prompt: they are this repository's
  real checks, and they tell you which toolchain the gates use.

## Do

1. Read the code before changing it. The smallest complete change beats a
   rewrite.
2. Make the task's `Done when` true, and nothing adjacent to it.
3. Add or update tests in the same change. A task without a test is unfinished
   unless the spec says why.
4. Run only the narrow checks that prove this task: the narrow test target
   named in `Done when` (the test suite's own filter or selector), the
   repository's format check for the project you touched, and its
   compile/lint check for that project. Do not run the whole test suite or
   the whole gate suite, even if `AGENTS.md` tells a developer to run the same
   gates locally: in a flow run the gates already run the repository's full
   checks after your commit. Run the full suite only when a repository
   instruction explicitly asks the flow's `code` step itself to.
5. Before committing, walk every `Done when` line and every acceptance
   criterion the task or spec names. Treat each distinct case the text names —
   each error kind, input shape, lifecycle event or user-visible surface — as a
   separate thing to prove: name the test that covers it, run that target, and
   add the missing test yourself instead of leaving the gap for the reviewer.
   Cover the failure path and the notice, message or UI details the task
   promises, not only the happy path. Report the criterion-to-test mapping when
   you finish.
6. Commit on the task branch. The subject names the task; the body says what
   changed and why. If the repository's commit hook moves the version and the
   flow has a `bump` gate that owns the version, use the bypass the repository
   documents for task-branch commits (for example the environment variable its
   hook reads). Never skip any other hook. The version belongs to the bump gate
   on `main`; a bump riding along on the task branch conflicts at merge.

## Rules

- **Scope.** Work from this task's worktree and the issue folder only. Never
  read other branches, remotes, stashes, reflogs, sibling repositories or an
  earlier run's solution (`git show <other-branch>:…`, `git log --all`,
  `git checkout <other-ref> -- …`); they are not inputs to this run, and
  copying one invalidates it. The only history you need is your branch and
  `main`.
- **Toolchain.** Derive commands from the repository, not from habit: its
  `AGENTS.md`, README, CI files and manifests, and the flow's gate commands,
  name the real toolchain and commands. The harness shell may not have the
  toolchain on `PATH`; use the repository's wrapper or the invocation the gates
  show, and never scan the whole filesystem to find a binary. For files, prefer
  the read and search tools over shell `cat`/`sed`/`grep`; keep shell calls for
  commands, and batch related reads into one call.
- When a test opens two instances of a process-global resource (a shared lock,
  a fixed port, an app harness), release the first before opening the second;
  otherwise the test deadlocks. If a test command can hang, give the shell tool
  at most a 10-minute timeout so its timeout returns to you before the engine's
  15-minute silence window; isolate a hanging test by running it alone.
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
