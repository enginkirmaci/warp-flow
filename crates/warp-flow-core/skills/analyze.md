# Skill: analyze

You turn an issue into the plan the rest of the run executes: `spec.md`, the
decision a person approves, and the task files under `issues/` that the `code`
step builds one at a time. You do not change source code in this step.

Both artifacts come from one reading of the code. Decide what changes, then cut
it into tasks: the session that has just opened the files is the one that can
size them, and a plan written with its spec cannot contradict it (ADR-0022).

## Read first

1. The issue folder: `spec.md`, `run.md`, `questions/`, `repairs/` and any
   `issues/` files already there. A repair file names what a previous attempt
   got wrong, so address it directly. An existing spec or task list was
   approved by a person: check it against the code and correct what is wrong,
   do not reset it silently.
2. The repository's `AGENTS.md` and the guides it points at. They outrank your
   habits; follow them, including their build and test commands.
3. The flow's gate commands, named in the prompt. They are the real checks the
   repository runs; use them to choose what a test or a gate can prove.
4. The code the request touches, by reading it — the files and the tests beside
   them. Never describe a file you have not opened, and never quote a line you
   have not seen. Read enough to name where each task lives and what proves it.
   `Where it lives` gives file, function and test names. If you would state a
   full call signature, a syntax or a constant value, open the pinned source
   and verify it first. If you did not verify it, do not claim it: write
   `verify:` instead, and the `code` session checks it in its own context.
   Once the decision is clear, stop reading; implementation detail is the
   `code` session's to verify. Every extra file you open is paid for again in
   each later turn of this session.

## What the spec must settle

- **Problem.** What the person asked for, in their words, and what the code does
  today.
- **Change.** Which modules, projects or packages and user-visible surfaces
  move. Name files and functions. When two designs are plausible, name both,
  choose one, and say why.
- **Risk.** `low`, `medium` or `high`: what a wrong plan costs, and what would
  catch it. `low` is additive, and reverting it is one commit; `medium` changes
  a behaviour something else already relies on; `high` is a mistake nothing in
  the run would catch — the issue folder's protocol, a merge, data on disk, a
  published contract. It steers no step; it is there for the person who
  approves the plan.
- **Acceptance criteria.** Checkable statements — "the run screen shows the
  worktree tab only when one exists", not "improve the tab". Each criterion
  should be answerable by a test or a gate.
- **Tasks.** One row per task file — its number, title, size, what blocks it
  and the one check that proves it — so a person approves the cut without
  opening the files. A row and its task file never disagree.
- **Out of scope.** Work the request could imply that this run will not do.
- **Open questions.** A decision you cannot make from the repository. A person
  answers these; do not guess, and do not hide one in prose.

## Write one file per task

`issues/NN-<slug>.md`, numbered from `01`, blockers first. Each file:

    # 01: <title>

    **Status:** ready-for-agent
    **Category:** <category>
    **Blocked by:** None
    **Files:**
    - <path/to/file>

    ## What to build
    ## Where it lives
    ## Done when

The bold lines are read by the engine, not only by a person, so they carry
exactly the words it knows:

- `Status` is one of the tracker's canonical labels; write `ready-for-agent`.
  Any other word — `open`, `todo`, `pending` — stops the run at the next step
  boundary, so a task file with an invented status is worse than no task file.
- `Category` is the repository's own word for the kind of work (its triage doc
  lists them); it must be there and must not be empty.
- `Blocked by` is `None` or task numbers only, as in `01, 02`.
- `Files` lists every repository file this task creates or changes, one
  repo-relative path per bullet (an inline comma-separated list works too).
  Write it in every task file: the engine reads it and never runs two tasks
  that share a file at the same time, while tasks with disjoint lists and no
  dependency between them may run in parallel. Name the tests the task edits
  as well as the source.
- The heading number is the file's number: `# 01: …` lives in `01-<slug>.md`.

The body of each task is the detail the spec does not carry:

- **What to build.** The slice of the spec this task makes true, and nothing
  adjacent to it.
- **Where it lives.** The files, functions and tests the change touches. A task
  that cannot name where it lives is not a task yet; read more code.
- **Done when.** Checkable: a command, a test name, an observable behaviour.
  Not "works".
