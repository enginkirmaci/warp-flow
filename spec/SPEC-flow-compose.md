# Spec: Flow compose — inline New flow, example picker and draft — V1

Status: implemented  
Depends on: `flow-store`, `agent-author`, `flow-views`  
Umbrella: [`../SPEC-repositories.md`](../SPEC-repositories.md) · Map:
[`capability-map-repositories.md`](capability-map-repositories.md)

## Objective

Give the repository flow view Raf's inline **New flow** and **draft**
experience: a composer card above the flow cards where a person describes a
flow, optionally chooses an existing workflow from any repository as its
example (identified by repo + flow, previewable), has Warp Agent draft it, sees
the validated draft, then adds or discards it. There is no skill/template picker
and no built-in example entry.

Success: the target repository is untouched until Add flow; the added flow is
written by the engine exactly once; a selected example is visibly named and
previewed; errors leave the draft/prompt recoverable; and the composer never
shows a fake agent response or fixture flow.

## Current behavior

- Repos opens the single workflow editor; there is no inline New flow composer,
  example picker, Agent draft or flow-create path.
- The OpenDesign prototypes showed the desired Benim interaction with fixture
  data; the real app has `flow-store` (multi-flow) and `agent-author` (draft)
  only after the earlier modules land.
- The existing workflow editor's New-menu template is a different concept and
  stays the editor's default graph; it is not the example picker.

## New behavior

### Placement and states

- The composer is a card **above the flow cards** in the repository view. When
  the repository has no flows, it starts expanded for the first flow; when it
  has flows, the view's **New flow** action opens it. (Flow cards and shell are
  owned by `repos-flows`; the composer renders its card/state.)
- States: `idle/composing` → `generating` → `draft ready` (or `error`); `adding`
  → `added` (composer closes) / failure (draft kept). Cancel/Discard and
  repository-leave behavior are explicit below.
- Card shape follows the Benim design: a small muted **New flow** label, then
  the prompt field, the cost sentence, the optional suggestion chip, the
  **Example workflow** picker and the action row (**Generate with Warp Agent** +
  quiet **Cancel**); there is no visible prompt label and no top-right Cancel.
  The prompt placeholder is "What should this flow do?". The field is focused on
  open.
- The prompt starts **empty** and the field is the only place a description
  lives. Nothing pre-fills it: no fixture text, no fixture suggestion as a
  value. **Generate with Warp Agent** requires a non-empty description, so an
  empty field leaves the primary disabled; selecting an example alone never
  generates. The prompt asks for the flow's name naturally; Warp Agent proposes
  the draft name, which Flow validates as a flow id.
- The cost sentence sits under the prompt as one muted (`text_muted`) line,
  part of the card's own copy: "Asks Warp Agent for a draft in a temporary copy
  of this repository. Nothing is written to .flow/ until you press Add flow."
  It names both ends of the action — the external Warp Agent session in an
  isolated temporary draft checkout, and the write that only **Add flow**
  performs — so the person can tell the request from the commit. It is present
  in every composing state and never changes with the host, the selection or
  the error.
- The design suggestion is an optional chip, never field text. When the view
  opens the composer, a repository with no flows offers `Create an implement
  flow for <repo>.`; a repository with flows offers `Add a docs flow based on
  <flow>, with no build gates.` using the default valid flow. The sentence
  comes from the repo/flow names (not an Agent response). One click inserts it
  into the empty field as an ordinary editable edit — caret after its last
  character, focus in the field, **Generate** armed — and the chip goes; the
  quiet dismiss control drops the offer without touching the field.
- While generating: show progress and a working Cancel; disable Generate/New
  flow/Add. The draft card appears only after `agent-author` returns a parsed,
  validated artifact; an invalid/broken artifact is an error, never an Add
  button.

### Example workflow picker

- Optional inline picker labelled **Example workflow** above a full-width
  trigger showing `Choose an existing workflow…` or `repo / flow` with a flow
  glyph and chevron. Its menu expands inline under the trigger (not a floating
  popover), lists valid workflows from **all configured repositories** from the
  store, grouped by repository (the current repository first, then others), each
  row showing a radio/check, flow glyph, flow name and steps/gates meta, plus a
  **View** link and a **None** choice. None's row and group headings follow the
  design; the list scrolls at a bounded height.
