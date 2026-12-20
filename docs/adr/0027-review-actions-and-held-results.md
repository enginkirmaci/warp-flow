# Review actions are engine operations

_Status: accepted. 2026-12-20._

A person reviewing a run has four verbs: **Request changes** (send one task's
work back with a note), **Restart from code** (reopen one task's code lane with
a fresh attempt window), **Restore last good** (discard one task's work back to
its base and pause at code) and **Approve held result** (accept a result an
earlier `approve-result` `no` put on hold). All four are engine operations
recorded in markdown under the issue folder, not view transitions and not
host-written command files. The core module
(`crates/warp-flow-core/src/review.rs`) decides eligibility from the pinned
workflow, `run.md`, the task files and the question files, and applies each
accepted action under the engine's run lock using the scheduler's own edge,
record, branch and worktree helpers. The desktop host
(`src/host.rs`) exposes a typed method per verb, a read-only eligibility query
whose answer is the engine's own verdict, and a worker that calls the engine
and drives the continuation where one is needed. The engine stays the only
writer of the issue folder (ADR-0009), and a view never mutates `run.md`, a
task file, a question, a branch or a worktree.

The deciding factor is that a review decision is part of the run's durable
record: a restart of the app, a rebuilt runner or a resumed host must replay
exactly what the person decided, and the engine must refuse an unavailable
action with one sentence rather than let a view invent a transition. A second
implementation of eligibility, edge counting or branch naming — whether in a
view, a host command file or a repository script — is the reader and writer
disagreeing that ADR-0015 and ADR-0023 exist to prevent. The four verbs reuse
the declared graph and the existing helpers rather than adding a parallel
scheduler.

## The shared contract

- **Roles come from the pinned workflow, not hardcoded ids.** A review step is
  any enabled per-task harness step named `review`, carrying the `review`
  skill, or declaring a `verdict_changes` edge (so a missing edge can be
  reported as the missing condition). A code step is any enabled per-task
  harness step named `code` or carrying the `code` skill; the first one in
  declaration order is used. The result gate is the question the workflow's
  cleanup resolves to (ADR-0021), with the canonical `approve-result` role
  winning when present; a workflow with no cleanup falls back to the canonical
  `approve-result` question. The pinned copy is read and never rewritten.
- **Eligibility is read-only and shared.** `review::eligibility(issue, task)`
  reports Request changes, Restart from code and Restore last good for one task
  plus the run-scoped Approve held result verdict; `held_result_eligibility`
  reports the same Approve held result verdict for a surface that holds a run,
  not a selected task. Neither takes the run lock nor writes a file. The
  typed verdict is `Eligible { … }` or `Refused { reason }`, and the action's
  pre-check calls the same query function, so a display and a dispatch cannot
  disagree.
- **Refusals write nothing and return a sentence.** Each action function
  returns `Applied(…)` or `Refused { reason }`; only an engine or I/O failure
  is an `Err`. The note and the eligibility are checked before the run lock is
  taken, and eligibility is re-checked under it, so a refused action writes no
  finding, no row and no record field; the ordinary refusal returns before the
  run lock is taken, so a concurrent writer cannot slip between the check and
  the write.