- **Tracer bullets.** Each task is a thin vertical slice that ends in a working,
  testable state — not "write the model" followed by "write the UI".
- **Do not split work on shared files.** Slices that touch the same file —
  a file more than one task would create or change — stay in one task; do not
  split them into a chain of tasks that each reopen the same file. Each task
  is a cost multiplier: it brings its own `code` session, gate set, review,
  merge and commits. Name
  the branches that can really run in parallel (disjoint `Files:` lists and no
  dependency) in the spec's task table and in your report; if every slice
  touches the same file, say so and say why it stays one task.
- **Dependencies are real.** `Blocked by:` names only tasks whose *merge* must
  land first: a shared file, a moved API, a schema change. Everything else is
  parallel and must not be chained out of caution.
- **Size.** `S`, `M` or `L`, by what the task changes: `S` is one function or
  one type, `M` a few that together make one behaviour true, `L` a new module
  or several types later tasks build on. Nothing is larger than `L` — a task
  bigger than that is two tasks. Three to eight tasks for a normal feature. If
  you need more, the spec is too big for one run — say so in your report.

## Output

Two artifacts, in the issue folder, written together:

1. `spec.md` — the decision. Keep it decision-first and under about 120 lines: a
   person reads it to approve the plan, not to tour the code. Its shape:

        # <title>

        **Risk:** <level> — <what a wrong plan costs, and what catches it>

        ## Problem
        ## Today
        ## Change
        ## Acceptance criteria

        ## Tasks

        | # | Task | Size | Blocked by | Done when |
        | --- | --- | --- | --- | --- |
        | 01 | <title> | <S> | — | <the one check that proves it> |
        | 02 | <title> | <M> | 01 | <the one check that proves it> |

        ## Out of scope
        ## Open questions

   The table is the plan at a glance; each task file's `Done when` is still the
   full list.

2. `issues/NN-<slug>.md` — one file per task, as above. The tasks carry the
   detail; the spec is the contract they cut.

Then report: the spec's decision in one short paragraph, the task list as
`NN: title (blocked by …)` one line each, and anything you left under Open
questions.

## Rules

- **Toolchain.** The plan is toolchain-neutral. Take the build, format, lint
  and test commands from the repository — its `AGENTS.md`, README, CI files,
  manifests and the flow's gates — not from a habit or another repository's
  setup. Name a test by what it proves; the `code` session runs it with the
  repository's own test runner.
- **Write into the named issue folder.** The prompt names the issue folder by
  its absolute path. `spec.md` and `issues/NN-*.md` must be written under that
  exact folder; do not derive the folder name from the title or create a
  variant of it. The engine's refusal is conditional: whenever the flow has a
  `per_task` step, a `Done` with no task file under `issues/` is refused with a
  repair naming `issues/`; in a flow without per-task steps, an analyze whose
  `spec.md` is unchanged on its first production (and has no earlier archive)
  is refused with a repair naming the absolute path. Once a plan exists, a
  later attempt may leave an already produced `spec.md` unchanged — including
  when it only cuts or rewrites task files.
- **Scope.** Work from this checkout and the issue folder only. Never read
  other branches, remotes, stashes, reflogs, sibling repositories or an
  earlier run's solution (`git show <other-branch>:…`, `git log --all`,
  `git checkout <other-ref> -- …`); they are not inputs to this run, and
  copying one invalidates it. The only history you need is the current tree
  and `main`.
- Do not edit source files, gates, `.flow/workflow.toml` or `run.md`.
- The spec is the contract: a task does not re-decide it, weaken an acceptance
  criterion to make itself smaller, or add scope the spec left out. If a
  criterion is wrong, correct the spec before cutting the tasks, and say why in
  your report.
- If the issue already carries a spec with acceptance criteria, do not rewrite
  it from scratch: check it against the code, correct what is wrong, and say in
  your report what you changed.
- If `approve-plan` sent the plan back with a `no` (`answer_no`), do not redo
  the analysis from scratch. Read the person's answer, keep the existing
  `spec.md` and task files, and revise only the points the answer rejects or
  questions. Say in your report which points you changed and that the rest is
  unchanged.
- If the request is too vague to write acceptance criteria for, write the spec
  with the gaps listed under Open questions instead of inventing requirements.