- Clicking a flow row (or Enter/Space on the keyboard-active row) selects that
  example directly, closes the menu, emits `ExampleChanged` and returns focus to
  the prompt; it does **not** open the preview. The separate **View** link opens
  the preview. **None** clears the selection.
- **View** opens a preview using `flow-views`' read-only graph/inspector/legend
  with the header `repo / flow`, an icon-only Close X, and a footer with the
  quiet hint (`Example workflow`, or a transient based-on label when supplied),
  **Close**, and **Use as example** (or **Selected** when that example is already
  chosen). The dialog is about 920 px wide with a bounded body height. Node
  selection works in preview; preview never edits or adds. Escape and backdrop
  click close it.
- Selecting an example sets the transient label shown on the draft card as
  **Based on repo / flow**. `None` clears it. The picker never shows the
  built-in `warp-flow-example-flow` entry, any skill name, or a template
  category; the built-in skill is only the Agent's hidden fallback when no
  example is selected.
- Only flows with a valid graph are selectable as examples. Broken flows are
  omitted from the example list (they remain honestly reported on their own
  repository/card) and the picker shows an empty-list hint if none exist.
- Choosing an example passes that flow's source repo/flow label and TOML to
  `agent-author`; no `based_on` field is written to the flow file. The example
  picker/preview is view-only; it does not replace the flow cards.

### Generate, draft and Add

- **Generate with Warp Agent** calls `agent-author` with the repository root,
  description, optional example and catalog-derived defaults. The UI never
  starts a host or door itself; it asks the authoring host and renders progress.
  If the host is unavailable/old, show the named error and keep the form.
- Draft card (design shape): derived only from the validated `Workflow` — one
  head row with a flow glyph and flow name, an optional **Based on repo / flow**
  pill, and right-aligned steps/gates counts; then the kind-coloured chip chain
  from the shared flow-chain helper. The visible `Id:` line is gone; the id may
  remain in the accessible name. It offers **Add flow** and **Discard**. No skill
  picker or example-flow entry appears.
- **Add flow** calls `flow-store`'s create-if-absent operation with the
  validated graph, repository and proposed flow id/name. It writes the legacy
  slot only when the repo has no flows, otherwise a new `.flow/<id>.toml`, at
  creation revision 1. On success the composer closes/clears its transient
  state, the flow list refreshes and the new card is visible. On a collision,
  invalid id, changed disk or write error the draft and prompt stay, the error
  is shown, and nothing partially written is left behind.
- **Discard** drops the draft and returns to composing with the prompt and
  selected example retained for editing. **Cancel** while composing/generating
  closes the composer; cancelling generation also cancels the authoring session
  and prevents a late result from appearing. Leaving the repository/route while
  a draft is generating cancels it (interrupt/cleanup); an unsaved finished
  draft is dropped when the repository is left. No target write happens on any
  non-Add path.
- While the composer is open, the repository flow cards remain visible below;
  a refresh must not reset the prompt/example/draft unless the repo is left.
  One draft at a time; a second Generate is refused until the first finishes or
  is cancelled.

### Errors and recovery

- Named errors for door unavailable/old host, no harness/model, skill missing
  in draft, invalid TOML/graph, no enabled step, invalid/duplicate name,
  timeout/cancel, write failure. Errors are inline near the form/card; the
  prompt/example/draft are retained where recovery is possible.
- A failed **Generate** (a refused start, a failed/cancelled draft, an
  artifact that cannot be added) swaps the primary's label to **Generate
  again** and closes the band with what survived: "Your draft is still here;
  try again." The retry keeps the typed description and the example. Typing in
  an empty-prompt refusal clears it and the primary reads **Generate with Warp
  Agent** again. An **Add flow** failure keeps the draft and its own
  `Add flow failed: <reason>` sentence; the primary there is the draft card's,
  not the composer's.
- No transcript text is displayed as a flow; only the validated structured
  artifact is shown.

## Tech Stack

