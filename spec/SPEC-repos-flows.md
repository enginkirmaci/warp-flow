# Spec: Repositories flow surface — Benim integration — V1

Status: implemented  
Depends on: `repos-add`, `repo-facts`, `flow-compose`, `flow-views`  
Umbrella: [`../SPEC-repositories.md`](../SPEC-repositories.md) · Map:
[`capability-map-repositories.md`](capability-map-repositories.md)

## Objective

Make the Benim Repositories surface the real default: the Repositories list
stays on the left; selecting a repository shows its facts strip, its **flow
cards**, and the inline New flow/draft composer; a card opens the flow-scoped editor; Add
repository is reachable from the list `+` and the empty state. This module owns
the integration, routes/history and the shared shell files the other Repos
modules plug into.

Success: a person can go from an empty app to a repository with several flows
through the real pages; navigation/Back restores the right repository, flow and
screen; scans refresh cards without resetting an in-progress composer or
selection; existing Runs/Open flow hand-offs keep working.

## Current behavior

- `Section::Repos.screen()` is `Screen::Workflow`; `render_repo_detail` shows a
  head (name, path, Open in Station) and always renders the single editable
  flow editor. Selecting a repository on the Runs board opens this editor.
- Repos list rows/header count gates from the one template; `repos.rs` has the
  add popover. `refresh_screens` re-syncs the editor on each scan; `ViewSnapshot`
  carries no flow or Add-page identity.
- Empty Repos shows only the `--repo` empty state; module routing has one screen
  for Repos. Existing probes assert `Screen::Workflow` at the Repos route.
- Add, flow cards, inline compose and the flow-scoped editor route do not exist
  in the old app; the old editor path is the only repository view.

## New behavior

### Repositories list and empty state

- The left list stays the repository list; it has **no All Repos row** and no
  triage summary line. The Runs list keeps its own All Repos scope row and
  summary unchanged. Search narrows the repository rows by name or path; chip
  counts stay unfiltered totals.
- The header is compact and focused: title `Repositories` with Add and Refresh
  icons on one row, then Warp Station's segmented scope control — `All`,
  `Repos with work`, `Favorites` and `Archive` in one trough with live counts,
  all four segments always drawn (a zero count included, so the control keeps
  its shape). It is single-select; pressing the active `Favorites` or `Archive`
  segment leaves it for `All`. A compact icon trigger at the end of that row
  opens the sort menu with `Attention first`, `Updated` and `Name`; there is no
  visible `Sort:` label row and no Tag control.
- Attention means a waiting/blocked run or a dirty working tree. Archived
  repositories are still scanned but leave All, attention and the chip/row
  totals, and appear only under the Archive chip. Archive is a persisted, reversible marker
  in settings, distinct from Remove from repositories. It is global: the same
  marker also hides the repository from the Runs scope list and removes its runs
  from the All Repos board and run counts; both lists share the filter/sort
  state and the row menu. The Runs sidebar spec is
  [`SPEC-runs-shell`](SPEC-runs-shell.md).
- A row keeps its star, name and newest age; its second line is warp-flow's
  actionable signal line — waiting/blocked counts, the flow count, and
  `uncommitted` only when the tree is dirty. A clean tree draws nothing: there
  is no repeated `clean` word or green check. Branch, changes, ahead/behind and
  issue counts are not shown; those are not scanned here. Favorites stay above
  the rest; the `Favorites` and `Repositories` band headers appear only when
  both groups are present, and a single-band list draws its rows directly under
  the chips. No folder grouping.
- Right-click or the Menu key opens the row context menu at the pointer:
  `Open in Station`, `Open flows`, `Copy folder path`, `Archive` / `Restore`
  and the two-step `Remove from repositories`. Every **Open in Station**
  affordance in this module — the repository page's Open in action, the
  flow-editor header action, the row-hover action and the row menu's Open in
  Station — carries that one name and deep-links the repository through
  warp-station's `open_repo` door command (or a cold launch with `--repo`); it
  never adds an unknown path silently.
  Warp-station resolves path aliases (for example a symlinked parent folder)
  before selecting, so the running window opens the matching repository even
  when the two apps spell the path differently. The existing row-hover
  Open in Station / Forget affordances stay.
- The list is focusable: Up/Down/Home/End/PageUp/PageDown move a cursor over
  the visible repository rows (starting at the first when there is no cursor),
  Enter opens the repository's flows, and the Menu key opens that row's
  context menu. Escape closes the menu or sort menu.
