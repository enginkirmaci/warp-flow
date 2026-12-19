# Spec: Review actions — V1

Status: proposed  
Depends on: none (core + host; UI consumers are `changes` and `run-workspace`)  
Umbrella: [`../SPEC.md`](../SPEC.md) · Map: [`capability-map.md`](capability-map.md)

## Objective

Make the Changes review actions real, durable and engine-owned: Request
changes, Restart from code, Restore last good, and later approval of a held
result. Today these exist only as prototype simulations; the engine has no
verbs to send a task back after a completed review, reopen a task's code lane,
discard its unmerged work, or reconsider a held result.

Target user: the operator reviewing a run's diff and deciding whether to send
work back, restart it, discard it, or approve a previously held result.

Success: each action is a host/engine operation recorded in the issue folder,
with tested eligibility/refusals, no UI-written state and no UI-run git command.
The engine's merge barrier, attempt/edge budgets, yes/no approval vocabulary and
cleanup ordering remain intact.

## Current behavior

- `Host` exposes start, resume, retry, pause, abandon and answer only
  (`src/host.rs`). The engine control seam is Continue/Pause/Abandon.
- A completed review is done on resume; there is no engine entry point to
  re-open it from a person's finding. `verdict_changes` is only read from the
  review artifact during the review step's own run.
- `retry` resumes a blocked record with a new attempt window; it cannot re-run
  a completed step. There is no rollback/discard command; `TaskWorktree::remove`
  keeps the branch, and only cleanup deletes merged branches.
- `approve-result` has no `answer_no` edge and `no` blocks. The engine has no
  held result state and no way to approve it later.
- The prototype mutates its in-memory run in `reviewconfirm`/`restartFromCode`/
  `restoreTask`; those transitions are not engine behaviour.

## Shared rules for every action

- The action is invoked through a typed `Host` API; the engine/scheduler is the
  only writer of the issue folder. Views never write review records, `run.md`,
  task files, questions or branches, and never run `git reset`, `checkout`,
  `branch`, `worktree` or `commit`.
- The engine decides eligibility from the run record and pinned workflow. A
  refused action writes nothing and returns a sentence saying why and what to
  do next. The UI displays it; no optimistic transition is shown.
- The action's decision and effect are recorded durably in markdown under the
  issue folder so a restart/resume replays them. Nothing lives only in memory.
- The merge barrier is absolute: no action may start/continue while a merge is
  in flight, change `main`, un-land a merged task, or make cleanup run before
  approve-result is satisfied. The existing dirty-tree refusal, branch record
  and one-step-one-folder rules apply.
- Actions are refused on closed records (`done`, `merged`, `abandoned`,
  `wontfix`) as existing verbs are.
- While any merge has started, landed, or is in flight for the run, the three
  task-resetting actions are refused: code on `main` cannot be un-merged safely
  from this UI. A result gate after merges therefore offers result approval,
  not code restart/restore.

## Action semantics

### Request changes (task-scoped; note required)

- Eligible only when the run is open, no question is open, the selected task
  exists, a completed review step for that task has a declared
  `verdict_changes` back-edge to an upstream/code step, and that edge still has
  a round in its budget for that task.
- Requires a non-empty note. Persist the note as the round's durable finding
  for the selected task, name it as input in the next code attempt's prompt,
  and send only that task back along the review step's existing
  `verdict_changes` edge. Consume one round of that edge's budget exactly as a
  harness `changes` verdict would; never bypass a spent budget or `on_exhausted`.
  It un-completes the target and intervening per-task steps as a normal edge
  round does.
- The action is refused when the edge is missing, its budget is spent, the
  review artifact for that task is absent, or the note is empty. It must not
  rewrite the review artifact as if the model had written it.

### Restart from code (task-scoped; no note)

- Eligible only when the run is open, no question is open, no merge has
  started/landed/is in flight, the selected task exists, its code step is in
  the pinned graph, and code work has started for that task (a recorded branch
  or a code row). It must not be used to start a never-started run.
