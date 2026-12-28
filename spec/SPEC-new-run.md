# Spec: New run page — V1

Status: implemented  
Depends on: `runs-foundation`  
Umbrella: [`../SPEC.md`](../SPEC.md) · Map: [`capability-map.md`](capability-map.md)

## Objective

Turn New run from a modal into the design's page in the detail pane and make
its Sources real: local files and actual repository Markdown documents can be
picked, previewed at full size, removed, and copied durably into the new issue
folder. A source alone is enough to create a run. Jira is not part of this
version. The same page carries **Run Setting**, a per-run effort control that
shifts the pinned flow's harness efforts and previews every step before Create.

Target user: the developer starting a run from a prompt, a file, or a repository
document they want the harness sessions to read.

Success: the Runs list stays beside the page; every source is a real file the
person selected with an honest preview; Create writes the same `.scratch/<slug>/`
protocol as today (plus sources) and never starts a step; Run Setting previews
and pins per-run efforts while the repository's `.flow/` files stay untouched.

## Current behavior

`src/ui/new_run.rs` is a centered modal over a scrim. It accepts one repository,
a mandatory request and local file attachments (OS picker, drag/drop, paste
image, 10 MB cap) and writes `spec.md` plus `attachments/<name>`. Title/slug
come from the request first line. There is no page route, source picker, source
preview, repository-document source or source-only creation. The existing
`spec.md` format and atomic/cleanup behaviour are tested in this file.

## New behavior

### Page and navigation

- New run is a page in the detail pane while the Runs list stays visible (no
  scrim). Header: Back to runs, title "New run", the explanatory subtitle,
  Cancel and the filled **Create run**. The page is pushed on the history stack;
  Back/Cancel restore the exact previous view (scope/query/list visibility/run
  selection). Esc closes an open picker first; a second Esc leaves the page.
  Ctrl/Cmd-Enter creates when ready. Opening the page focuses the request field.
- The target repository defaults to the current Runs scope when one repository
  is selected, otherwise the first configured repository. It is chosen from the
  real configured repositories; an empty configuration disables creation with
  an explanation. The branch label is the real base branch ("main" when no
  repository-specific base is known; do not invent another branch).
- The note "The run starts in Triage. Nothing executes until you press Start"
  is shown. Create writes the folder only; it never starts the run.

### Sources

- A source is either a **local file** (existing picker, drag/drop, paste image)
  or a **repository document** (Markdown under the repository's `docs/`
  directory, recursively, plus the repository root `README.md`). Repository
  documents are listed deterministically by relative path, with title from the
  first H1 or file stem; hidden/ignored folders are not scanned. Selecting one
  reads the actual file; no fixture/placeholder documents.
- The left column has **Context** buttons for **Attach file** and **Document**
  only (no Jira control). Each opens a short picker with a search/filter input
  (the family picker may be used; `warpui-kit-picker` is in scope) listing the
  real choices. Already-added sources are disabled/checked. Selecting adds the
  source once, closes the picker and selects it. A file dialog remains the OS
  picker; drag/drop and image paste keep working anywhere on the form.
- The right column is **Sources**: count, one selectable tab per source with a
  remove button, and the large preview. Removing a source selects a remaining
  one or shows the empty state; duplicates are prevented by source identity
  (kind + path/name). With no sources the empty state explains what will
  appear and that a typed prompt alone is enough.
- Previews render real content at full width: Markdown via the family markdown
  renderer (task checkboxes as read-only ticks), PNG images through the existing
  decode path, text/log files in a monospace reader, and unknown/binary files
  as a metadata/notice card rather than garbage. Repository documents are
  Markdown. Preview reading errors leave a clear notice; a failed source read
  never adds a partial source.
- Selected sources are held as bytes (or read at create for repository
  documents) with a unique attachment name so two files with the same basename
  do not collide.

### Run Setting

- A **Run Setting** section sits in the left column after Flow and before
  Request. It shows **Max effort** as tier chips drawn from the merged effort
  ladder of the enabled harness steps with explicit efforts, read from the
  cached harness catalog; the flow's own highest explicit effort is marked
  `flow max` and is the starting value. The catalog read is passive and never
  starts a harness.
- The control offers every tier of that ladder, so it can go below or above the
  flow max. Moving it N tiers sets a shift `delta = ±N`: every enabled harness
  step with an explicit effort moves N positions in its own model's ladder,
  clamped to its first and last variant. An unset effort stays the model default
  and is never shifted or guessed. A row whose model lacks the shifted tier
  lands on its nearest available tier and is marked; a row clamped at an end is
  marked `at lowest` or `at highest`.