- Icons use `warpui-kit-platform`'s shared set; the archive, branch, external,
  hash and worktree glyphs live there. Per-flow steps/gates are shown on flow
  cards/detail. Existing run counts/summary remain on All Repos.
- The header `+` opens the Add repository page (`repos-add`); with zero
  repositories the detail-pane empty state shows an **Add repository** action
  alongside the existing `--repo` hint. The list pane is still present.
- Selecting a repository (from the list, board, or after Add) shows its
  repository flow view.

### Repository flow view (Benim)

- Detail head (self-rendered by the repository flow view; the old repository
  head is kept only for the flow-scoped editor): a plain **Back to runs**
  link, the repository name as page title, a meta line with a flow glyph and
  `N flows`, and the primary **New flow** action at the right while the composer
  is closed. **Back to runs** lands on the Runs board with All Repos
  scope; title-bar Back restores the repository flow view.
- Below the head, the compact **repository strip** from `repo-facts` (not a
  titled "Repository facts" card): row one has the folder glyph and path, branch,
  working-tree and meaningful sync pills, and **Open in Station** at the right;
  row two has owner/repo, language/build and the short commit hash with
  subject/age. The repository flow view does **not** paint the README at all:
  not as an excerpt, not as raw Markdown and not as an expanded row, with or
  without flows. The README remains a real `repo-facts` reading consumed by the
  Add repository page. The main content below the strip scrolls vertically, so
  the New flow composer and flow cards stay reachable. Facts
  loading/error/idle/non-git states stay honest and compact; the flow list
  never waits on facts.
- Flow cards below the strip, one per `flow-store` flow, in the Benim shape: a
  head row with flow glyph and name, right-aligned `N steps · M gates` (or
  `no gates`) and a chevron; then the kind-coloured chip chain with one chip per
  step using the shared flow-chain helper. The source file is only part of the
  accessible name, never a visible label. Broken/unreadable flows keep an honest
  problem state. There is no separate "Flows" heading. Cards are buttons/
  keyboard reachable with a `flow-…` selector and accessible name; clicking one
  opens the flow-scoped editor for that flow. No edit/save controls live on a card.
- Head action **New flow** (when the composer is closed) opens the inline
  composer; with zero flows the repository view starts with the composer
  expanded and a quiet **No flows yet.** line under it while the composer is
  closed. The composer (`flow-compose`) is placed above the cards directly under
  the strip; it starts with the design's suggested prompt (see the compose
  spec), Add closes it and refreshes cards, Discard/Cancel/leave follow the
  compose spec. The flow cards stay visible while composing/generating.
- If the repository has zero flows and its facts are still loading, the
  composer is usable; its absence/presence never depends on network/facts.
- Scan refreshes update facts, cards and problems without resetting the
  composer draft, prompt, example choice, selected card or editor selection
  when they still exist. Newly added flows appear without waiting for
  an arbitrary long poll; a store/scan trigger after Add is acceptable as long
  as the result is visible immediately in the UX (probe covers it).
