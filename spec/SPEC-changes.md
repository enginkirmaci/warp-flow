# Spec: Changes tab — V1

Status: proposed  
Depends on: `runs-foundation`, `review-actions`  
Umbrella: [`../SPEC.md`](../SPEC.md) · Map: [`capability-map.md`](capability-map.md)

## Objective

Turn the existing read-only Task & diff screen into the design's **Changes**
review desk: a task rail, a review bar wired to real review actions, and the
existing file list/unified diff. Approve result uses the same engine question
as the Run card; Request changes, Restart from code, Restore last good and
held-result approval use the real host/engine verbs from `review-actions`.

Target user: the reviewer choosing a task, reading its diff, and deciding
whether to approve, send back, restart or restore it.

Success: every action is eligibility-checked and engine-backed, confirmations
show real scope/attempt/discarded facts, and no click mutates the UI ahead of
the engine.

## Current behavior

`src/ui/screens/diff.rs` (`DiffScreen`) has a 320 changes rail, task picker
chips, Task/Gates cards, conflict bar, path bar, file list and family diff.
Task selection is local; only the selected task is loaded. It has no task rail
cards, review bar, confirmation modals or review actions. The Task/Gates cards
belong to the Run step record in the new design. The diff renderer, patch
parser, conflict handling, unified/split and wrap controls are reusable.

## New behavior

### Layout

- The Changes tab fills the detail body: a task rail (cards) at the top, the
  review bar beneath it, then a two-column file list (left) and diff (right).
  The page itself does not scroll; the file list and diff scroll internally.
  The diff never moves to make room for a preview or modal; modals overlay the
  detail pane.
- Keep the existing family diff renderer (`warpui-kit-diff`), path/branch
  header, file status/counts, unified|split and wrap controls, copy-branch and
  the existing conflict display for conflicted tasks. Remove the Task and Gates
  cards (their content moves to the Run step record). No new diff implementation.

### Task rail

- One card per real task: number, title, intent (foundation `TaskRow.intent`),
  task progress state, file count and `+/-` diffstat. Progress uses the
  foundation rule: `planned` while a plan gate is open with no per-task work,
  `done` only when every applicable per-task step is done/skipped and at least
  one is done, otherwise running/waiting/failed/paused/not-started. No fake
  "done" and no hard-coded task numbers.
- Selecting a card filters the file list and diff to that task and pushes
  history. The selected task defaults to the run's current task, else the
  first task; an invalid selection falls back without panic. File stats for
  non-selected tasks load through the shared `task_read` reader off the UI
  thread and show `—`/loading until known; the selected task's file list/diff
  takes priority. Cards remain stable while diffs load.
- Empty states: no tasks/files → "Nothing to review yet" with the real planned
  task count when a plan exists; selected task without files → `No files for
  this task.`; the task rail stays visible. A task with no recorded branch is
  honestly "no files"/not-yet-started, not an error.

### Review bar

- The bar states the selected task/scope and offers only real actions. Its
  availability comes from the engine/host eligibility query (and the open
  result question), never from UI-side guesses. An ineligible supported action
  may be shown disabled with the engine's short reason; an action that cannot
  apply (closed/landed) is not offered.
- **Landed:** quiet bar naming the real landing facts available; no review
  actions. If no facts exist, say the run landed without inventing a commit.
- **Open result gate:** primary **Approve result**. It is the same pending
  `approve-result` question the Run card answers: confirming writes `yes`
  through `Host::answer` and resumes/records exactly as the card does. Once
  answered, both surfaces stop offering it. The confirmation modal shows the
  real scope (tasks, files, summary) and what cleanup will do; "Not touched"
  states the merges are already on main. Other task actions appear only if the
  engine reports them eligible for the selected task (after merges they are
  not).
- **Held result:** primary **Approve result** using the `review-actions` held
  approval (not a new question); helper says cleanup starts and nothing has
  been removed yet. The confirmation modal shows the same real scope. It
  appears only in the durable held state.
- **Non-landed, non-waiting review:** **Request changes** and **Restart from
  code** as buttons and **Restore last good** behind the overflow. Request
  changes and Restart are enabled only when the host reports eligible (edge
  budget/review artifact for Request; code started, no open question, no merge
  started for Restart). Restore is enabled only when eligible and is visually
  destructive in its modal. When the host reports no eligible review action,
  show an honest helper (e.g. the result is already merged) rather than
  dead buttons.
- The helper line says what the actions apply to (selected task) and what
  happens next. No PR counts, fake attempt "of 3" or prototype "Will run" chain
  that is not derived from the pinned graph.

### Confirmation modals

- Every action (Approve result at open/held gate, Request changes, Restart from
  code, Restore last good) opens one centred dialog before dispatching. It
  uses the shared review-confirmation content (also used by the Run held-result
  action), kit fields/controls and accessible dialog semantics. Opening pushes
  one history step; ×, Esc, scrim, Cancel and Back close it and no action is
  sent.
- Rows are real:
  - **Scope** — the selected task (`task NN · title`) or the result scope.
  - **Will run / Will do** — for Reset actions, the real downstream steps for
    that task derived from the pinned graph and `Workflow::dependencies` (not a
    fixed chain); for Approve, the real cleanup scope (merged tasks, worktrees/
    branches) and summary publication.
  - **Attempt** — the real next code attempt and configured budget from the run
    record; `—` when there is no record (never a hard-coded 3).
  - **Discarded / Will revert / Then** — for Request changes: current review,
    gates and result approval for that task; for Restart: the result gate and
    current review/gates; for Restore: the selected task's files/diff to its
    base state, preserving attempts and journal notes, then pausing at code;
    for Approve: nothing merged is touched.