- Reopen the selected task's code and its downstream per-task steps in the
  pinned graph, preserving plan/analysis and all other tasks. Open and record a
  fresh attempt window for that task's lane (like a person's retry; preserve
  the previous attempt/journal history) and record the reason. The host drives
  the run from code; it does not sit idle unless the engine returns paused/
  blocked. Subsequent sessions see the prior journal and any prior review
  findings, not a fabricated clean slate.
- Respect the merge barrier and the graph's dependency resolver; never infer an
  edge target or rewrite the graph.

### Restore last good (task-scoped; destructive confirm)

- Eligible only when the run is open, no question is open, no merge has
  started/landed/is in flight, the selected task has a recorded branch/worktree
  or a current diff, and code has run for it.
- "Last good" is the task's base state before code (the branch point/base
  branch): discard the selected task's uncommitted and committed changes on its
  recorded branch, leaving no diff for that task. Remove/reset its worktree and
  branch safely using the recorded branch name; do not guess or adopt another
  task's branch. Preserve `main`, every other task, the issue folder, attempts,
  repairs, journal and review findings. Do not force-push.
- Record the decision durably; set the run Paused at the code step for that
  task and start no session. Resume later recreates the task branch/worktree
  from base and runs code freshly. The UI's confirmation modal must show the
  real files/step scope and the destructive consequence.

### Approve a held result (run-scoped)

- Answering the open `approve-result` question with `no` records a durable
  **result held** state (still Blocked, not closed), consumes the question and
  starts no cleanup. The branches/worktrees/summary remain. The record exposes
  this state to the store/UI as held, distinct from a failed gate or an
  ordinary block.
- When the run is in that held state, a new host action approves the same
  result: it records the approval durably, marks the result approval satisfied
  and continues at the approve-result boundary so cleanup may run. It is not a
  new question, never rewrites the earlier `no` as if it were `yes`, and is
  refused once the record is closed or cleanup has started/completed.
- The action must preserve the cleanup invariant: summary → approve-result →
  cleanup; cleanup removes only merged tasks' worktrees/branches and only after
  this later approval.
- No `no` may ever be treated as approval, and no held approval may bypass an
  open question or merge barrier.

## Host and record surface

- Add typed `Host` methods for the four actions and a typed outcome/error.
  A review action is accepted only when no worker is actively driving the run:
  the host starts a worker that applies the action through the engine (and
  drives the continuation where required). If the run is currently driven, the
  host refuses with a sentence naming the in-flight state and the eligibility
  query reports it, so the UI waits for the run to stop at a boundary instead
  of racing a second writer. The engine is the sole writer and the recorded
  action survives a restart. Name the methods for the actions (`request_changes`,
  `restart_from_code`, `restore_last_good`, `approve_held_result` are
  suggested; final signatures are a Plan decision).
- Expose a read-only eligibility/availability query from the host/core (for
  example which review actions apply to this run/task and why not) so Changes
  and the Run state card can show or disable actions with the engine's own
  reason instead of duplicating eligibility rules. A dispatch is still the
  authority and may refuse.
- Expose the held-result marker and any new action state through the scanned
  `Run` so Changes/Run can render it without parsing records. Coordinate the
  additive store fields with `runs-foundation`'s ownership (a small coordinated
  edit, not a second store).
- The door protocol gets no new verb in this version unless the Plan finds an
  existing consumer that needs it (ask first). The additive `"paused"` column
  value from `runs-foundation` is already in scope.
- Add an ADR for these engine decisions (next free number), update the ADR
  index, and update README/GLOSSARY for the new human verbs and held state.

## Tech Stack

`crates/warp-flow-core` (Rust, no UI/network), `src/host.rs` (typed host API and
worker dispatch), store scanner for the held marker. `warp-flow-core` remains
independent of network/model clients.

## Commands

- Build: `cargo build --locked`
- Engine tests: `cargo test --locked -p warp-flow-core`
- App/host tests: `cargo test --locked -p warp-flow`
- Focused core probes: `cargo test --locked -p warp-flow-core --test <probe>`
- Lint: `cargo clippy --locked --all-targets -- -D warnings` and
  `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings`