- The flow ladder is the merge of the models' ordered variant lists. The merge
  is accepted only when it yields one shared order; if the models' ladders never
  order each other (for example disjoint tier names), the section is disabled
  and names the models. A missing model, a model with no variants, or a declared
  effort the model does not publish disables the section with the step and
  model named; the resolver never substitutes a value. No explicit effort
  anywhere says "This flow leaves every effort to the model default"; no
  resolved flow (an unpinned run) says "Choose a flow to set its effort."
- A collapsible **Breakdown** (closed by default) lists every enabled harness
  step in pipeline order: step id with a per-task badge, model, Flow effort, Run
  effort and any clamp or gap note. Unset efforts read "Model default". A
  footnote names the non-listed gates, questions, merge, summary, cleanup and
  disabled harness steps with counts. The panel is read-only; per-step effort
  stays in the flow editor.
- A one-line summary under the control states the move and how many harness
  steps shift ("At the flow max · no step effort changes", "1 tier below the
  flow max · 2 of 3 harness steps shift"); helper copy states that the shift
  moves every harness step in its own model's ladder. Picking the flow max again
  returns to following the flow. Changing the repository or selected flow resets
  the choice to the new flow's max and closes the Breakdown.
- The Breakdown is a disclosure button with its expanded state, the tier chips
  report their toggled state and accessible names, and clamp/gap notes are text,
  not colour alone.
- Create resolves the selected flow exactly as before and applies the same pure
  resolver with the same cached catalog and chosen tier before pinning the graph
  to `.scratch/<slug>/workflow.toml`. The repository's `.flow/` files are never
  written. With the control at the flow max the pin is the graph as declared; a
  tier that can no longer be applied pins the fresh flow as declared rather than
  failing the run. The choice is not persisted and cannot be changed after
  Create.

### Create

- **Create is enabled when (the request is non-empty OR at least one source is
  selected) AND a resolved flow can be pinned**: the selected flow is usable,
  enabled gates carry no `REPLACE:` placeholder, and with multiple named flows
  a flow is picked. It is disabled/annotated when the request/source condition
  is false, no repository is chosen, or no flow resolves — no flows, an
  unreadable or broken flow set, or multiple named flows with no picked flow
  all keep Create off.
- With a request, the existing rules stay: first non-empty line (after heading
  normalization) is the title, cut at 72 characters; slug from that title,
  unique with `-2`, `-3`, … in the checkout. With no request, the title comes
  from the first source's title (document H1/title or file name, cut to 72,
  fallback "Run"); the slug derives from it with the same uniqueness rule. A
  source-only `spec.md` still has a real `# <title>` and a brief that names the
  selected sources; it must not be an empty spec.
- Every selected source is copied into `.scratch/<slug>/attachments/` under a
  unique name (repository documents included) and listed under `## Attachments`
  exactly as local files are today: an image is embedded as
  `![](attachments/<name>)` and any other file is a Markdown link to its copied
  path with its mime. No source is kept only as a path or only in memory.
  Existing byte cap, mime sniffing by extension, folder preview and "first
  line names the run" copy stay accurate for both modes.
- The write is atomic: on any failure the partially created issue folder is
  removed and the form keeps its content with an inline error saying what
  failed. The existing folder-name uniqueness and path-confinement checks
  remain. After success, the next scan shows the run in Triage and the window
  opens it with Start run reachable; do not insert a fake run into the board.
- Create must not write outside the selected repository's `.scratch/<slug>/`,
  create a database/state file, or call any network.

## Tech Stack

Rust, GPUI/`gpui-kit`, `warpui-kit-core` fields/controls, optional
`warpui-kit-picker`, `warpui-kit-markdown` for document previews and the
existing image decode helper. The pure create/source code moves to
`src/run_create.rs` and the pure effort resolver lives in `src/run_effort.rs` so
both are unit-testable without GPUI.

## Commands

- Build: `cargo build --locked`
- Unit tests: `cargo test --locked -p warp-flow run_create::` and the
  `new_run` tests
- Probe: `cargo test --locked -p warp-flow --test new_run_probe`
- Both suites: `cargo test --locked -p warp-flow` and
  `cargo test --locked -p warp-flow-core`
- Lint: `cargo clippy --locked --all-targets -- -D warnings`
- Format: `cargo fmt --all --check`

