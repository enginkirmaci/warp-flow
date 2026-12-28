# Skipping a task and rerunning from a step are recorded dispositions, never success

_Status: accepted. 2026-12-27. Implemented in `review::skip_task` /
`review::rerun_from_step`, replay `step_windows`, Host/CLI `skip`/`rerun` and
the Changes/Run confirmations; probes in `remediation_probe.rs` and the app
probes. A rerun window is recorded as `step_windows: <step>@<row index>`; a
skipped task is `**Status:** wontfix` plus `**Skipped:** <reason> · <timestamp>`._

## Context

A person can stop a whole run, and can restart a task's code lane, but cannot
park one impossible task and let the rest land (FL-12), and cannot ask the
engine to redo a lane from an earlier step rather than retrying only the step
that failed. Hand-editing a task to `wontfix` currently stalls the run with no
path forward, and hand-editing anything to `resolved` is the forgery ADR-0031
stops.

## Decision

**Skip is an explicit engine action with a durable task disposition.**

- `skip task NN --reason <text>` (app action, CLI, door where the app exposes
  it) is refused while the run is driving a merge for that task, while the task
  carries a verified or recorded `**Merged:**`, and when the issue folder has no
  task `NN`.
- It writes `**Status:** wontfix` and an engine-owned `**Skipped:** <reason> ·
  <timestamp>` line into the task file and appends a `**Record:**` line to
  `run.md` naming the step and the person's reason. The task file's disposition
  and the record line are the facts; no fake success rows are written.
- A skipped task is **no work** for per-task steps and for the merge queue: no
  code, gate or review runs for it, no merge row is written for it, and it
  never appears as `resolved` or as a landed task. Its task rail/lane shows
  `skipped` with the reason. The summary lists every skipped task with its
  reason and does not count it as merged.
- A task that is `**Blocked by:**` a skipped task does not start; it stays
  blocked because its premise was deliberately not built. The run stalls naming
  it, and the person can skip it too or abandon. The merge barrier is
  unchanged: nothing merges while a merge is in flight.
- A hand-written `wontfix` without the engine's `**Skipped:**` marker is treated
  as a request, not as a completed disposition: the run blocks with a repair
  naming the task and the Skip action is what records the disposition.
- `cleanup` does not delete a skipped task's worktree or branch. The debris is
  listed by `gc` and removed only by that explicit, dry-run-first action.

**Rerun from a step is an explicit, replayable window.**

- `rerun <issue> <step>` (app action on the selected step, CLI, and the store's
  action surface) is offered for a run that is not being driven and not closed
  (done/merged/abandoned). It is refused while a merge is in flight.
- The action records `step_windows:` entries `step@<row index>` in `run.md`'s
  front matter (the same durable form as a task window), un-completes the named
  step and every enabled step downstream of it, and opens a fresh attempt window
  for those steps and their task lanes. Earlier rows stay in the log; the
  attempt count, round ids and archived evidence continue rather than reset, so
  the record still shows every attempt. The action then resumes the run (or
  leaves it paused at the target step, per the chosen verb).
- The barrier is enforced: the window is refused when its un-completed set
  contains a per-task step or the merge step for a task that has already merged,
  or when any task carries `**Merged:**`. Rerunning a step strictly downstream
  of the merge (summary, approve-result, cleanup) is allowed, since it undoes no
  landed work.
- Replay honours the windows at the recorded boundary exactly as it honours task
  windows, so a crash after the action resumes into the same un-completed state.

Both actions are engine-owned and recorded; neither marks anything as success.
