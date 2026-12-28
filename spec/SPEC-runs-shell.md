# Spec: Runs shell and board — V1

Status: implemented  
Depends on: `runs-foundation`  
Umbrella: [`../SPEC.md`](../SPEC.md) · Map: [`capability-map.md`](capability-map.md)

## Objective

Make the Runs section's landing surface match the Kapsam design and add the
title-bar shell it relies on: repository scope list, repository-row swimlane
board with seven lanes, global lane-status group/detail, Ctrl-K search and
Back/Alt← history. Repos, Settings and About keep their current pages; only the
shared title bar and navigation shell change.

Success: a person can scan every run across repositories, filter/search/scope
it, star repositories, open a run or repository, read the global lane counts,
and navigate back to the exact view they came from — all from real scan data.

## Current behavior

`src/ui/runs.rs` is a flat list of six state bands with run rows, a scope menu
and a filter menu. The repository list as a list lives in Repos. The title bar
(`src/ui/chrome.rs`) has brand links, activity, list toggle and window buttons;
it has no lane-status group, search or Back. Navigation is scalar state with no
history. The default list width is one persisted 432-like width; the list is
not auto-folded below 1180 px.

## New behavior

### Title-bar lane-status group and detail

- One compact control in the title bar carries exactly one label, on the
  attention entry: `N needs you` — Waiting on you + Blocked as one count — in
  the attention hue and semibold, leading the group. The word is the same
  attention concept the rail pip and the OS title use, so the bar and the
  popover cannot drift, and the entry replaces both attention lanes' icons
  rather than sitting beside them. Every other non-empty lane is an icon and
  count, in **flow order** Triage → Landed, with no individual backgrounds.
  Icons use the lane hues; Running spins respecting reduced motion;
  Waiting/Blocked/Landed use their attention/live/done hues. With no attention
  runs the worded entry is absent and the icon entries stay; below 1180 px the
  group compacts to that attention entry (or a quiet run total when attention
  is zero).
- The attention number is the one the rail pip and the OS title show: the runs
  of the active repositories in Waiting on you and Blocked, through the same
  predicate, drawn in the same attention hue. The pip counts no second
  population and never tints that number with the blocked lane's hue.
- Counts come from the active (non-archived) repositories and are global on
  every section, independent of scope, filter, query, focused section or open
  run. A run leaving a lane, or a repository being archived, updates the group
  on the next frame/scan. A scope that names an archived repository still
  shows its runs on the board but contributes nothing to this global group.
- Accessible name announces the counts of every lane in flow order (e.g.,
  "Run statuses: 3 needs you (…), …"). Activating the group opens one
  popover, anchored under it, with a header ("Run statuses", total runs and
  repositories), a section per non-empty lane
  in workflow order, and each lane's runs (title, `repo · step · task` or state
  fallback, age). Selecting a run opens it with the Runs list retained.
- Close the popover with ×, Esc, a second activation, or clicking outside;
  moving to another run/section closes it. The group is hidden when no active
  runs exist. The detail uses the existing popover/anchored overlay pattern, not
  a new window.

### Search (Ctrl K)

- The title-bar search field is active on Runs, Repos and Settings/About.
  Ctrl/Cmd-K focuses and selects it. Its placeholder is "Search runs, repos,
  steps…" on Runs, "Search repositories…" on Repos and "Search settings…" in
  Settings/About; the Settings/About filter spans the section's groups, the
  selected group's rows and, on About, the installed family.
- On Runs, the query filters the board's cards by title, id, repository, lane
  word, current step and task. The Runs list keeps every repository; the board
  header summary and counts reflect the matching cards, and repositories with
  no matching cards are omitted from the board. On Repos, the query filters
  the existing repository list by name/path. Typing is a view-state change, not
  a history step; clearing search restores all matching cards.
- Exact empty states: "No run matches this search." when a query has no
  matches; "No runs match this filter." when a filter has no matches; "No runs
  yet. A new run starts in Triage." when the scope has no runs. On Repos keep
  its existing empty message.

### Back and history

- Add the title-bar Back button and `Alt+←`. It is disabled when the history
  stack is empty (a fresh board). It consumes the stack from `runs-foundation`,
  restoring section, run, Run tab, scope, filter, query, list visibility,
  overlay, per-run selections and scroll offsets.
- Opening a run, section/screen, Run tab, step/task/file/document, New run page
  or an overlay pushes a history entry; closing an overlay via X/Esc/scrim/Back
  consumes one entry, as described in the foundation spec. A scope change while
  a run is open pushes before returning to the narrowed board. Filter changes
  and search typing do not push.
