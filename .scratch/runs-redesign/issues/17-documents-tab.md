# 17: Documents tab

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 03, 09
**Source:** [`SPEC-documents.md`](../../../spec/SPEC-documents.md)

## What to build

Reshape Artifacts into the design's Documents screen:

- Create `src/ui/screens/documents.rs` from `artifacts.rs` (retire the old
  file; update `screens/mod.rs`), using the shared `document` reader. Keep the
  240 px list and 760 px reader; list real issue-folder documents in the
  approved order: `spec.md`, `tasks.md`, task files, produced top-level docs,
  `run.md`, questions, sessions, repairs. Labels show relative paths; open
  questions carry a state tag; `workflow.toml` and `attachments/` are not listed.
  Show a real count, empty state and one-line read-error state.
- The reader renders markdown/task checkboxes via the family renderer and shows
  `.scratch/<id>/<path>` plus read-only/edit affordance. Engine-owned files are
  always read-only with the existing lock note. Owner files (`spec.md`,
  `tasks.md`, task files) show Edit only when `edit_permission` allows; Edit
  opens the existing live editor, Save is atomic, Cancel leaves edit mode
  without writing, and the existing per-file draft marks are kept. Refuse edits
  while the engine drives with the existing sentence.
- Preserve selection/reveal API and history: selecting a document or an
  "Open in Documents" request switches to the selected real path (including a
  still-loading read) and pushes history; scroll/selection are restored by the
  snapshot. Update the tab label to Documents in this task if it can be done
  without changing the final tab count (the three-tab switch remains Task 25).
- Rename/rewrite `tests/artifacts_probe.rs` → `tests/documents_probe.rs`; keep
  every save/dirty/ownership/reveal invariant in equivalent form; update
  `tests/screens_probe.rs` for the label where needed.

## Acceptance criteria

- [ ] Documents lists only real issue-folder markdown in the approved order,
      with relative-path labels, count, state tags and honest empty/error
      states; no workflow/attachment fixture row appears.
- [ ] Markdown/task checkboxes render; selection/reveal and Back/scroll restore
      work through history.
- [ ] Engine files are read-only; owner files edit only when permitted, with
      atomic save, Cancel semantics and existing draft marks; no engine file is
      written.
- [ ] Existing Artifacts save/dirty/ownership/reveal tests survive as
      `documents_probe`; `screens_probe` expectations are updated only for the
      label.
- [ ] No tab-count or Workflow-tab change is made here (Task 25 owns that).

## Verification

- [ ] `cargo test --locked -p warp-flow --test documents_probe`
- [ ] `cargo test --locked -p warp-flow --test screens_probe`
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/screens/documents.rs` (new; from artifacts.rs)
- `src/ui/screens/artifacts.rs` (retired)
- `src/ui/screens/mod.rs`
- `src/ui/window.rs` — label/route/reveal wiring
- `tests/documents_probe.rs` (new name)

## Dependencies

- 03 — shared `document` reader.
- 09 — history/scroll integration.

## Estimated scope

Medium-large — 5 files including the screen move and probe rename.
