# Spec Delta: Step evidence and durable changes — V1

Status: implemented  
Date: 2026-12-21  
Source idea: [`docs/ideas/step-evidence-and-durable-changes.md`](docs/ideas/step-evidence-and-durable-changes.md)  
Inherits: [`SPEC.md`](SPEC.md), [`spec/SPEC-run-workspace.md`](spec/SPEC-run-workspace.md),
[`spec/SPEC-changes.md`](spec/SPEC-changes.md)

## Objective

Make a finished run explain itself after the fact. A developer who opens a run
after its task branch has been merged — and after cleanup has deleted the
branch and worktree — must be able to see, for every step, what it ran, how
long it actually took, what it printed or produced, what it changed, and jump
from a step's changed file into the detailed diff in Changes.

Three concrete failures motivate this delta:

- **Changes is empty after a merge.** `task_diff` compares `main...branch`;
  once the branch is merged it is an ancestor of `main`, so the diff is zero.
  Run `bu-yanlardaki-bosluklari-alalim-iki-tarafa-da-ya-2` in `warp-notes`
  shows nothing, while `ca68d46^1..ca68d46` has 3 files, +89/−3.
- **Passing gate output is discarded.** `gate.rs` captures the last 20 lines,
  but `GateOutcome::Passed` keeps only `took`; only a failed gate keeps its
  tail in a repair file.
- **Durations are not real.** `run.md` records only an outcome timestamp, and
  the UI derives a "duration" from the span between unrelated rows. Several
  steps share one second; a question step spans hours of human wait.

Target user: the developer who reviews a run after it finished, not only the
operator answering a gate while it runs.

## Current Behavior

- `crates/warp-flow-core/src/diff.rs` reads a task's branch and diffs
  `main...branch`; the task file records only `**Branch:**`.
- `crates/warp-flow-core/src/gate.rs` keeps a 20-line tail in memory and drops
  it when the gate passes.
- `crates/warp-flow-core/src/run/` writes `run.md` rows with only `At`,
  `sessions/<step>[-task-NN].md`, `repairs/<NN>.md` and questions; there is no
  per-step evidence file.
- `src/ui/run_record.rs` and `src/ui/run_rail.rs` derive duration by spanning
  rows, sessions and repairs; `src/ui/screens/changes.rs` renders the branch
  diff only.

## New Behavior

### Engine references

- A task file may carry two engine-owned SHA fields beside `**Branch:**`:
  `**Base:**` (the commit the task branch forked from) and `**Merged:**` (the
  merge commit that landed it). A SHA is 7–64 ASCII hex characters; a malformed
  value is a malformed task, not a silently ignored line.
- The first worktree creation for a task records its HEAD as `**Base:**` before
  the branch is recorded. A successful merge or an `already merged`
  reconciliation records the landed commit as `**Merged:**`.

### Durable step evidence

- The scheduler writes one markdown evidence file per step and task — or per
  step when it runs once — at `steps/<step>[-task-NN].md`, the same naming
  shape as `sessions/`. The newest attempt rewrites it; every attempt's own
  copy is kept at `attempts/<step>[-task-NN]-a<N>.md`. `N` counts that step and
  task's attempts over the whole run, including attempts that took a
  `verdict_changes` edge; the engine's `attempt` front-matter field remains the
  window attempt, which resets after a send-back.
- Every harness attempt's session record is likewise copied to
  `attempts/<step>[-task-NN]-a<N>-session.md`. An artifact a harness step
  produced (`produces`, for example `review-01.md`) is copied to
  `attempts/<artifact>-a<N>.md` when that attempt changed it; a failed
  attempt that never rewrote the artifact does not create a copy. The
  canonical `sessions/<step>[-task-NN].md` and produced artifact keep
  describing the newest attempt.
- The file has front matter for the latest attempt: `step`, `task` (per task),
  `kind`, `attempt`, `outcome`, `started`, `finished`, `duration_ms`,
  `waited_ms` (question steps), `command`, `exit_code` (gates), `session`
  (harness) and `commit` (merge). The body carries a short human-readable
  summary and, for a gate, the last 20 lines of combined stdout/stderr under a
  fixed `## Output (last 20 lines)` heading. The output is the raw text after
  that heading.
- A gate records its command, exit code (when it exited), its real `took`
  duration and the 20-line tail on **pass and on failure**. A timeout records
  the duration and outcome but no exit code or log artifact. A gate that
  produced output also keeps a bounded, redacted full combined log at
  `attempts/<step>[-task-NN]-a<N>-gate.log` (the last `gate::FULL_LOG_BYTES`,
  2 MiB); the evidence records its relative path in `output_log:` and sets
  `output_truncated: true` when the bound dropped the beginning of the output.
  The 20-line tail stays in the evidence body as the fallback for records
  written before full logs were kept.
