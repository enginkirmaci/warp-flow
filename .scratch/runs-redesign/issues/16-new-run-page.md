# 16: New run page

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** 09, 11, 15
**Source:** [`SPEC-new-run.md`](../../../spec/SPEC-new-run.md)

## What to build

Turn the New run modal into the design's page and wire real sources:

- The page occupies the detail pane while the Runs list remains visible, opened
  from the list's New run button. Header: Back to runs, title/subtitle, Cancel,
  Create run. Back/Cancel restore the previous view through history; Esc closes
  an open picker first, then the page; Ctrl/Cmd-Enter creates when ready.
- Left column: real repository picker (default current scope or first repo),
  large Request area, Context buttons **Attach file** and **Document** only (no
  Jira) with inline pickers (kit picker for repository documents/file list;
  existing OS picker, drag/drop and paste keep working), and the Triage note.
  Document picker lists real `README.md` + `docs/**/*.md`; selecting reads the
  actual file and adds it once.
- Right column **Sources**: count, selectable tabs with remove buttons, large
  preview; Markdown rendered via the family renderer (read-only task ticks),
  PNG via existing decode, text/log monospace, unknown/binary as a metadata
  notice; empty state explains what will appear and that a prompt alone is
  enough. Empty after removal selects a remaining source or the empty state.
- Creation uses `run_create.rs` from Task 15: enabled by prompt or source,
  source-only title/slug/brief, all sources copied to `attachments/`, atomic
  failure cleanup, inline errors preserving the form. On success do not insert
  a fake card; the next scan opens the created Triage run.
- Replace the modal overlay root with the page route and push its history entry;
  add a preview/source module if needed to keep `new_run.rs` browsable.
- Rewrite/extend `tests/new_run_probe.rs`: page/list retention, Back/Cancel/Esc
  precedence, pickers/previews/removal, source-only create, attachments/spec
  content, Ctrl-Enter, history and inline errors.

## Acceptance criteria

- [ ] New run is a page in the detail pane with the Runs list retained; Back/
      Cancel and Esc precedence restore the exact prior view via history.
- [ ] Local files and real repository Markdown documents can be picked,
      previewed honestly, removed and deduplicated; no Jira control or fixture
      appears.
- [ ] Prompt-only, source-only and mixed creation write a valid unique issue
      folder, copy every source into `attachments/`, list it in `spec.md`, and
      leave no partial folder on error.
- [ ] Create enables exactly for prompt/source; Ctrl-Enter and Esc work; after
      success the real scan opens the new run in Triage.
- [ ] Existing file/paste/drop and create invariants remain covered by the
      rewritten `new_run_probe`.

## Verification

- [ ] `cargo test --locked -p warp-flow --test new_run_probe --test history_probe`
- [ ] `cargo test --locked -p warp-flow --test board_probe`
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo build --locked`

## Where it lives

- `src/ui/new_run.rs` — page state/render, pickers, tabs, previews
- `src/ui/window.rs` — page route/history/open-created-run integration
- `src/ui/source_preview.rs` (new, or equivalent module split)
- `tests/new_run_probe.rs`

## Dependencies

- 09 — Back/history and snapshot.
- 11 — Runs list New run entry point.
- 15 — pure source/create layer and picker dependency.

## Estimated scope

Medium-large — 4 files, page UX and probes.
