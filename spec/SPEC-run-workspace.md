# Spec: Run workspace — V1

Status: implemented  
Depends on: `runs-foundation`, `review-actions` (held-result approval)  
Umbrella: [`../SPEC.md`](../SPEC.md) · Map: [`capability-map.md`](capability-map.md)

## Objective

Replace the Run tab's stacked matrix/cards with the design's workspace: Run,
Changes and Documents tabs; a two-column Run tab with the state focus, one
persistent waiting-question card, a complete selected-step/task record and a
sticky Steps rail that can show the real workflow graph. The Run page must show
the run's real record and pinned workflow, never the prototype's fourteen-step
fixture prose.

Target user: the operator answering a gate or inspecting what a step did,
which task it touched and what will happen next.

Success: selecting any step/task shows the real evidence for that step/task;
the waiting question stays answerable exactly once; the split/rail controls
work by mouse and keyboard; no fixture data or unsupported question shape is
presented as real.

## Current behavior

`src/ui/detail.rs` shows four tabs (Run, Task & diff, Artifacts, Workflow) and
explicit header actions. The Run tab stacks state cards, a workflow matrix,
tasks, attempts, live log and sessions; the workflow matrix shows steps × tasks.
There is no selected-step record, Steps/Flow rail, resizable split or
waiting card separate from the selected step, and no way to open the run's
pinned graph beside a step. At the time of this spec the question kinds the
engine produced were yes/no approvals (`kind: approve`) plus free-text harness
asks; structured `select`/`multi`/`text` question steps were added later
(ADR-0034) and the UI renders their single-choice list, checkbox group and
text area.

## New behavior

### Run head and tabs

- The head has a "Runs" backlink, the real title, lane pill, and a `⋯` run menu
  with the actions applicable to the record: Pause when running, Resume when
  paused, Copy run id, Open run folder, and Abandon (armed then confirmed).
  Start/Resume/Retry/Approve remain available through the state focus card's
  primary action and follow the existing `Host`/actions eligibility. There is
  no close ✕ replacing the backlink; Escape and the title-bar Back/Alt← still
  return through history. The run menu never offers an action the engine
  refuses.
- Head metadata is two plain rows with no static labels: the repository name,
  the first task's recorded branch and its existing worktree (with `+N` when
  more tasks carry them), and the trailing "Updated …" text on the first row;
  the run id with a copy button and the pinned `flow@revision` on the second.
  Branch text comes from the task's `**Branch:**` record and the worktree only
  names a folder that exists; neither is guessed. Do not invent a branch or
  target.
- Tabs are exactly **Run**, **Changes** and **Documents**. Switch tabs through
  history; no History or top-level Workflow tab exists. The first open and
  card/titlebar transitions open Run; selecting a document or change from a
  link opens the relevant tab with the selection.

### Run tab layout

- The main column and the right rail default to 60% / 40%. The rail fraction
  is clamped to 25–60% and can be changed by dragging the divider or with
  Left/Right (2 points), Home (60% rail) and End (25% rail) while the separator
  is focused; it exposes ARIA separator orientation/min/max/now. The ratio and
  collapsed state are session-global (foundation contract), survive step/tab
  switches, and reset on app restart. The rail is sticky and fills the detail
  height; the divider never overlaps content.
- The rail collapses to a 56 px mini rail showing step icons/progress; a button
  restores it. The main column is flat: state focus and selected-step record
  are continuous bands separated by hairlines; group surfaces are used only
  for record sections (What happened, Artifacts, Changed files, Attempts, Log).
  The waiting card and step record reach the column edges with inner padding.
  A Needs triage run is the one exception: its state, its entry step and the
  editable `spec.md` are one triage band, and that entry step's separate
  record is omitted unless another step is selected.
- Cache no run data in the view: it renders the scanned record, host snapshot and
  background reader results (stale-read protected).

### Waiting question card

- When the run has an open question, exactly one persistent **Waiting on you**
  card appears above the selected-step detail for every selected step (the step
  detail below still changes with the rail selection). It contains only the
  question title/explanation, its options/controls, a note field, the primary
  action and a quiet **Abandon run** at the card's top-right. Gate stats,
  evidence and the step record live below, never inside the card.