Rust GPUI; kit fields/buttons/small popovers; `flow-store`, `agent-author`
host call, `flow-views` read-only preview; `flow-store` create for Add. No new
dependency, no network/model call from the UI, no client-side door calls.

## Commands

- `cargo test --locked -p warp-flow`
- `cargo test --locked -p warp-flow-core`
- Focused: a new `flow_compose_probe`, plus `flow_author_probe`/`flow_store`
  tests for the backend.
- Both clippy and fmt passes.

## Project Structure

```
src/ui/flow_compose.rs      new: composer/draft state, example picker, preview
                            invocation, prompt/error rendering
src/ui/repo_flows.rs        placement/New flow trigger (repos-flows)
src/ui/flow_detail.rs       shared read-only preview component (flow-views)
src/store/...               flow lists/examples from snapshot (flow-store)
tests/flow_compose_probe.rs UI flow with a fake authoring host
```

`flow-compose` owns the inline composer, picker, preview invocation and draft
card; it calls `agent-author`, `flow-store` and `flow-views` as modules. It does
not own repository shell routing, flow cards, the flow-scoped editor page, door
sessions or diagram internals.

## Code Style

- The composer is a state machine rendered from explicit `ComposeState`; it has
  no door/ensure calls and performs no filesystem reads in render.
- Reuse the kit popover/dropdown patterns with `.occlude()` and close-on-outside;
  example preview uses `flow-views`' read-only component with a `preview`
  selector prefix. No duplicated graph/inspector code.
- All values in the draft card derive from the validated `Workflow` and flow
  store; labels state transient "Based on" only from state, never from a file.

## Testing Strategy

- Probe with a fake authoring host (no live Agent/model): open composer on empty
  and non-empty repos; prompt required; picker groups all repos, current first,
  names `repo / flow`, omits built-in example and broken flows; View preview
  opens, nodes select, Use as example sets label/None clears; Generate shows
  progress/cancel and only a validated draft; invalid artifact error offers no
  Add; Add writes a real flow via flow-store (legacy slot first, named second,
  revision 1) and closes/refreshes; collision/disk error keeps draft; Discard
  retains prompt/example; Cancel/leave cancels and cleans up; target hash
  unchanged on all non-Add paths; no skill/template/debug entries; one draft at
  a time.
- Existing editor and flow-view probes still pass; update any probe that used
  the prototype's fixture example values. Both suites, clippy and fmt pass.

## Boundaries

- **Always:** require a prompt; preview/validate a real agent artifact; pass the
  selected example repo/flow and content to authoring; write only through
  `flow-store` on explicit Add; keep target untouched until Add; retain
  recoverable input on errors; use distinct selectors/a11y names.
- **Ask first:** persisting `based_on`/drafts, adding a flow name field outside
  the Agent draft, allowing more than one concurrent draft, changing the
  example-picker dataset to include external/unscanned repos, or adding a model
  picker.
- **Never:** show a skill/template picker or the built-in
  `warp-flow-example-flow` option; parse/display transcript prose as a flow;
  call the door or `ensure_started` from the UI; write a flow before Add;
  overwrite an existing flow on name collision; use fixture flows/responses in
  shipped code; auto-run the Agent in a passive/catalog/render path.

## Success Criteria

1. The repository view's inline New flow/draft composer matches the Benim
   interaction; prompt is required; states progress/draft/error are honest and
   cancellable; leaving/cancel cleans up and never writes.
2. The example picker lists valid flows across repositories as `repo / flow`,
   previews via the shared read-only flow body, supports `Use as example`/None, shows
   transient Based on, and never shows a skill/template or built-in example.
3. Add flow creates a real flow at the right `.flow` path/revision through
   `flow-store`, closes the composer and refreshes cards; collisions/errors keep
   the draft; Discard/Cancel behave as specified.
4. No live Agent in tests; target working tree/`.flow` unchanged before Add;
   both test suites, clippy and fmt pass.

## Out of Scope (Deferred)

- Editing drafts inline, saving drafts across restart, multiple simultaneous
  drafts, a flow-name field, flow templates/skills pickers, or cloning an
  example without the Agent.
- Repository flow cards/shell, flow-scoped editor, authoring
  session/host internals, and run selection.