- A card opens the **flow-scoped flow editor** directly for that exact
  flow; the separate read-only Flow detail page was removed in the
  simplification pass. The editor draws a **Back to <repo>** head with the
  flow name and repository/steps/gates meta, a **Flow diagram** heading above
  its graph, and the existing editor inspector. **Back to <repo>** consumes the
  entry pushed when the editor opened (or opens the flow view as a new stop
  when the editor came from the Run rail's Open flow); title-bar Back restores
  the prior view. A flow that disappears while open transitions to the editor's
  honest unreadable state or back to the list, never a crash or a stale graph.
  The read-only graph/inspector body from `flow-views` remains the example
  preview in `flow-compose`.

### Repository landing: Needs you → Open in → Status → Flows

Decision D3 (`SPEC-ui-language` S3) makes the repository page a landing. Above
the flow cards, in this order:

1. **Needs you** (`flow-repo-needs-you`) — one row per run in **Waiting or
   Blocked** (`title · step · age`; the same `Column::is_attention` predicate
   the Repos list row and the board lane read), each a button whose accessible
   name is `Open <title>, <step>, <age>` and which opens that run. One extra
   informational row (`uncommitted changes`, not a button) appears when the
   working tree is dirty. When nothing needs a person the card says so in the
   same sentence shape: `Nothing needs you · N flows · clean` (the flow count
   through the one plural rule). The list row's `1 waiting · 1 blocked` is
   therefore answered by the page it opens.
2. **Open in** (`flow-repo-open-in`) — **Open in Station** and the folder path
   with the existing `Copy folder path` verb (the same one the row menu
   offers); no new capability is invented.
3. **Status** (`flow-repo-status`) — the repository facts strip, moved from
   the page's first element to a reference card below the two action cards.
   Its loading/ready/error/non-git states and `flow-repo-flows-facts` selectors
   are unchanged; the **Open in Station** action lives once, in the Open in
   card, never in the strip.
4. **Flows** — the existing composer and flow cards, unchanged: a zero-flow
   repository still auto-opens the composer with the quiet empty sentence.

Opening a run from a Needs you row lands on that run's Run tab; the history
gets one push for the repository page, so title-bar Back returns to the
repository landing.

### Routing, history and search

- Repos' default is the repository flow view, not the editor.
  `Screen::Workflow` remains the editor for a flow/Open flow hand-off; the
  removed Flow detail page has no route/screen state of its own. Exact screen/overlay variants and
  state storage are chosen in Plan and owned by this integration module.
- `ViewSnapshot`/history records the selected repository, the flow identity for
  flow-scoped editor, and the Add-page overlay so Back/Alt← restores the prior
  view, scroll/selection where the existing model supports it. Opening Repos
  lands on the flow view (or Add page when invoked); it no longer jumps straight
  into the editor. From the repository flow view, **Back to runs**
  opens the Runs board All Repos with one history push; the Repos list has no
  All Repos row. The Add page's **Back to repositories** breadcrumb does the
  same without a second push, while Cancel/Escape restore the page's prior
  view.
- Board/run navigation to a repository opens the flow view. The Run rail's
  **Open flow** action still opens the editor and Back restores the run: the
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
                            refresh, Open flow/editor hand-offs,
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
  reads `.flow`, git or README in render and never paints a README row.
  Transient composer/draft state lives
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
  its card appear; a card opens the editor and edits the named flow
  and Back restores; Repos default is not the editor; board repo navigation and
  Run rail Open flow still work; Back/Alt← restores repo/flow/screen; switching
  repositories resets/retains state as specified; a removed flow while open
  degrades honestly.
- Scan/refresh probe: a named-flow file change updates cards; composer prompt/
  draft/example/step selection survive an unrelated refresh; new flow appears
  promptly after Add.
- Search/list probe: repository list still filters; Ctrl-K does not steal Add
  page/composer focus; no flow search is fabricated.
- Update existing `screens_probe`, `repo_refresh_probe`, `board_probe`,
  `run_workspace_probe` (Open flow), `history_probe`/`status_probe`,
  `list_layout_probe` and `search_probe` expectations that assert the old
  Repos→Workflow route, replacing invariants deliberately. Both suites, clippy
  and fmt pass.

## Boundaries

- **Always:** keep the repository list's existing behavior; use `flow-store`
  flow counts and cards; keep the composer/draft transient state across scans;
  push/capture history for Add, editor and repo selection; keep
  Run pins untouched; preserve run Open flow/Back behavior; use distinct
  selectors and accessible names.
- **Ask first:** changing Repos list semantics beyond flow counts, adding a
  search over flows, changing existing Run/Board navigation contract beyond the
  Repos default route, or changing history snapshot structure for unrelated
  sections.
- **Never:** open the editor directly as the Repos default; read `.flow`/git/
  README in render; reset a draft/prompt/selection on a scan tick; let Add or
  compose write from the flow view itself; fabricate flow cards, counts,
  compat states or facts; break existing run Open flow/Back or Board repo
  navigation.

## Success Criteria

1. Repos shows the Benim flow view by default (not the editor); the list `+`
   and empty state reach the Add page; adding lands on the new repository's
   flow view with the composer open.
2. Flow cards render real flows and counts, open the editor, and update after
   Add/scan; the facts strip shows real repository facts and never paints a
   README; broken flows are honest; composer/draft and selection survive
   unrelated refreshes.
3. Routing/history works for Add, flow view and flow-scoped editor;
   board navigation opens the flow view; Run rail Open flow still opens and
   returns correctly; Ctrl-K focus, list search and empty states behave.
4. Existing single-flow/run behavior is preserved; both suites, clippy and fmt
   pass.

## Out of Scope (Deferred)

- Flow search/filter, flow reorder, drag-and-drop cards, and a second Repos
  list for flows. Flow deletion/rename/duplicate/export/import were added
  later in the flow lifecycle.
- Redesigning Runs/board/Settings/About beyond routing needed for the
  repository flow view and Open flow hand-off.
- Changing scan cadence or the board door payload unless a flow-summary field
  is explicitly approved by the store spec.
