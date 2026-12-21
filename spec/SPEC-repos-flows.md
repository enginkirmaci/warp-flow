# Spec: Repositories flow surface — Benim integration — V1

Status: implemented  
Depends on: `repos-add`, `repo-facts`, `flow-compose`, `flow-views`  
Umbrella: [`../SPEC-repositories.md`](../SPEC-repositories.md) · Map:
[`capability-map-repositories.md`](capability-map-repositories.md)

## Objective

Make the Benim Repositories surface the real default: the Repositories list
stays on the left; selecting a repository shows its facts strip, its **flow
cards**, and the inline New flow/draft composer; a card opens Flow detail; Add
repository is reachable from the list `+` and the empty state. This module owns
the integration, routes/history and the shared shell files the other Repos
modules plug into.

Success: a person can go from an empty app to a repository with several flows
through the real pages; navigation/Back restores the right repository, flow and
screen; scans refresh cards without resetting an in-progress composer or
selection; existing Runs/Template hand-offs keep working.

## Current behavior

- `Section::Repos.screen()` is `Screen::Workflow`; `render_repo_detail` shows a
  head (name, path, Open in Station) and always renders the single editable
  workflow editor. Selecting a repository on the Runs board opens this editor.
- Repos list rows/header count gates from the one template; `repos.rs` has the
  add popover. `refresh_screens` re-syncs the editor on each scan; `ViewSnapshot`
  carries no flow or Add-page identity.
- Empty Repos shows only the `--repo` empty state; module routing has one screen
  for Repos. Existing probes assert `Screen::Workflow` at the Repos route.
- Add, flow cards, inline compose and Flow detail do not exist; the old editor
  path is the only repository view.

## New behavior

### Repositories list and empty state

- The left list stays the repository list: All Repos, Favorites, Repositories,
  existing star/age/forget/Open in Station/selection and search behavior.
- List header summary and row facts use the flow counts from `flow-store`
  (`N repositories · M flows`; row `path · N flow(s)`), not the singular legacy
  gate count. Per-flow steps/gates are shown on flow cards/detail. Existing run
  counts/summary remain on All Repos.
- The header `+` opens the Add repository page (`repos-add`); with zero
  repositories the detail-pane empty state shows an **Add repository** action
  alongside the existing `--repo` hint. The list pane is still present.
- Selecting a repository (from the list, board, or after Add) shows its
  repository flow view.

### Repository flow view (Benim)

- Detail head: repository name and path (and existing Open in Station action),
  followed by the **repository facts strip** from `repo-facts`: branch, working
  tree, sync, remote/owner, language/build, last commit, `Open in Station`/link
  affordances. When the repository has no flows the strip expands to show its
  README; with flows it stays compact with a README excerpt. Facts loading/error
  states are honest; the flow list never waits on facts to render.
- Flow cards below the strip, one per `flow-store` flow: name/id, step and gate
  counts, a compact step chain derived from its graph, source file when useful,
  and an honest problem state for a broken/unreadable flow. Cards are buttons/
  keyboard reachable with a `flow-…` selector and accessible name; clicking one
  opens Flow detail for that flow. No edit/save controls live on a card.
- Head action **New flow** (when the composer is closed) opens the inline
  composer; with zero flows the repository view starts with the composer
  expanded. The composer (`flow-compose`) is placed above the cards; Add closes
  it and refreshes cards, Discard/Cancel/leave follow the compose spec. The flow
  cards stay visible while composing/generating.
- If the repository has zero flows and its facts are still loading, the
  composer is usable; its absence/presence never depends on network/facts.
- Scan refreshes update facts, cards and problems without resetting the
  composer draft, prompt, example choice, selected card or Flow detail node
  selection when they still exist. Newly added flows appear without waiting for
  an arbitrary long poll; a store/scan trigger after Add is acceptable as long
  as the result is visible immediately in the UX (probe covers it).
- Flow detail is reached from a card (read-only, `flow-views`); **Open in
  workflow editor** opens the flow-scoped editor for that flow and Back returns
  to the appropriate repository/flow state. A flow that disappears while open
  transitions to the honest detail/editor error or back to the list, never a
  crash or a stale graph.

### Routing, history and search

- Repos' default is the repository flow view, not the editor.
  `Screen::Workflow` remains the editor for a flow/Template hand-off; Flow
  detail has its own route/screen state. Exact screen/overlay variants and
  state storage are chosen in Plan and owned by this integration module.
- `ViewSnapshot`/history records the selected repository, the flow identity for
  Flow detail/editor, and the Add-page overlay so Back/Alt← restores the prior
  view, scroll/selection where the existing model supports it. Opening Repos
  lands on the flow view (or Add page when invoked); it no longer jumps straight
  into the editor.
- Board/run navigation to a repository opens the flow view. The Run rail's
  **Template** action still opens the editor and Back restores the run: the
  editor opens the repository flow matching the run's workflow name when one
  exists, otherwise the repository default (existing legacy case unchanged).
  Run pins are never edited from this hand-off.
- Titlebar search continues to filter the repository list. While the Add
  repository page or the inline composer owns text focus, Ctrl-K must not steal
  it (guard matching New run); search never filters flow cards and has no
  fabricated flow-search behavior. Search focus/typing tests are updated for
  the new routes.

## Tech Stack