- Request changes shows a required note field (`What should change? This note
  goes back to code.`); confirm is disabled until the note is non-empty. The
  note is passed unchanged to the host action (the engine persists the
  finding). Restore's confirm is destructive-styled. Approve/Restart show
  their real consequence text.
- Confirm sends exactly one host call, disables the dialog while in flight and
  on success closes the dialog and waits for the next scan; on failure shows
  the engine's error in the dialog/bar and leaves the diff untouched. Never
  simulate diff removal, task state changes or cleanup.

### File list and diff

- File list shows the selected task's real files with status letter, path and
  `+/-`; selecting a file updates the highlighted row and the diff. The diff
  header shows the real path and the recorded branch (not a guessed name).
- Keep unified/split, wrap, file status letters, conflict blocks and copy
  branch from the existing screen; no fixed sample patches. Binary files show
  an honest metadata state rather than fake hunks.
- An `Open in Changes` navigation request (from a preview/evidence link, when
  present) selects the same task/file and pushes history; no second state.

## Tech Stack

GPUI/`gpui-kit`, `warpui-kit-core` buttons/fields/menus/icons, `warpui-kit-diff`
for diff rendering, foundation `task_read`, and the `Host` review-action API.
The shared confirmation content and task rail are composites of kit primitives.

## Commands

- Build: `cargo build --locked`
- App tests: `cargo test --locked -p warp-flow`
- Diff/Changes probes: `cargo test --locked -p warp-flow --test diff_probe --test changes_probe`
- Engine/host tests: `cargo test --locked -p warp-flow-core` and
  `cargo test --locked -p warp-flow`
- Lint: `cargo clippy --locked --all-targets -- -D warnings`
- Format: `cargo fmt --all --check`

## Project Structure

```
src/ui/screens/diff.rs        evolved into Changes (rename/internal move is a
                              Plan decision; file list/diff kernel stays)
src/ui/changes_model.rs       new pure task-rail/eligibility/confirmation model
src/ui/review_modal.rs        shared review-confirmation content (single owner
                              assigned in the Plan; used by Changes and Run)
src/ui/screens/mod.rs         screen route/show integration
src/ui/window.rs              Run tab route/history wiring
tests/diff_probe.rs           rewritten for the Changes desk
tests/changes_probe.rs        new task rail, review bar, modal and action probes
```

No file/git operation is added to a view; all loading uses `task_read` and all
actions use `Host`.

## Code Style

```rust
// The view asks the host what is eligible and dispatches only on confirm.
let outcome = host.request_changes(issue, task, note.trim());
match outcome {
    Ok(()) => self.pending_action = None,
    Err(reason) => self.action_error = Some(reason),
}
```

- A review action is a typed `Host` call; no UI status flags stand in for the
  engine's decision.
- Reuse the diff screen's existing controls and `warpui-kit-diff`; new code is
  composition, not a second diff/toolbar implementation.
- Modal rows and eligibility are pure model functions with unit tests; views
  render them. Every control has a debug selector and accessible name.

## Testing Strategy

- Model/probe: task rail with real tasks/intents/states/files/stats; plan-gate
  `planned`; no-files and no-tasks states; selecting a task/file scopes the
  list/diff; invalid selection fallback.
- Review bar: landed quiet; open result gate Approve result writes the same
  question (`Host::answer`), not twice; held result uses the held action; each
  of Request/Restart/Restore enabled/disabled by host eligibility; no
  unsupported button is live; arbitrary workflow chain in the modal is derived.
- Modal: opening pushes history; close paths mutate nothing; request note
  required and passed through; attempt/budget real; restore destructive; error
  path shows host error; success waits for scan and closes.
- Diff kernel tests from `diff_probe` remain equivalent (unified/split, wrap,
  conflict, binary); no fixture data appears. Both suites, clippy and fmt pass.

## Boundaries

- Always: one approval path (`Host::answer` for the open result question);
  engine eligibility/decision; durable action via host; real task/diff data;
  history on task/file/modal changes; preserve the diff kernel.
- Ask first: changing diff behavior/format support, adding a new action, adding
  a dependency, changing eligibility rules, persisting selection/modal state.
- Never: run git commands or write run/issue files from the view; simulate
  request/restart/restore/approve; duplicate the Run question as a second state;
  hard-code attempt budgets/chains; show dead actions as if live; remove the
  existing conflict support; show fixture files/diffs/PRs.

## Success Criteria

1. Changes shows a real task rail, review bar, file list and family diff; task
   selection scopes all of them and pushes history.
2. Approve result at an open gate is the same action as the Run card; after it
   is answered neither surface offers a second approval.
3. Request changes, Restart from code, Restore last good and held-result
   approval are eligible-checked, confirmed, dispatched through Host and show
   the real outcome/error; no optimistic state changes.
4. Confirmation modals show real scope, graph-derived run path, real attempt
   budget and discarded/reverted facts; Request requires its note; Restore is
   destructive; close paths are no-ops.
5. No Task/Gates cards or old step-drawer flows remain in Changes; the diff
   renderer/controls are preserved and no fixture data is shown.
6. Both suites, clippy and fmt pass.

## Out of Scope (Deferred)

- Run tab step record and Steps/Workflow rail (separate module).
- PR/merge-queue decisions, Jira, external open links.
- Editing task files/diffs from Changes; changing git model/merge mode.
- Persisting selected task/file across restart; new diff renderers.

## Open Questions

None. Review-action semantics, held approval, real-data use and task progress
were confirmed in the approved map and module specs.