- For engine **approve** questions (`yes`/`no`), use two radio-choice cards
  with real labels/consequences and an outcome-named primary button. The safe
  side sits on the left and the approval side on the right; until a side is
  chosen the button reads "Choose a side" and is disabled. The two shipped
  human gates get their short specific copy:
  - `approve-plan`: body "The plan is ready. Approve to start coding, or send
    it back with a prompt."; Send it back to analyze / Approve the plan; CTA
    "Approve and start coding" / "Send prompt to analyze". The brief shows the
    real planning artifacts (spec/tasks or a plan document when present).
  - `approve-result`: body "The result is ready. Approve to finish the run and
    clean up, or hold to keep the worktrees for review."; Hold the result /
    Approve the result; CTA "Approve result" / "Hold the run". The brief shows
    `summary.md` and changed files.
  - Other approval questions use neutral Approve/Reject labels and real
    consequence text derived from the step/edge; do not fake PR counts or queue
    options.
- Choosing a side is required for an approval: a typed note alone is not an
  approval. The button writes the literal leading word `yes` or `no` (case
  insensitive engine contract), with an optional note appended as `yes: <note>`
  or `no: <note>`; never write "hold"/"send back"/"skip" as the answer. The two
  human gates' options remain the only choices for those gates; arbitrary
  options/intents from the prototype are not added. On success, wait for the
  next scan/engine state; show the host's error inline on failure. Answering
  is disabled for duplicate submission.
- A question step may also declare `ask = "select"` (exactly one of its
  `options`), `ask = "multi"` (one or more of its `options`) or
  `ask = "text"` (non-empty free text, up to 4000 characters); the card draws
  a single-choice list, a checkbox group or a text area for those, and
  **Answer** arms only when the answer is valid. A typed question carries no
  `answer_yes`/`answer_no` edge and advances to its dependents once a valid
  answer is recorded; a missing, blank or out-of-option answer blocks the run
  with a repair naming the shape and the allowed values, with no default,
  timeout or auto-answer.
- **Open brief** opens a read-only centred dialog for the real plan/result
  evidence with its provenance (real file names), not an answer form. ×, Esc,
  scrim, Close and Back close it through one history step. Its footer links
  **Open in Documents** to the relevant document in the Documents tab.
- Abandon uses the existing armed-then-confirmed action and is not available
  for closed records. A held result's **Approve result** uses the review-action
  confirmation and host approval from `review-actions`; it is not a new
  question and is only offered in the held state.

### State focus

