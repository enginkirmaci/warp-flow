# Spec: Documents tab — V1

Status: proposed  
Depends on: `runs-foundation`  
Umbrella: [`../SPEC.md`](../SPEC.md) · Map: [`capability-map.md`](capability-map.md)

## Objective

Rename and reshape Artifacts into the design's **Documents** tab: a 240 px list
of the issue folder's real documents beside a 760 px markdown reader, with
task checkboxes rendered as read-only ticks. The reader is the default, and the
existing guarded Edit/Save flow for owner files remains available when the
engine is idle.

Target user: the operator reading the spec, tasks, reviews, questions,
sessions, summary and repairs of a run.

Success: a person can open any real issue-folder document from the list or an
"Open in Documents" link, read it at a comfortable measure, and edit only the
files the person owns while the engine is not driving; no fixture documents or
engine-file writes are introduced.

## Current behavior

`src/ui/screens/artifacts.rs` has a 240 rail and 760 reader, reads the folder
through a private loader, lists Spec/Tasks/produced docs/run record/sessions/
repairs/workflow file/questions, renders markdown and lets a person edit
`spec.md`, `tasks.md` and task files when the engine is idle. Its tests cover
file selection, save/dirty, engine ownership refusal, reveal-by-path and tab
ordering. The prototype calls the tab Documents, uses a raw relative-path list
and shows the reader as read-only.

## New behavior

### Layout and list

- The tab body is a two-column page: a 240 px document list (header "Documents"
  and real count) and the reading pane at a 760 px measure. The list scrolls on
  its own; the selected row is visibly selected; the reader shows the path
  relative to the issue folder (`.scratch/<id>/<relative>`) and a read-only or
  Edit affordance.
- The list is the real issue folder content, in one deterministic order:
  1. `spec.md`
  2. `tasks.md` when present
  3. task files under `issues/NN-*.md`
  4. produced top-level documents (for example `review-NN.md`, `summary.md`,
     a plan document if one exists, other `.md` files)
  5. `run.md`
  6. `questions/NN.md` (an open question carries its state tag)
  7. `sessions/*.md`
  8. `repairs/NN.md`
  Every entry is a real file; absent files are not invented. `workflow.toml`
  is shown in the Workflow rail and inputs under `attachments/` are not listed
  here (they are inputs, not documents). A file a step wrote that this build
  does not know appears as a produced document, never silently dropped.
- Rows show the file's relative path/name (matching the design's file list), a
  type/state cue where useful, and are selectable by mouse/keyboard. Missing
  folders/no documents show an explicit empty state. A folder read error is one
  inline sentence, not a blank pane.
- Selecting a document pushes one history step; an invalid/missing selection
  falls back to `spec.md` or the first entry. Opening from an `Open in
  Documents` link switches to Documents, selects that real path (including an
  entry whose read completes later) and pushes history so Back returns to the
  previous overlay/view. Scroll/selection are restored by the foundation
  history model.

### Reader

- Renders markdown through the family markdown kit at the reading measure;
  task lists render as checkboxes (read-only ticks); headings, code, lists and
  images follow the existing renderer, with relative image links resolved from
  the issue folder so an `attachments/<name>` link works in any of its
  documents. Non-markdown is not listed here.
- A missing/unreadable document shows a one-line notice (the path and reason),
  not a half-rendered page. A produced document not yet written is absent from
  the list rather than a fake empty shell.
- The reader is the default for every document. For engine-owned files
  (`run.md`, produced artifacts, sessions, repairs, questions, workflow) show
  read-only state and never an Edit action. For person-owned files (`spec.md`,
  `tasks.md`, task files) show **Edit** when `runs-foundation`'s
  `edit_permission` allows it; while the engine is driving/external owner is
  active, show the existing refusal note and keep editing disabled. The exact
  lock wording follows the existing screen and names the engine owner.

### Editing (preserved capability)

- Edit opens the existing live markdown editor for that one file; Save is
  atomic (temp file + rename next to target), Cancel leaves edit mode without
  writing, and a dirty indicator appears while edited. The existing per-file
  draft rule stays: switching documents keeps an unsaved draft and marks its
  row, rather than silently losing it. Save uses the existing
  `write_artifact`/permission guard; an error keeps the buffer and shows the
  reason. Engine files remain read-only; no UI writes while a run is driving.
- The protocol/format of `spec.md`, `tasks.md` and task files is unchanged.
  Editing a task does not start a step or rewrite the run record.
