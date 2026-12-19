# 16: New run page

**Status:** resolved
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

- [x] New run is a page in the detail pane with the Runs list retained; Back/
      Cancel and Esc precedence restore the exact prior view via history.
- [x] Local files and real repository Markdown documents can be picked,
      previewed honestly, removed and deduplicated; no Jira control or fixture
      appears.
- [x] Prompt-only, source-only and mixed creation write a valid unique issue
      folder, copy every source into `attachments/`, list it in `spec.md`, and
      leave no partial folder on error.
- [x] Create enables exactly for prompt/source; Ctrl-Enter and Esc work; after
      success the real scan opens the new run in Triage.
- [x] Existing file/paste/drop and create invariants remain covered by the
      rewritten `new_run_probe`.

## Verification

- [x] `cargo test --locked -p warp-flow --test new_run_probe --test history_probe`
- [x] `cargo test --locked -p warp-flow --test board_probe`
- [x] `cargo test --locked -p warp-flow`
- [x] `cargo build --locked`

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

## Comments

- 2026-12-19: replaced the modal overlay root with a New run page in the
  Runs detail pane while the Runs list stays beside it (no scrim). The header
  carries Back to runs, "New run" + subtitle, Cancel and Create run. Opening the
  page pushes the view it replaces; Back, Cancel, title-bar Back and Esc restore
  that exact view through history, with Esc closing an open picker first. The
  page focuses the request field on open and Ctrl/Cmd-Enter creates when ready.
  The left column defaults the repository to the current Runs scope or the first
  configured repo, offers configured repo chips, base branch `main`, a large
  request area with paste, Context buttons **Attach file** (existing OS picker)
  and **Document** only, and the Triage note. Document opens a
  `warpui-kit-picker` filtered picker over the chosen repo's real `README.md` +
  `docs/**/*.md` (checked rows, dedup, read errors inline); drag/drop anywhere on
  the page and image paste still attach through the existing read path. The
  right column Sources shows the count, selectable tabs with remove buttons and
  a large preview in the new `src/ui/source_preview.rs` module: Markdown through
  the family read-only renderer (tested read-only), PNG through the existing
  decode path, text/log in a monospace reader, and unknown/binary/unreadable
  files as a metadata notice; the empty state explains what will appear and
  that a prompt alone is enough. Removing the selected source picks a remaining
  one or the empty state. Create calls `run_create::create_issue_with_sources`
  with path-backed sources and pasted attachments: prompt-only, source-only
  (title/slug/brief from the first source) and mixed forms write all sources to
  `attachments/`, keep atomic cleanup, preserve the form with inline errors, and
  insert no fake card — the real scan opens the new Triage run with Start run
  reachable. `window.rs` changes are scoped to the page route/history/overlay
  identity; tab count is unchanged. Rewrote `tests/new_run_probe.rs` (12 tests:
  page/list retention and focus, Back/Cancel/title-Back/Esc precedence and exact
  history restore, real document discovery/filter/check/read-failure, markdown
  read-only preview, previews for PNG/log/binary/removal to empty, drag/drop,
  OS-picker attachments and spec content, pasted image, source-only create and
  unique slug, repo scope/default/switch and subfolder write, prompt-only
  Ctrl-Enter create, inline create failure preserving the form). Verification
  with a task-local target cache (the shared target was being written by
  concurrent worktrees with another `warp-flow-core`): `cargo test --locked -p
  warp-flow --test new_run_probe --test history_probe` (12 + 7 passed),
  `cargo test --locked -p warp-flow --test board_probe` (15 passed),
  `cargo test --locked -p warp-flow` (all suites passed, 209 lib tests),
  `cargo build --locked`, `cargo fmt --all --check`, and
  `cargo clippy --locked --all-targets -- -D warnings` (clean; only pre-existing
  path-override manifest warnings). Limitation inherited from Task 15's pure
  layer: readiness/title/source-only brief count path-backed `Source`s, so a
  pasted-image-only form without a prompt or path source is not ready.