- The focus card is derived from the real lane/record:
  - **Needs triage**: one continuous triage band, not a summary card plus a
    separate record. It carries the quiet state kicker (`NEEDS TRIAGE · NOT
    STARTED`, no attention hue), a short brief line naming the real first
    enabled step, that entry step's row (real id, kind, pinned revision and
    not-run state), a document header and the person-owned `spec.md` as an
    editable live editor holding the whole file, front matter included. A
    status row shows the save state and offers Save/Discard only while the
    draft is dirty; the footer carries the real plan line (`N steps planned ·
    starts at <step>`), Open in Documents and the action plan's primary
    (Start run). The raw file is read on the background executor once per scan
    stamp, never in a frame; Save writes the whole buffer through
    `write_artifact` and its edit permission; nothing is autosaved; a scan
    never overwrites a dirty draft; Start is disabled and refused while the
    draft is dirty or saving. The step's kind/revision line is read-only and
    attachments are rendered through the editor's base folder; adding or
    removing attachments stays out of this band.
  - **Ready / Needs info / Unknown**: real request/spec summary and the
    existing Start run primary, unchanged.
  - Running: current step/task (from `Run::current_step_and_task`), what the
    graph says runs next from real dependencies/state, with motion unless
    reduced motion is on. Motion and the action plan follow the repository's
    **run lock**, not just this window's host: this window's worker driving
    the run, or another warp-flow process (the CLI, another window) holding
    the lock, both mean the run is live — it keeps its spinner, and the band
    names the driver (`Driven by another warp-flow process: pid … · warp-flow
    … · since …`) while offering no Resume, Pause or Abandon over work this
    window does not own. A record that still says `running` with **no** lock
    holder is a takeover: the band shows the static glyph, keeps the record's
    word and adds the plan's reason beside it (`Not driven by this window;
    Resume takes it over.`), so "Running" with a Resume button never reads as
    a contradiction.
  - Waiting: no separate generic focus card; the waiting card is the focus.
  - Blocked: the recorded failing line/repair and the existing Retry action;
    if the result is held, "The result is on hold" with the real reason and
    Approve result (review-actions).
  - Paused: where/why from the record and Resume; do not invent a pause reason.
  - Landed: real landing facts available in the record/summary; omit a commit
    SHA or "Open commit" when not recorded; never show fixture values.
  - Cleanup: the real current step/task and progress.
- Primary verbs use the existing action plan; a state change comes only from
  the next scan. No fixture "attempt 3 of 3", hard-coded "next step" or
  step-id-specific prose is allowed; generic outcomes/next-step computation
  may use the pinned graph's dependencies.

### Steps rail

- Lists every step of the **run's pinned flow** (never the latest template)
  with all step kinds. Progress summary shows `N / M done` where done counts
  real `done` steps (and the per-step segment strip), not a fabricated progress
  fill. Rows show the step id, a human outcome, attention state when
  waiting/failed/paused, and a duration only when real timestamps support one
  (otherwise blank/"—"). A running row's state glyph is `motion::spinner` and
  the bare word `running` is not repeated beside it: a per-task step's row
  names the task lanes actually in flight (`task 02 · task 04`), and a gate or
  merge keeps its own sentence ("running the gate", "merging the queue"). The
  selected-step header tile follows the same rule, and reduced motion keeps the
  static glyph and the word. Motion also requires a live driver: this
  window's own worker, or another warp-flow process holding the repository's
  run lock — the rail row, the mini rail and the selected-step tile animate
  only then. A record that still says `running` with no lock holder is a
  takeover, so they keep their static glyphs and the row shows the record's
  outcome word instead of the live-lanes label. Skipped conditional/disabled
  steps read
  `skipped`, never `done`; unknown/not-run steps read "not run yet" or a real
  dependency wait derived through `Workflow::dependencies`.
- Phase groups (Plan, Build, Verify, Merge, Close) are derived from the pinned
  graph's kinds/dependencies/merge references, never from hard-coded step IDs.
  Every step appears exactly once; a graph that fits no phase classification
  falls back to one Steps group. Group collapse is view state. Selecting a row
  selects that step in the main panel and pushes history.
- **A per-task step's task lanes are its sub-rows.** Under such a step the rail
  lists one row per task (state glyph, `NN`, task title, state word) so the
  step's own lanes are readable where the step is named. They follow the step's
  work under them by default: open once some task has work recorded while at
  least one task is still unfinished (neither done nor skipped), folded when
  every task is finished or before any task has started. The step's own
  aggregate state does not decide this — a step that reads `done` because one
  task finished keeps its lanes open while another task has not run yet. A
  chevron on the step row (`flow-rail-step-toggle-<id>`) overrides that; the
  override is view state and pushes no history. The chevron is drawn only
  while its row is hovered (or the control has keyboard focus) and sits in
  the row's left padding, so a resting rail is plain rows and showing the
  disclosure never moves the state glyph. A step that is not `per_task` has no
  toggle.
- **A step or lane click lands on the Run tab.** The record of the clicked
  step is the point of the click, so the rail switches the open run to its Run
  tab, selects the step, and selects the task: a lane click picks exactly that
  task, a step-row click picks the lane the step is working on (else the task
  the step already resolved to). A row click also opens the step's folded task
  lanes — the row is enough, the chevron is what folds them again — and that
  opening is view state, never a history entry. The strip marks the task and
  the record shows it. A real move is one history entry; reselecting the same
  step and task is not navigation.
- The rail header offers the chart/list toggle. **Flow** shows the same
  graph as the run's read-only pinned flow (real `ui::graph` layout/routing
  and node states), with the selected step highlighted; selecting a node
  selects that step in the middle. The chart header shows `Open flow`, which
  opens the repository's flow editor in Repos (existing screen; not
  redesigned) on the flow matching the run's name when one exists, or the
  repository default otherwise. In Step mode the selection is a row; in Flow
  mode it is a node; switching modes preserves the selected step. The mini
  rail shows the same Steps.

### Selected-step record

- The header shows step id, real kind, per-task flag, pinned workflow revision
  and a real duration when available. For a per-task step with more than one
  task, a task selector lists real tasks (number/title), with the selected
  task's intent below it; the selector is a vertical list of full-width task
  rows rather than a clipped or scrolled strip, so every task stays reachable
  at any pane width, a long title truncates at the pane's edge and the state
  word sits at the right. The selected row carries the rail's vertical
  accent bar on its left edge, not a tab underline. With one task (or
  non-per-task) no task selector is
  needed. Task selection scopes every section and pushes history.
- Sections appear only when real data exists, in the design's order/group
  surfaces:
  1. **What happened** — real state/outcome, log/repair summary and current
     task; no invented narrative for unknown step ids.
  2. **Primary document** — the step's real declared/existing artifact(s)
     rendered inline (spec for analyze, task/review artifact for review,
     summary for summary, plan if it exists); review verdict only from the
     artifact front matter; no output is shown as done when the artifact is
     absent. Unframed, readable measure.
  3. **Gate** — the pinned step's command, its real per-task results/lanes and
     attempt facts; a failure line from the real repair/log. No fixed command
     or fake timeout.
  4. **Changed files** — the selected task's real files via the shared
     `task_read`; each file expands its unified diff inline (no modal) with
     old/new line numbers and hunk headers; omit the section for steps/tasks
     with no files. Only the selected task's files appear. The section carries
     **one** labelled action: `Changes` (an arrow glyph and the word) at the
     right edge of its head, opening the selected task in the Changes tab. The
     provenance line below is plain meta with no button, and a file row's own
     Changes action is a quiet arrow glyph that appears while the row is
     hovered (or the glyph has keyboard focus), sitting inside the row before
     the inline-diff chevron and naming its file in its tooltip and accessible
     label. The row click stays the inline-diff toggle.
  5. **Artifacts** — other real documents/sessions for the step/task, each
     expanding inline as a reading panel; opening the full reader can switch
     to Documents for the same file. Sessions are real recorded session files.
  6. **Attempts** — real attempts/repairs scoped to the selected step/task,
     with the actual budget and duration only where recorded; failed/skipped
     attempts follow existing semantics.
  7. **Log** — the real durable/live log lines scoped to the selected step and
     task where the record gives that scope; do not show another task's lines
     or fabricate per-step logs when none exist.
- Empty sections are omitted; a missing/moving file shows a one-line
  explanation, not a broken panel. Document/diff expansion grows by content
  with no internal height cap. The old step drawer and step-preview modals are
  not used from the Run tab.
- A Needs triage run's entry step is carried by the triage band above; its
  separate record is not drawn unless the person selects another step in the
  rail, which then keeps the normal record below the band.
- All values and file paths come from the scan, workflow and background
  readers. No hard-coded 14-step narrative, PR card, fabricated durations or
  generated docs.

## Tech Stack

GPUI/`gpui-kit`, `warpui-kit-core` controls/fields/icons/motion, the family
markdown renderer and `warpui-kit-diff`; `src/ui/graph.rs` is reused for the
Flow rail. `task_read`/`document` come from `runs-foundation`; held
approval comes from `review-actions` through `Host`.

## Commands

- Build: `cargo build --locked`
- App tests: `cargo test --locked -p warp-flow`
- Run probes: `cargo test --locked -p warp-flow --test run_probe --test screens_probe`
- Focused new probes: `cargo test --locked -p warp-flow --test run_workspace_probe`
- Core tests (if engine consumers change): `cargo test --locked -p warp-flow-core`
- Lint: `cargo clippy --locked --all-targets -- -D warnings`
- Format: `cargo fmt --all --check`

## Project Structure

```
src/ui/detail.rs          run head, three-tab strip and route integration
src/ui/run.rs             Run tab orchestration, state focus, waiting card call
src/ui/run_question.rs    new: waiting card/options/Answer + Open brief dialog
src/ui/run_rail.rs        new: Steps rail and read-only Flow rail
src/ui/run_record.rs      new: selected-step/task record and inline expansions
src/ui/review_modal.rs    shared confirm content for held approval (if placed
                          here by the Plan; Changes uses the same behaviour)
