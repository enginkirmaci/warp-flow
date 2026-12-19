# 17: Documents tab

**Status:** resolved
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

- [x] Documents lists only real issue-folder markdown in the approved order,
      with relative-path labels, count, state tags and honest empty/error
      states; no workflow/attachment fixture row appears.
- [x] Markdown/task checkboxes render; selection/reveal and Back/scroll restore
      work through history.
- [x] Engine files are read-only; owner files edit only when permitted, with
      atomic save, Cancel semantics and existing draft marks; no engine file is
      written.
- [x] Existing Artifacts save/dirty/ownership/reveal tests survive as
      `documents_probe`; `screens_probe` expectations are updated only for the
      label.
- [x] No tab-count or Workflow-tab change is made here (Task 25 owns that).

## Verification

- [x] `cargo test --locked -p warp-flow --test documents_probe`
- [x] `cargo test --locked -p warp-flow --test screens_probe`
- [x] `cargo test --locked -p warp-flow`
- [x] `cargo build --locked`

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

## Comments

- 2026-12-19: replaced `src/ui/screens/artifacts.rs` with
  `src/ui/screens/documents.rs` over the shared `document` reader. The 240 px
  list now shows only real issue-folder markdown in the approved order, with
  relative-path labels, a real "N documents" count, open-question state tags
  from front matter, an empty state and a one-line read-error state;
  `workflow.toml` and `attachments/` are never listed. The 760 px reader is
  read-only by default through the family markdown renderer (task checkboxes
  inert), shows `.scratch/<id>/<relative>` with a Read-only tag or an Edit
  action, and keeps the existing lock notes and engine-driving sentence.
  Owner files open the existing live editor on Edit, Save uses the atomic
  `write_artifact` seam, Cancel discards the draft without writing, and
  per-file draft marks survive switching documents. Selection/reveal now
  reports through the window so a user select or "Open in Documents" request
  pushes history, records `view_state.selected_document`, and the new
  `documents_scroll` snapshot field restores the reader offset on Back
  (delayed until the restored document reports its height so the first layout
  frame cannot clamp it to the top). The tab label/key is now Documents, with
  the four-tab strip unchanged for Task 25; `screens_probe` updates only that
  expectation. `tests/artifacts_probe.rs` moved to `tests/documents_probe.rs`
  (8 tests covering approved order, labels/count/state tags, reader and task
  markdown, Edit/Save/Cancel, drafts, ownership/driving refusals, empty/error
  states, refresh, reveal while loading, and history/scroll restore including
  Open in Documents). The shared reader's `DocumentKind::Workflow` and
  `read_text` are no longer used by the retired Artifacts screen, so they carry
  targeted `allow(dead_code, reason = ...)` annotations to keep clippy clean
  for callers that still use the explicit workflow row or single-file reads.
  Verification: `cargo test --locked -p warp-flow --test documents_probe`
  (8 passed), `cargo test --locked -p warp-flow --test screens_probe`
  (6 passed), `cargo test --locked -p warp-flow`, `cargo test --locked -p
  warp-flow-core`, `cargo build --locked`, `cargo fmt --all --check`, and
  `cargo clippy --locked --all-targets -- -D warnings` (clean; only the
  pre-existing unused `warpui-kit-picker` manifest warning).