- A harness attempt records its real measured duration and session id. A merge
  records its commit. A question step records when it was asked and, once
  answered, `waited_ms`; human wait is never added to `duration_ms`.
- The scheduler thread remains the only writer. Evidence writes are best
  effort like session writes: a failure is logged, not turned into a failed
  step. Evidence lives under the issue folder and is committed with the
  existing issue-folder commit points.

### Changes that survive merge and cleanup

- `task_diff` resolves one task's diff through recorded references:
  1. recorded `**Base:**` to the recorded `**Merged:**` commit when present;
  2. otherwise recorded `**Base:**` to the branch while the branch exists;
  3. otherwise, with no recorded base, the legacy `main...branch` diff;
  4. for a legacy branch without a base that is already merged, recover the
     merge commit whose parent is the branch tip and diff its first parent to
     the branch tip.
- A recorded `**Merged:**` commit is enough to show a task's diff after cleanup
  deleted its branch and worktree.
- `TaskDiff::exists` keeps its meaning: the task's branch ref exists. A new
  availability reading says whether a diff could be read, with a one-line
  `note` when it could not (for example, a branch gone with no recorded base or
  merge commit). Unavailable diffs are explained, never shown as "no changes".
  The displayed base names the recorded base commit when one is used.

### Surfaces

- The store scans `steps/*.md` into the run as step evidence. Evidence files do
  not enter the Documents list.
- The Run step record shows the latest attempt's recorded duration in its
  header and the rail; the old timestamp-span duration is removed. A question
  step shows its wait separately.
- A gate step shows the recorded 20-line output (pass or fail), exit code and
  duration under its command. A gate with no recorded evidence says that no
  output was recorded instead of showing generic prose.
- A per-task step's Changed files section uses the resolved diff, so a merged
  task's files still appear. Each changed file opens inline as before and
  offers **Open in Changes**, which switches to the Changes tab with that task
  and file selected. The section also offers a task-level **Open in Changes**.
- Changes renders the resolved diff and shows the unavailable `note` when one
  exists, including for a resolved task after cleanup.
- Every honest gap is a real sentence naming what was not recorded; no fake
  duration, output or diff is invented for old runs.

## Success Criteria

- A passing gate in a core run writes `steps/<step>[-task-NN].md` with exit
  code 0, a positive real duration and the last 20 lines of its output, and a
  bounded, redacted `attempts/<step>[-task-NN]-a<N>-gate.log` named by
  `output_log:`; a failing gate writes the same with its exit code and tail.
  A harness run
  writes its measured duration and session id; a question step writes its wait.
- A second attempt keeps the first attempt's step evidence, session record and
  produced artifact under `attempts/`, while `steps/`, `sessions/` and the
  produced artifact show the newest attempt; a failed attempt that never
  rewrote the artifact does not create a copy for that attempt. The summary
  stays byte-identical because it still reads only the canonical records.
- A temporary repository with a recorded base, a task commit and a merge
  commit returns a non-empty task diff after the worktree and branch are
  removed; a legacy merged branch without a base is recovered from its merge
  commit; a branch that is gone without a base or merge commit returns an
  availability note instead of an error or a false "no changes".
- A merged task file records `**Base:**` and `**Merged:**`; an invalid SHA line
  is refused as malformed.
- A UI probe opens a run whose merged task has recorded evidence and shows the
  gate's 20-line output and real duration, the code step's changed files,
  and an **Open in Changes** control that selects that task and file in the
  Changes tab. A probe with no evidence shows the honest-gap line.
- `cargo test --locked -p warp-flow` and
  `cargo test --locked -p warp-flow-core` pass;
  `cargo fmt --all --check` and the two documented clippy commands pass.
- Existing review-action eligibility still treats a deleted branch as absent
  (`TaskDiff::exists` unchanged).

## Boundaries

- Always: the scheduler is the only writer of the issue folder; writes are
  atomic markdown; UI reads only through store/readers; run both test packages
  before each commit; keep the merge/approval semantics unchanged.
- Ask first: adding a new dependency, changing the door's published snapshot
  schema, or changing review/cleanup eligibility rules.
- Never: store unbounded or unredacted gate logs (the gate log is one bounded,
  redacted artifact), store full patch snapshots in the issue folder, invent
  durations or outputs for old runs, or let a session write evidence itself.

## Out of Scope (Deferred)

- Unbounded gate logs; the stored gate log is a bounded, redacted 2 MiB
  artifact, and older records without one keep the 20-line tail fallback.
- Full patch snapshots in the issue folder (Direction B of the idea).
- A unified Run/Changes workspace (Direction C of the idea).
- Live streaming evidence while a step runs (the existing live log remains).
- Backfilling gate output or durations for runs recorded before this change;
  only legacy merged-diff recovery is in scope.
- Redesigning Documents or changing review-action eligibility.