src/ui/graph.rs           reused flow layout/routing
src/ui/window.rs          RunTab/history/view-state integration
tests/run_probe.rs,
tests/screens_probe.rs,
tests/run_workspace_probe.rs   rewritten + new probes
```

No UI code reads files/git directly; it calls the foundation readers and host
actions. Changes owns its own tab body (separate spec).

## Code Style

```rust
// The tab renders the selected record; the record is a pure projection.
fn record_for(run: &Run, step: &StepView, task: Option<u32>) -> StepRecord {
    StepRecord {
        state: step.state,
        failed: failure_line(run, step),
        task,
        intent: task.and_then(|n| run.task_intent(n)),
        revision: run.graph.as_ref().map(|g| g.revision),
    }
}
```

- Use the existing state/color/icon vocabulary and `theme::scaled`; no
  fixture-specific labels for unknown steps.
- A step's data is selected by id from the pinned graph; never use the latest
  template or parse a diff in the view.
- Prefer small pure projections + kit controls; new composites (split,
  option cards, task tabs) are composed from kit primitives and keep
  accessibility roles/names.

## Testing Strategy

- Run workspace probe: 60/40 default, drag and keyboard clamping, collapse/
  restore, sticky rail, mode toggle, selection survives mode change; step/task
  selection scoping; history entries for step/task/file/doc/Open brief.
- Question/state probe: waiting card appears once for a waiting run; approve
  requires a choice; writes literal yes/no plus note; plan/result copy; note
  alone cannot approve; held-result approval uses the review action; blocked/
  paused/landed/triage/running cards use only real fields; no fixture strings.
- Triage band probe: the band shows the real first enabled step, kind and
  pinned revision and the real plan line; its editor holds the whole spec file
  (front matter included), takes typing and toolbar formatting, writes exact
  bytes atomically only on Save, restores on Discard, holds Start while dirty
  and releases it after Save; Open in Documents lands on `spec.md`; the entry
  step's separate record is omitted while another rail step still brings its
  record back; Ready and Needs info keep the old summary card.
- Record probe: every section scoped to selected step/task; artifacts/diffs
  expand inline; missing artifact shows a fallback; generic custom flow
  steps render without fixture names; Flow rail selects a graph node.
- Existing `run_probe`, `actions_probe`, `screens_probe` are rewritten for the
  new workspace/tabs; both suites, clippy and fmt pass.

## Boundaries

- Always: render the pinned workflow and real record; route answers/actions
  through `Host`; keep exactly three tabs; use foundation readers; preserve
  skip/waiting/failed semantics; update history on selection changes.
- Ask first: changing question vocabulary, adding new step kinds/structured
  options, reading git directly from the view, moving the graph editor,
  changing notification/action semantics, adding dependencies.
- Never: fabricate step narratives/durations/PR evidence/commit SHAs; show a
  step as done without its artifact; answer with a word the engine does not
  understand; treat a note as approval; simulate pause/resume/retry in memory;
  open a second step drawer or duplicate the waiting card.

## Success Criteria

1. Run page shows exactly Run/Changes/Documents; the run head backlink/menu work
   and never offer refused engine actions.
2. The Run tab is a working 60/40 resizable/collapsible workspace with a
   pinned-flow Steps rail and Flow rail; selecting a row/node selects
   the same step and pushes history.
3. A waiting run's one card shows the real question, supports the approved
   radio options and writes literal yes/no (+optional note), and supports the
   declared select/multi/text shapes with their validation; Open brief is
   read-only and can open the document in Documents.
4. Selected-step/task records show real documents, gates, changed files/diffs,
   artifacts, attempts and scoped logs; missing data is omitted/explained and
   unknown step ids work without fixture copy.
5. Held result shows the on-hold state and uses review-actions for later
   approval; all state changes wait for the engine scan.
6. Existing/new probes and both suites, clippy and fmt pass.
7. A Needs triage run's band carries the editable `spec.md` inline: the raw
   file loads from a background read, Save writes it atomically on request
   only, Start is held while the draft is dirty, and the entry step's separate
   record is not duplicated.

## Out of Scope (Deferred)

- The prototype's PR/merge-queue question, custom option intents, fixed
  fourteen-step prose, step-specific fixture docs and "Open commit".
- Changes and Documents tab bodies (separate specs).
- Repos flow editor changes; editing the pinned graph from the Run rail.
- Persisting rail ratio/collapse/selection across restart; global `?` shortcut.

## Open Questions

None. The three-tab layout, real-data rule, question mapping and held-result
approval were confirmed by the user and the approved map.