- Opening a different document, changing run or switching tabs commits nothing
  silently: unsaved text is kept per file under the existing draft contract;
  changing run clears drafts for the old run only after the screen's existing
  guard.

## Tech Stack

GPUI/`gpui-kit`, `warpui-kit-core` list/button/field primitives and the family
markdown live editor/reader (`warpui-kit-markdown`), over the foundation
`document` reader and `write_artifact` permission helper. No new markdown or
diff renderer.

## Commands

- Build: `cargo build --locked`
- App tests: `cargo test --locked -p warp-flow`
- Document probe: `cargo test --locked -p warp-flow --test documents_probe`
  (renamed/rewritten from `artifacts_probe`)
- Foundation reader tests: `cargo test --locked -p warp-flow --lib document::`
- Both suites: `cargo test --locked -p warp-flow` and
  `cargo test --locked -p warp-flow-core`
- Lint: `cargo clippy --locked --all-targets -- -D warnings`
- Format: `cargo fmt --all --check`

## Project Structure

```
src/ui/screens/documents.rs   new: Documents screen/reader/editor (evolved from
                              artifacts.rs)
src/ui/screens/mod.rs         screen route/show integration
src/ui/document.rs            foundation shared issue-folder reader
src/ui/screens/artifacts.rs   retired after its tests move to documents_probe
tests/documents_probe.rs      renamed/rewritten artifacts_probe
```

The foundation reader owns folder listing/reading; Documents owns only view
state, editor lifecycle and rendering. Existing save/dirty/reveal tests must
survive in equivalent form.

## Code Style

```rust
// The view renders the foundation's real folder reading.
fn documents_for(folder: &FolderRead) -> Vec<DocumentRow> {
    order_documents(&folder.files)
        .into_iter()
        .map(|file| DocumentRow {
            selectable: true,
            editable: file.editable && folder.can_edit,
            ..DocumentRow::from(file)
        })
        .collect()
}
```

- Reuse the existing markdown editor and permission guard; do not hand-roll
  markdown rendering or file writes.
- Keep document ordering and editability pure and unit-tested; views render
  from the model. Label rows with the real relative path.
- Every row/action has a debug selector and accessible name; the reader has a
  heading/status for missing data.

## Testing Strategy

- Probe: list contains the real issue-folder docs in the approved order and
  none of the fixture files; labels show relative paths; selection and scroll
  restore via history; empty folder and read-error states; task checkboxes
  render read-only.
- Edit probe: spec/tasks/task files editable when the engine is idle; save
  writes atomically and in place; Cancel leaves edit mode without writing;
  engine-owned docs and a driving run are read-only with the refusal message;
  a dirty draft survives switching documents/tabs per the existing draft rule.
- Reveal probe: Open in Documents from the Run brief selects the real document,
  pushes history, and Back restores the brief/view; reveal for a file that is
  still loading lands when the read completes.
- Existing `artifacts_probe` invariants are retained in `documents_probe`;
  `screens_probe` expects three tabs (Run/Changes/Documents). Both suites,
  clippy and fmt pass.

## Boundaries

- Always: list/read real issue-folder markdown; show real paths and count;
  keep engine files read-only; guard edits with `edit_permission`; write
  atomically; push history for selection/reveal; preserve existing editing
  tests.
- Ask first: listing attachments/workflow file or non-markdown docs; changing
  document ordering/labels; changing the ownership rule; adding a new editor
  or renderer; persisting selection/drafts.
- Never: fabricate documents/checkboxes; write `run.md`, questions, sessions,
  reviews, repairs or workflow from this screen; edit while a run is driving;
  touch files outside the issue folder; lose an unsaved buffer silently.

## Success Criteria

1. Documents is a 240/760 reader with the real issue-folder documents in the
   approved order, real paths and count, and honest empty/error states.
2. Markdown and task lists render through the family renderer; selecting a
   document and Back/reveal follow history and restore scroll.
3. Engine files are read-only; owner files expose Edit/Save only when the
   engine is idle, with atomic writes and the existing refusal messages.
4. Open in Documents from the Run brief lands on the same document and Back
   restores the prior view; no attachment/workflow fixture rows appear.
5. Existing save/dirty/ownership/reveal invariants are covered by probes; both
   suites, clippy and fmt pass.

## Out of Scope (Deferred)

- The removed/retired History document/journal and old top-level Workflow tab.
- Document search, backlinks, side-by-side preview or attachments viewer.
- Editing engine-owned documents, conflicts or workflow from this screen.
- Persisting the selected document across restart; multi-window editing.

## Open Questions

None. The user confirmed keeping the reader plus guarded editing.