## Project Structure

```
src/run_create.rs         new pure module: Source model, repository-document
                          discovery, title/slug/spec/attachments, atomic create
src/run_effort.rs         pure Run Setting resolver: merged ladders, tier
                          shift, Breakdown rows, shifted graph
src/ui/new_run.rs         page state/render, pickers, source tabs and previews
src/ui/window.rs          page route/history/open-created-run wiring
tests/new_run_probe.rs    rewritten page/source probes + pure unit coverage
Cargo.toml / Cargo.lock   warpui-kit-picker if used by the pickers (foundation)
```

The existing `new_run.rs` tests for slug/title/spec/attachments move or are
replaced by equivalent `run_create.rs` tests; none of their invariants may be
lost.

## Code Style

```rust
// The pure layer decides readiness and the protocol; the view only calls it.
pub fn ready(request: &str, sources: &[Source]) -> bool {
    !request.trim().is_empty() || !sources.is_empty()
}

pub fn title_for_request_or_sources(request: &str, sources: &[Source]) -> String {
    if request.trim().is_empty() {
        sources.first().map_or_else(|| "Run".to_owned(), Source::title)
    } else {
        title_for(request)
    }
}
```

- Existing file/slug helpers stay in one pure module; no duplicate slug logic
  in the UI.
- Use kit fields/buttons/tabs and theme tokens; source rows are composites of
  kit primitives (as allowed by the control policy).
- Keep the user's bytes unchanged; source identity is explicit and tested.

## Testing Strategy

- Pure unit tests: repository-doc discovery/order/title; source-only title/slug
  and `spec.md`; source copies and `## Attachments`; duplicate basenames;
  duplicate source identity; empty request + no source refusal; failed write
  cleanup; folder confinement; request-based existing cases; Run Setting shift
  up/down, clamps, gaps, unset efforts, missing models, unmergeable ladders and
  zero shift.
- Page probe: New run replaces only the detail pane and keeps the Runs list;
  Back/Cancel/Esc precedence and history restore; repo default/picker; file picker
  and document picker; previews for markdown, PNG, log and unknown; tab
  selection/removal/empty state; Create disabled/enabled rules; Ctrl-Enter;
  source-only create writes real files and next scan opens the Triage run;
  inline error leaves the form intact; Run Setting chips, Breakdown, disabled
  states, reset on flow/repository change and the shifted pin.
- Existing drag/drop/paste/new-run tests remain adapted; both suites and
  clippy/fmt pass.

## Boundaries

- Always: use real configured repositories and real files under `docs/` plus
  `README.md`; copy every selected source into `attachments/`; keep the issue
  folder markdown protocol; atomic writes and cleanup on failure; push history
  for the page and restore on Back/Cancel.
- Ask first: adding a source kind beyond local files/repository Markdown (for
  example Jira or URLs); changing the per-file size cap, mime rules or the
  `spec.md` heading/attachment contract; persisting drafts.
- Never: ship a Jira button/client or fixture tickets/documents; write a
  source-only spec with no content; keep a source only in memory; start a run
  from Create; create a folder for an invalid form; scan outside the chosen
  repository.

## Success Criteria

1. New run is a page with the Runs list visible; Back/Cancel/Esc follow the
   approved precedence and restore the prior view.
2. Local files and real repository Markdown documents can be picked, previewed
   honestly, selected/removed and deduplicated.
3. Prompt-only, source-only and both modes create a valid unique issue folder
   with every source copied to `attachments/` and named in `spec.md`.
4. Create errors are inline and leave no partial folder; after success the real
   scan lands the run in Triage and opens it.
5. Existing slug/title/spec/attachment invariants are preserved in tests; both
   suites, clippy and fmt pass.
6. Run Setting shows the flow max, shifts every explicit harness effort by the
   same tier delta, previews the rows in the Breakdown, and pins the shifted
   graph while `.flow/` stays unchanged.

## Out of Scope (Deferred)

- Jira tickets, URLs or any network source; Jira "Open in Jira".
- Source-only runs from external systems; draft persistence across restart.
- Reordering sources, editing source content in the preview, or a repository
  document index beyond `docs/**/*.md` + `README.md`.
- Starting a run from the New run page; modal/dialog form.
- Per-step overrides from Run Setting, remembering the chosen effort, and
  editing the run's effort after Create.

## Open Questions

None. Source-only creation, repository-document copying and the no-Jira boundary
were confirmed by the user.
