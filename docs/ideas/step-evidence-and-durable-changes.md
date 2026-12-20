# Step Evidence and Durable Changes

## Problem Statement

How might a developer who inspects a finished run after the fact — even after
the task branch has been merged and cleaned up — see, for every step, what it
ran, what it produced, what it changed and how long it actually took, then
jump straight from a step's changed files to the detailed diff in Changes?

The concrete case is run
`bu-yanlardaki-bosluklari-alalim-iki-tarafa-da-ya-2` in `warp-notes`. The run
merged its task and is waiting at `approve-result`. Three things are missing:

- **Changes is empty.** `task_diff` uses `git diff main...branch`; once the
  branch is merged it is an ancestor of `main`, so the diff is zero. The same
  run shows 3 files, +89/−3 with `ca68d46^1..ca68d46`, and nothing with
  `main...agent/01-...`.
- **Passing gate output is discarded.** `gate.rs` captures the last 20 lines,
  but `GateOutcome::Passed { took }` throws the tail and the duration away;
  only a failed gate writes its tail into a repair file.
- **Durations are not real.** `run.md` records only the outcome timestamp
  (`At`) per row. The UI derives a "duration" from the span between recorded
  timestamps, which is usually empty or misleading (several rows share one
  second; a question step spans hours of human wait).

Target user: the developer who reviews a run after it finished (not only the
operator answering a gate while it runs).

Success: after merge and cleanup, selecting any step in Run shows its
kind-specific evidence, its real duration, and its changed files; opening a
file lands on that task and file in Changes with a readable diff. Where no
evidence was recorded, the UI says so instead of showing generic prose.

## Recommended Direction

Direction A: **record per-step evidence, derive diffs from recorded git
references, and surface both in Run with a link into Changes.**

The engine's scheduler — already the only writer of the issue folder — writes
one markdown evidence file per step/task (for example
`steps/test-task-01.md`) under the issue folder. The file has structured front
matter for the latest attempt (`step`, `task`, `kind`, `outcome`, `started`,
`finished`, `duration_ms`, `exit_code`, `waited_ms`) and one section per
attempt. A gate attempt records its command, exit code, real `took` time and
the last 20 lines of output, on pass and on failure. A harness attempt records
its real start/finish, duration, session reference, commit and base SHAs, and
changed-file summary. A question attempt records the wait separately from the
answer. The scheduler stamps the attempt at dispatch and at report; the gate
worker returns the 20-line tail and `took` for a pass; the merge turn records
the merge commit it already holds. The task file gains engine-owned
`**Base:**` and `**Merged:**` reference lines (proposal) alongside the
existing `**Branch:**` line.

Changes resolves one task's diff through one resolver: recorded base to branch
tip while the branch exists, otherwise recorded base to the recorded merge
commit. A merge commit keeps the objects reachable from `main` after cleanup
deletes the branch and worktree. Runs that predate the reference lines fall
back to the current branch diff, and when that is empty they explain why
rather than pretending there were no changes.

In Run, the selected-step record renders evidence by step kind instead of
generic outcome prose: the gate shows its last 20 lines and duration under the
command; code shows its artifacts, commit facts, file stats and a first-hunk
preview; a question shows the answer and how long it waited. "Open in Changes"
selects the task and file there. Durations in the header and rail come from
recorded timestamps, never from a span between unrelated rows; when a step has
no recorded timing the UI says so.

Why this over B (storing full patches in the issue folder): A does not copy
git history, keeps the durable state to markdown plus git references, and
still covers merged work after cleanup. Why not C (a unified Run/Changes
workspace): it is a larger UI refactor on top of the same data layer and can
follow once the evidence exists.

Builds on: `crates/warp-flow-core/src/gate.rs` (20-line tail, `took`),
`run/steps.rs` (dispatch, report, worktree and merge turns),
`run/merge.rs` (`MergeOutcome::Merged { commit }`), `artifact.rs` (task
fields), `core::diff`, `src/ui/run_record.rs`, `src/ui/task_read.rs` and
`src/ui/screens/changes.rs`.

## Key Assumptions to Validate