- **Closed records, open questions and the merge barrier are shared refusals.**
  All four actions refuse a closed record (`done`, `merged`, `abandoned`,
  `wontfix`). Request changes, Restart from code and Restore last good refuse
  while any question under `questions/` has `state: open` (a question step's
  file or a session's `ask-…` file). They also refuse once a merge has started,
  landed or is in flight: an in-flight merge is a `running:` label naming a
  merge step or the merge's `on_conflict`/`on_gate_failed` step; a landed merge
  is any resolved task or a row whose outcome is `merged`; any other
  non-skipped row of a merge step names a merge that started and did not land.
  A result gate after merges therefore offers result approval, not a code
  reset. Approve held result refuses an in-flight merge but not a landed one —
  the normal place for a held result is after the merges and the summary.
- **The host enforces one writer per repository and never races a driver.**
  While any worker this host is driving is working in the run's repository,
  `ReviewActionError::Driving` names that run and phase and the action is
  refused; `review_eligibility` and `held_result_eligibility` report the same
  sentence as a refusal in their verdicts. An action that is not driving
  prepares the run, runs the engine verb on a host worker under the host's
  runs lock (so no other host verb starts a second worker while the action is
  applied), returns the engine's refusal unchanged, and, on success, drives
  the continuation. Restore last good is the exception: it leaves the run
  Paused and the worker starts no driver. A worker starts no second driver on a
  refusal and leaves no host slot behind.
- **Everything durable is markdown under the issue folder.** The record is the
  ordinary `run.md` front matter and log table, `questions/` and `findings/`;
  there is no database and no host command file, and a rebuilt runner replays
  the same state.

## The record

Request changes writes the person's note as a numbered finding under
`findings/`, and takes the review step's declared `verdict_changes` edge
through the scheduler's own `take_edge`, exactly as a harness `verdict:
changes` does. The row it leaves is the same `sent-back:<to>:<trigger>` row
(ADR-0023):

```
| review | 01 | 1 | sent-back:code:verdict_changes | 2026-12-20T10:00:00Z |
```

The finding's front matter names `kind: finding`, the review `step`, the
`task`, the `round`, the edge's `budget`, the edge key and
`source: request-changes`; its body is the person's note. The finding is
written before the edge is taken, and is removed again if the edge could not
be taken, so a `sent-back` row never points at a missing finding. The model's
review artifact is not written or rewritten by the action. The next code
attempt's prompt names the finding for its round; a task whose window was
restarted also reads its latest earlier finding, so a reset round number does
not present a clean slate.

Restart from code and Restore last good record their fresh task window in
`run.md`'s `task_attempt_windows` field (`code@01=<floor>`, where the floor is
the number of log rows already recorded) and their reason in the `restarted:`
or `restored:` list (`code@01 @ <timestamp> (restart from code)` and
`(restore last good)`). A task window is a log-row boundary: the replay
un-completes that task's reopened lane at the boundary, hides the lane's rows
before the boundary from its attempt count, and counts the lane's edge rounds
from the later of the run-wide `attempt_window` and the task's window floor.
Other tasks' attempts and edge rounds are untouched. The existing rows,
findings, repairs, review artifacts and assignments remain in place as
history.

An `approve-result` `no` sets `held_result: true` in `run.md`'s front matter
and records the gate's row as `held`; the store scans that field into
`Run.held_result`. The later approval clears the marker, appends a `done` row
for the result gate and a `**Record:** <gate> @ <timestamp> (held result
approved)` line. The earlier question is left `consumed` with its `answer: no`
intact.

## Request changes

Eligibility (in this order): an open record; an existing task; no open
question; no merge started, landed or in flight; a completed per-task review
step whose `verdict_changes` edge still has a round in its budget for this
task; and a readable per-task artifact (the file the step's `produces` names,
such as `review-01.md`). The action additionally requires a non-empty note;
that condition is checked before the record is read and is not part of the
read-only query. An edge's budget is the declared `max`, 1 when omitted. A
person's note and a model's `verdict: changes` are the same edge and the same
budget: neither buys an extra round. A spent edge is refused before anything
is written, and the action never overrides `on_exhausted`.

An accepted action persists the finding, consumes one round, un-completes the
review step and its span back to the target (the scheduler's `edge_span`), and
leaves every other task, the plan and the pinned graph untouched. The host
then drives the run from the un-completed target, so a resumed engine replays
the round and runs only the selected task's lane. A refused action — missing
review step or edge, missing artifact, spent budget, empty note, open
question, merge barrier or closed record — writes nothing at all.

## Restart from code

Eligibility: an open record; no open question; no merge started, landed or in
flight; an existing task; an enabled per-task code step; a recorded branch (if
one is recorded) that is valid for the task and, when the issue folder is in a
repository, exists there; and code work already started for the task — a code
row for it, or a recorded branch. A never-started run or lane is refused.

On acceptance the engine un-completes the code step and the per-task steps
downstream of it in the pinned workflow, for the selected task only, drops
that lane's attempt counters, opens and records the fresh task window, and
writes `run.md`. The action itself writes no log row and leaves the record
open; the host drives the run from code. Plan/analysis, every other task, the
pinned graph, the task's branch and its worktree, the prior journal rows,
findings, repairs and review artifacts are preserved. The next session is
told the task was restarted into a fresh window and to read the earlier
attempts, reviews and repairs. A run whose subsequent turn fails keeps the
window and the record, so a fresh host resumes the same lane from it.

## Restore last good

Eligibility: an open record; no open question; no merge started, landed or in
flight; an existing task; an enabled per-task code step; a recorded branch
that is valid for the task and exists in the issue folder's repository; and
either a code row for the task or actual changes on the recorded branch
(commits over its base, or uncommitted changes in its worktree). It refuses a
missing or invalid recorded branch, a branch checked out in the main checkout
or at a checkout outside this repository's task worktrees, and a task with no
code row and no work on its branch. It never guesses a branch from the task's
title and never adopts an unrecorded branch.

"Last good" is the branch's base before code: `main`'s merge base with the
recorded branch. The engine removes that branch's task worktree(s) — forcing
out uncommitted work — removes a stale folder at the branch's exact task
worktree path when it is under this repository's worktrees, and moves the
recorded branch back to its base with `git branch -f`. The task file's branch
record stays, so a later resume reattaches the same branch at its base. `main`,
every other task's branch and worktree, the issue folder's other files and the
pinned graph are untouched. Nothing is pushed; the action never force-pushes
and never resets `main`.

The run is left `status: paused`, with the paused position naming the selected
task's code step, with the restored decision and task window recorded and a
stop note naming the restore. It starts no session and the host starts no
driver. A later resume recreates the recorded branch's worktree at base and
runs code freshly, starting the lane's attempts at 1 while the prior journal
rows and findings stay. The restore writes only `run.md` under the issue
folder (the branch and worktree are outside it).

## Approve a held result

A `no` at the result gate whose question has no `answer_no` edge consumes the
question, sets the durable `held_result: true` marker, records the gate's row
as `held`, leaves the run `Blocked` and starts no cleanup; the branches,
worktrees and summary stay. A `no` on any other question is not a held result:
a question with an `answer_no` edge takes that edge as usual, and a question
without one keeps its missing-edge block and repair. An answer the engine does
not recognise is neither yes nor no and blocks with a repair naming it; it
never holds or approves. The canonical result gate and a non-canonical gate
the cleanup resolves to behave the same way.

While the marker is set, cleanup is skipped and a resume does not ask the
result gate again: it blocks with the held note, writes no new question and
appends no row. The later approval is the only action that clears the marker.
Its eligibility is: an open record; cleanup not started (no `running:` cleanup
and no non-skipped cleanup row); no open question; no merge in flight; the
durable marker; and a result gate in the pinned workflow. The task-scoped
query carries the same run-scoped verdict. It is refused on an ordinary
blocked run with no marker, after cleanup has started or completed, on a
closed record, while a question is open or a merge is in flight, and when the
marker has no result gate to satisfy.

An accepted approval records the `**Record:**` line, clears the marker, marks
the result gate `done` in `run.md`, and leaves the earlier question consumed
with its `no` unchanged; it opens no new question and rewrites no answer. The
engine does not run cleanup itself in the action: the host drives the
continuation from the now-satisfied gate, so the order stays `summary` →
`approve-result` → `cleanup` (ADR-0021). If that continuation fails or the app
restarts, the durable `done` row and cleared marker remain and a later resume
continues the same cleanup; a `no` is never recorded as `done` and never read
as permission.

## Considered alternatives

- **Let the view mutate its in-memory run.** The prototype transitions could
  change a card without writing markdown, lose the decision on restart, and
  duplicate eligibility, budget and branch rules in the UI. The record would
  no longer be the protocol (ADR-0009), and a view could race the scheduler's
  writer. Rejected: views call the typed host surface and display its answer.
- **Have the host write a command file or run the git commands itself.** A
  host-side script or record would be a second writer and a second
  implementation of the graph, branch and attempt rules, outside the run lock
  and outside the pinned-workflow reader. Rejected: the host worker calls the
  engine, which owns the writes and git operations.
- **Un-merge a landed task or reset `main`.** The engine cannot safely undo a
  merge from the review desk, and rewriting shared history would break the
  merge barrier and the repository. Rejected: once a merge has started, the
  task-resetting verbs refuse; a result gate after merges offers only result
  approval. Restore resets only the task's recorded branch to its base, and
  nothing is pushed.
- **Bypass or reset a budget for a person's action.** A person's note could
  have been given a private round counter, or Restart could have reset the
  run's edge budgets. That would let a spent `verdict_changes` edge be taken
  anyway and make `on_exhausted` advisory. Rejected: a person's Request
  changes takes the same edge and consumes the same round as a model verdict,
  and a spent budget is refused; Restart's fresh window is task- and
  lane-scoped and leaves every other task's rounds and the run-wide retry
  boundary alone.
- **A new question kind, approval word or door verb.** The held state is a
  durable marker plus the existing question's `no`, and the actions are
  engine functions the host dispatches. A new protocol verb or approval
  vocabulary would widen the door for no consumer in this change. Rejected:
  the door protocol and the yes/no vocabulary are unchanged.

## Consequences

- Review decisions survive app and runner restarts because they are rows,
  front-matter fields and findings under `.scratch/<feature-slug>/`; a rebuilt
  runner derives the same completion, attempt, edge-round and held state.
- No review action can rewrite `main`, un-land a merged task, force-push,
  rewrite a review artifact, open an approval on its own, or run cleanup
  before the result is approved. Refusals are actionable sentences that name
  the missing condition and what to do next.
- The four verbs are task- or run-scoped engine operations; the UI buttons,
  confirmation modal and held-result presentation are consumers of the typed
  host surface, not part of this contract. The actions do not reopen an
  arbitrary blocked run, un-merge a landed task, reset `main`, or add CLI
  verbs.
- The enforcement paths are `crates/warp-flow-core/src/review.rs` (eligibility
  and the four actions), `run/graph.rs` (replay, task windows, edge counting),
  `run/steps.rs` (held marker, cleanup guard, prompts naming findings),
  `run/session.rs` (`run.md` writing), `worktree.rs` (recorded-branch restore
  and its blockers), `src/host.rs` (typed methods, eligibility, driving
  refusal and workers) and `src/store/scan.rs` (the scanned held marker). The
  core probes in `crates/warp-flow-core/tests/review_probe.rs` and the host
  probes in `tests/review_actions_probe.rs` cover the happy paths, every
  refusal class, budget sharing, merge-barrier cases, clean restore, held
  approval and cleanup order; they are the tests this record was checked
  against.