Rust GPUI; existing kit shell/list/detail/card primitives and theme tokens;
`flow-store`, `repo-facts`, `flow-compose`, `flow-views`, `repos-add`
contracts; existing scan/store/history. No new dependency.

## Commands

- `cargo test --locked -p warp-flow`
- `cargo test --locked -p warp-flow-core`
- Focused: new `repos_flows_probe` (whole-app or screen-level) and updated
  `screens_probe`, `repo_refresh_probe`, `workflow_probe`,
  `run_workspace_probe`, `search_probe`, `board_probe` as needed.
- Both clippy and fmt passes.

## Project Structure

```
src/ui/repo_flows.rs        new repository flow view: head/strip/cards/New flow
src/ui/repos.rs             list header/row metadata and Add entry
src/ui/window.rs            Repos routes, view state, history capture/restore,
                            refresh, Template/flow detail/editor hand-offs,
                            search-focus guard
src/ui/detail.rs            repository detail head/frame integration
src/ui/screens/mod.rs       screen variants/payloads/handlers
src/ui/mod.rs               module exports
src/ui/repos_add.rs         Add page route (repos-add owner)
src/ui/flow_compose.rs      inline composer placement (flow-compose owner)
src/ui/flow_detail.rs       detail/editor hand-off (flow-views owner)
tests/repos_flows_probe.rs  end-to-end Benim routes and refresh behavior
```

`repos-flows` owns the integration files and the repository flow view. It does
not reimplement facts probing, flow creation, the composer, the read-only detail
or the flow editor; it composes their contracts and owns the single-writer
routing/history changes. One integration owner per landing wave; module agents
add their files and module-owned changes, not shared router edits.

## Code Style

- The flow view renders from the store snapshot and module state; it never
  reads `.flow`, git or README in render. Transient composer/draft state lives
  in the flow view/compose state, not the store.
- Use existing page head/detail card/list primitives and theme tokens; keep
  selector prefixes distinct (`flow-repo-flows-*`, `flow-repo-card-*`,
  `flow-flowdetail-*`, `flow-workflow-*`, `flow-add-repo-*`).
- Preserve existing history semantics: push once per navigation, capture
  exactly the state the user expects Back to restore; do not silently drop a
  repository/flow selection.
- Keep refresh idempotent and selection-preserving; no re-render loops from
  facts or scan ticks.

## Testing Strategy

- Whole-app/screen probe: zero-repo empty state adds via the Add page; add
  lands on the repo flow view with the composer open; facts strip and cards
  render real seeded flows; New flow opens above the cards; adding a flow makes
  its card appear; card opens Flow detail; editor hand-off edits the named flow
  and Back restores; Repos default is not the editor; board repo navigation and
  Run rail Template still work; Back/Alt← restores repo/flow/screen; switching
  repositories resets/retains state as specified; a removed flow while open
  degrades honestly.
- Scan/refresh probe: a named-flow file change updates cards; composer prompt/
  draft/example/step selection survive an unrelated refresh; new flow appears
  promptly after Add.
- Search/list probe: repository list still filters; Ctrl-K does not steal Add
  page/composer focus; no flow search is fabricated.
- Update existing `screens_probe`, `repo_refresh_probe`, `board_probe`,
  `run_workspace_probe` (Template), `history_probe`/`status_probe`,
  `list_layout_probe` and `search_probe` expectations that assert the old
  Repos→Workflow route, replacing invariants deliberately. Both suites, clippy
  and fmt pass.

## Boundaries

- **Always:** keep the repository list's existing behavior; use `flow-store`
  flow counts and cards; keep the composer/draft transient state across scans;
  push/capture history for Add, Flow detail, editor and repo selection; keep
  Run pins untouched; preserve run Template/Back behavior; use distinct
  selectors and accessible names.
- **Ask first:** changing Repos list semantics beyond flow counts, adding a
  search over flows, changing existing Run/Board navigation contract beyond the
  Repos default route, or changing history snapshot structure for unrelated
  sections.
- **Never:** open the editor directly as the Repos default; read `.flow`/git/
  README in render; reset a draft/prompt/selection on a scan tick; let Add or
  compose write from the flow view itself; fabricate flow cards, counts,
  compat states or facts; break existing run Template/Back or Board repo
  navigation.

## Success Criteria

1. Repos shows the Benim flow view by default (not the editor); the list `+`
   and empty state reach the Add page; adding lands on the new repository's
   flow view with the composer open.
2. Flow cards render real flows and counts, open Flow detail, and update after
   Add/scan; the facts strip shows real repository facts and README rules;
   broken flows are honest; composer/draft and selection survive unrelated
   refreshes.
3. Routing/history works for Add, flow view, Flow detail and flow-scoped editor;
   board navigation opens the flow view; Run rail Template still opens and
   returns correctly; Ctrl-K focus, list search and empty states behave.
4. Existing single-flow/run behavior is preserved; both suites, clippy and fmt
   pass.

## Out of Scope (Deferred)

- Flow search/filter, flow deletion/rename/reorder, drag-and-drop cards, and a
  second Repos list for flows.
- Redesigning Runs/board/Settings/About beyond routing needed for the
  repository flow view and Template hand-off.
- Changing scan cadence or the board door payload unless a flow-summary field
  is explicitly approved by the store spec.