- Format: `cargo fmt --all --check` and
  `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check`

## Project Structure

```
crates/warp-flow-core/src/run/        review action + held-result state and
                                      durable record handling (new submodule(s))
crates/warp-flow-core/src/graph.rs    reuse edge span/uncomplete; do not add a
                                      second dependency resolver
crates/warp-flow-core/tests/          review-action/host-level probes
src/host.rs                           typed action methods, dispatch, errors,
                                      held-result marker exposure
src/store/model.rs, scan.rs           additive held/action fields (coordinated
                                      with runs-foundation)
docs/adr/                             new ADR + index; README/GLOSSARY notes
```

No UI views are changed here; `changes` and `run-workspace` consume the host API.

## Code Style

```rust
// The host owns dispatch; views and store helpers never write the run.
pub fn request_changes(
    &self,
    issue: &Path,
    task: u32,
    note: &str,
) -> std::result::Result<(), String> {
    let note = note.trim();
    if note.is_empty() {
        return Err("Write what should change before sending it back.".to_owned());
    }
    self.review_action(issue, ReviewAction::RequestChanges { task, note: note.to_owned() })
}
```

- Reuse `Workflow::dependencies`/edge spans, attempt and edge bookkeeping,
  worktree/merge helpers and existing error conventions; do not duplicate
  scheduling or branch derivation.
- Every refusal is an explicit sentence; no panic paths for stale selections.
- Keep the durable record readable and testable in markdown; document the
  protocol in the ADR.

## Testing Strategy

- Core probes for each action: happy path; missing/edge-spent Request changes;
  no review artifact; empty note; Restart with completed/partial code; Restore
  with uncommitted and committed task changes; branch/worktree cleanup; held
  result approve and cleanup order.
- Refusal/barrier tests: closed record, open question, merge in flight, merge
  landed, dirty main checkout, wrong task branch, no repository; assert no file
  or branch mutation on refusal.
- Durability tests: process/runner restart preserves review notes, restarts,
  restores and held state; a later resume/approval behaves identically.
- Host probes: typed errors/outcomes, action dispatch and no worker leak.
- App tests confirm the held marker scans correctly; existing approval tests
  keep proving `no` blocks and that an unrecognised answer never approves.
- Both suites, clippy and fmt pass.

## Boundaries

- Always: engine owns writes and git operations; actions are durable and
  replayable; respect budgets, merge barrier, branch record, cleanup order and
  the two human gates; test every refusal.
- Ask first: exposing new actions on the door protocol; changing question or
  approval vocabulary; changing merge mode/dirty-tree rules; a persisted
  setting for review actions.
- Never: simulate an action in the UI or store; write `run.md` from a view;
  treat `no` or a note as approval; force-push; reset/revert `main`; delete
  unmerged branches without the explicit Restore action; bypass a spent edge
  budget; un-land a merged task.

## Success Criteria

1. Request changes, with a valid edge and budget, sends that task back, records
   the note as its finding, consumes one edge round and never changes other
   tasks.
2. Restart reopens the task's code lane with a recorded new attempt window and
   preserved history; it is refused once a merge has started or a question is
   open.
3. Restore leaves the selected task with no diff against base, preserves other
   work/journal, pauses at code and starts no session.
4. A held result is durable and distinct; later approval starts cleanup in the
   documented order; `no` is never read as permission.
5. Refusals mutate nothing and return actionable sentences; all actions survive
   restart and are exercised by core + host probes.
6. New ADR/index and docs describe the implemented verbs; both test suites,
   clippy and fmt pass.

## Out of Scope (Deferred)

- UI buttons/modals (owned by `changes` and `run-workspace`).
- Jira/PR/merge-queue decisions and external forge integration.
- Reopening arbitrary blocked runs, un-merging landed tasks, resetting `main`.
- CLI verbs for review actions unless a later plan adds headless parity.
- New structured question kinds.

## Open Questions

None. The approved safe semantics and held-result decision are recorded above.