- `Ctrl+\` continues to toggle the list; `Ctrl+/` continues to open the
  shortcut sheet. Add the new keys (Ctrl K, Alt←) to the sheet; do not add a
  second `?` binding in this version.

### Repository scope list (Runs list pane)

- List pane header: "Runs", Refresh and the one filled primary **New run**, then
  the summary `A of M needs you · R runs · D dirty`, Warp Station's
  segmented repository scope `All / Repos with work / Favorites / Archive`
  with counts (all four segments always drawn), then a tools row holding only
  the right-aligned `Sort: Attention first / Updated / Name` trigger — there is
  no Tag control. Its menu lists `Attention first`, `Updated` and `Name` as
  plain rows, the active order marked with `↓`. The filter and sort state is
  shared with the Repositories list; the default is Attention first.
  The default width is 360 px on Runs (432 elsewhere until a manual resize
  override is set; the existing resizer and persisted override remain).
- All Repos is the default scope row: active runs at the right and the state
  summary in words beneath (attention-first summary order, non-zero lanes).
  Favorites and Repositories bands follow, using active repositories in the
  active filter/sort order; a filter without favorites uses `Repos with work`
  or `Archive` as the rest band. A repository row shows its star, name with
  latest age, and states as icon + full word + count (e.g., `1 running`,
  `1 triage`); a dirty tree adds an `uncommitted` mark and label. Repositories
  with no runs still appear with their "No runs yet" state; a repository scan
  error shows its note rather than disappearing. Archived repositories are
  excluded from All, attention and the summary, and appear only under the
  Archive chip.
- "Repos with work" counts a waiting/blocked run or a dirty tree in that
  repository. Archive is the same
  persisted, reversible marker as in the Repositories list and is global:
  archived repositories leave both lists, the All Repos board and all run
  counts; the Archive chip shows them and selecting one scopes the board to
  its runs. Remove from repositories remains a two-step destructive action,
  separate from Archive.
- A right-click on a row, or the Menu key on the scope cursor, opens the shared
  context menu: Open in Station, Open flows (from Runs this moves to the
  Repositories section and opens that repository's flow view), Copy folder
  path, Archive / Restore and Remove from repositories. Escape closes the menu
  or the sort menu first.
- Clicking All Repos clears the scope; clicking a repository narrows the board
  to that one row and titles it with the repository name. Clicking a star
  toggles favorite through the existing persisted favorites setting and keeps
  the list/board state; clicking a repository name on the **board row** opens
  that repository in Repos. Search keeps every repository in the Runs list
  and narrows the board cards instead; the list summaries count the active
  scan and are not narrowed by the run filter, query or repository chips.
- Below 1180 px the Runs list folds away automatically (effective visibility
  off) without destroying the person's width/preference; the board still shows
  all seven lanes and scrolls horizontally, with lanes never compressed below
  226 px. The title-bar list toggle still works elsewhere and the saved width is
  restored when the window widens.

### Board

- The board fills the detail pane. Its header shows the scope title ("All
  Repos" or the repository), the visible state summary in words, the visible
  run count and the filter menu (`Attention First`, `All runs`, `Needs you`,
  `Running`, `Landed`, `Archived runs`; `Clear filters` when a filter other
  than the default is active). `Attention First` is the default lens: it
  narrows the board to Waiting on you and Blocked, and `All runs` restores
  the full seven-lane order. `Needs you` means Waiting on you or Blocked.
- Columns are the seven lanes in workflow order: Triage, Ready, Running,
  Waiting on you, Blocked, Paused, Landed. Lane headers show a state dot, the
  lane label and the visible count; only one hairline sits under the header and
  one between repository rows. No vertical cell rules, header bands or card
  outlines.
- Rows are repositories with at least one visible card. Each row starts with a
  sticky repository cell (star, repository-name button, matching run count,
  "of total" when filtered and latest age) and grows only to fit its tallest
  cell. A repository with no runs in the view has no board row. Cells contain
  cards sorted in a stable order; blank cells are empty.
- Cards are 210 px in 226 px-minimum lanes (160 px repository column). At 1500
  px the stage shows Triage through Waiting on you; the board scrolls
  horizontally to Landed while the corner/repository column stays fixed. Widely
  sized windows grow lanes to fill and remove the horizontal scrollbar. Rows
  hug their content; the stage remains top-aligned with empty space below.
- A card shows the title at ~13.5/18 up to five lines, the current step and
  task (from `Run::current_step_and_task`) or an honest state meta, the lane
  cue, and a running progress line. Waiting-on-you cards take a changes-amber
  inset edge; Blocked cards take a danger-red inset edge; other cards stay
  borderless. Running motion respects reduced motion. No fake age/duration or
  pull-request text.
- Clicking a card opens that run (Runs list retained, Run tab) and pushes
  history. The board keeps a keyboard cursor over cards (arrow navigation that
  skips empty cells, Enter opens, focused card scrolls into view) and every
  control is reachable by keyboard with an accessible name. Refresh rescans the
  repositories; scanning may show a quiet reading note, not stale counts.
- Boards with no visible cards show the contextual empty message above and
  never draw a fabricated row.

## Tech Stack

GPUI/`gpui-kit` views over `src/store` and the foundation contracts.
`warpui-kit-core` supplies title-bar/list/control primitives, `motion::spinner`
and the popover pattern; no new primitive is introduced. Search uses the kit
field/input helpers.

## Commands

- Build: `cargo build --locked`
- App tests: `cargo test --locked -p warp-flow`
- Board probes: `cargo test --locked -p warp-flow --test board_probe --test board_reveal_probe`
- New shell/search/status probes: `cargo test --locked -p warp-flow --test <new_probe>`
- Core tests (writer changes only): `cargo test --locked -p warp-flow-core`
- Lint: `cargo clippy --locked --all-targets -- -D warnings`
- Format: `cargo fmt --all --check`

## Project Structure

```
src/ui/chrome.rs          title bar: status group, search field, back button,
                          layout with existing brand/links/window controls