- [ ] **Dealbreaker — timing is possible for every kind.** The scheduler can
  stamp start and finish around each dispatched attempt, including harness
  runs, and keep human wait for questions out of the duration. Test: a run
  with a harness step and an answered question; assert `duration_ms` covers
  work only and `waited_ms` is recorded separately.
- [ ] **Dealbreaker — a passing gate can keep its tail.** `GateOutcome::Passed`
  can carry the tail and `took` (or an evidence event beside it) without
  changing pass/fail semantics. Test: a passing gate writes its last 20 lines
  and exit code 0 to the evidence file.
- [ ] **Dealbreaker — base and merge SHAs survive cleanup.** The base SHA is
  captured when the worktree is first created, the merge SHA at merge, and
  the diff between them works after the worktree and branch are removed. Test:
  in a temporary repository create a task branch, commit, merge, remove the
  worktree and branch, and read a non-empty diff from the recorded SHAs.
- [ ] **Adding evidence files fits the record rules.** New `steps/` files are
  written only by the scheduler, are picked up by the scanner, are committed
  at the existing record/merge/done points and do not pollute the Documents
  list. Test: scan and render an issue folder containing a step evidence file.
- [ ] **20 lines are enough for a passing gate.** Validate against one real
  run's successful gate output; if the useful context routinely sits earlier,
  revisit the cap (tam log was deliberately left out).
- [ ] **Duration semantics are agreed.** Human wait is excluded from a
  question step's duration and shown separately; parallel task attempts have
  their own duration. Confirm with the user before the spec.
- [ ] **Post-hoc inspection is mostly about merged runs.** Unmerged or
  abandoned work whose branch was deleted may lose its diff; an honest gap is
  acceptable for MVP.

## MVP Scope

Engine:

1. Record attempt timing (`started`, `finished`, `duration_ms`; `waited_ms`
   for questions) and gate evidence (command, exit code, `took`, 20-line tail
   on pass and fail).
2. Write `steps/<step>[-task-NN].md` evidence files, one per step/task, with
   an attempt section each; scheduler stays the only writer.
3. Record base and merge references on the task record; change
   `task_diff`/its callers to resolve base→branch, else base→merge commit,
   else the branch diff, and report why a diff is unavailable.
4. Keep the old run record readable: absent evidence produces a named gap,
   not fabricated values.

UI:

5. Run selected-step record: real duration in the header and rail; gate
   command, duration and tail under the step; code artifacts with file stats,
   a first-hunk preview and an "Open in Changes" action; question answer and
   wait time.
6. Rail durations use recorded timings only.
7. Changes selects the task and file handed over from Run and shows the
   resolved diff; an unavailable diff names the missing reference.

Tests: core evidence-writer and diff-resolver tests; app probes for the gate
tail, a code step's preview, recorded duration, the honest-gap line and the
Run→Changes selection. Run `cargo test --locked -p warp-flow-core` and
`cargo test --locked -p warp-flow`.

## Not Doing (and Why)

- **Storing full gate logs** — the chosen 20-line tail is enough for
  inspecting a pass; failures already keep their tail in a repair file.
- **Full patch snapshots in the issue folder (Direction B)** — duplicates git,
  makes large/binary diffs awkward in markdown, and is not needed for merged
  work that keeps its merge commit.
- **A unified Run/Changes workspace (Direction C)** — a bigger UI refactor;
  revisit after the evidence layer exists.
- **Backfilling durations or gate output for old runs** — those data were
  never recorded; fabricating them would break the "engine facts, not prose"
  rule.
- **Live evidence while a step runs** — the existing live log keeps its job;
  this project is about the durable, post-hoc record.
- **Redesigning Documents or changing review actions** — out of scope.

## Open Questions

- Should a run's merged diff be recovered best-effort from existing merge
  commits (`merge^1..merge`) for old runs that lack a base record, or should
  old runs simply show the honest gap?
- Evidence files in `steps/`: one file per step/task with attempt sections
  (proposal), or one file per attempt?
- Should step evidence files also appear in Documents (read-only), or only
  feed the Run and Changes readers?
- Should the Run→Changes link stop at the file (proposal for MVP) or support
  highlighting a specific hunk?
- Are `**Base:**` and `**Merged:**` on the task file the right home for the
  references, or should they live only in the step evidence file?