src/ui/status_group.rs    new: global lane group + run-statuses popover
src/ui/search.rs          new: title-bar query state/matching helpers
src/ui/board.rs           new: seven-column board rendering/layout
src/ui/board_model.rs     new: pure board rows/cards/filter/search/summary model
src/ui/runs.rs            Runs list pane (scope list/header), Refresh/New run,
                          keyboard cursor and history calls
src/ui/window.rs          list width/auto-fold, route wiring, history integration
src/ui/shortcuts.rs        add Ctrl K / Alt← rows
src/app.rs                 key bindings/actions for Ctrl K, Alt←
tests/                     board, reveal, status/search/history and shortcut probes
```

`repos.rs` starts the Repos section but is not redesigned. Any shared helper
moved out of it must keep its behaviour and tests.

## Code Style

```rust
// Pure board model: the view renders rows/cards, nothing else.
pub(crate) fn board_rows<'a>(
    snapshot: &'a Snapshot,
    scope: Option<&Path>,
    filter: RunFilter,
    query: &str,
) -> Vec<BoardRow<'a>> {
    snapshot
        .repos
        .iter()
        .filter(|repo| scope.is_none_or(|path| repo.path == *path))
        .filter_map(|repo| BoardRow::from_repo(repo, filter, query))
        .collect()
}
```

- The board model, query matcher and summary ordering are pure and tested
  without GPUI; views render from them.
- Use `theme::scaled` and theme/palette hues; preserves text scaling and
  reduced motion. Debounce/avoid recomputing scans in the paint path.
- Use existing `Icon`, `A11y`, popover and focus patterns; do not hand-roll a
  second button or tooltip.

## Testing Strategy

- Board probes: default board has seven lanes in order; repository rows only
  for repos with cards; scope/filter/search rows and header summary; empty
  messages; Paused and Waiting precedence; card contents/cues; click card and
  repo name; star toggles favorites; running spinner and reduced-motion path.
- Layout probes: 1500 px lane/repository/list widths and four visible lanes;
  horizontal scroll reaches Landed with sticky column; wide window removes
  overflow; below 1180 list is folded and lanes stay ≥226; rows hug content.
- Shell probes: title-bar count group totals/order/hues and popover rows;
  counts stay global; panel close paths; Ctrl-K focus and filtering; Repos
  search; Back/Alt← pops one history step and restores scroll; Back disabled on
  a fresh board; New run opens the page; refresh updates live data.
- Accessibility: names/roles for cards, stars, filters, status group; keyboard
  activation and focus visibility.
- Existing `shortcuts_probe`, `repo_refresh_probe` and `screens_probe` updated;
  core tests unchanged except the additive `"paused"` wire value. Both suites
  and clippy/fmt pass.

## Boundaries

- Always: render real scanned runs/repos/settings; global counts independent of
  local filters; one seven-lane vocabulary; keyboard and accessibility names;
  open runs with the list retained; push/pop history at the documented entry
  points; preserve real favorites and list-width persistence.
- Ask first: changing the door protocol beyond `"paused"`; redesigning Repos/
  Settings/About; adding search there; changing list-width persistence rules;
  new dependencies.
- Never: insert prototype runs or fake PR/Jira rows; show optimistic lane
  changes before a scan; write the issue folder from the board; turn an empty
  repository into a board row; remove the merge/override history rules; bind a
  global `?` shortcut over text fields.

## Success Criteria

1. All Repos shows six-plus real repositories in the list while the board draws
   only repositories with matching cards; scope, filter and search follow the
   approved rules and exact empty states.
2. The board has seven ordered lanes, sticky repository column, 226 px-min
   lanes/210 px cards, horizontal scrolling at 1500 px, content-hugging rows and
   no grid/card outlines beyond the two attention edges.
3. The title-bar status group shows ordered global counts on every section and
   opens the complete run-statuses detail; counts follow scans.
4. Ctrl-K filters Runs and Repos; Back/Alt← restores one exact prior view,
   including scroll; Back is disabled on a fresh board; the list auto-folds
   below 1180 px.
5. Cards, repository rows and controls work by mouse and keyboard, with the
   correct actions and accessible names; real Paused runs land in Paused.
6. All named probes and both test suites/clippy/fmt pass; no fixture data
   appears.

## Out of Scope (Deferred)

- Repos/Settings/About visual redesign and Setup/Overview/Gates pages.
- Persisted history/selection/scroll; Settings/About search was added later
  as the section's single filter.
- A `?` shortcut binding; notifications/desktop badge changes.
- PR/merge-queue data on cards or when opening a repo.
- Changing the flow editor or issue-folder protocol.

## Open Questions

None. List/search/global-count decisions and the auto-fold rule follow the
approved map and foundation contracts.
