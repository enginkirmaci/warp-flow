# Repositories Triage — warp-station comfort in warp-flow

## Problem Statement

warp-flow's Repositories list is a flat list of repositories and flows. It does
not show at a glance which repositories need a person, which are favorites or
archived, and it offers no fast path to the repository in Warp Station or in
the flow view. How might we give warp-flow the scanning comfort of
warp-station's Repositories screen using only the facts warp-flow already
scans?

## Recommended Direction

Take the whole Warp Station Repositories composition — summary, filter chips,
sort, Favorites/Repositories bands, context menu — and make the rows truthful
to warp-flow instead of borrowing git metrics warp-flow does not have. Add
keyboard navigation. Archive is a persisted, reversible hide, not a delete.
"Open in Warp Station" deep-links to the repository through a small new
warp-station door verb.

This keeps everything the user liked: the Warp Station shape (direction 2),
the triage-first header (1), the menu as a real surface (3), a warp-flow-native
signal row (4), and keyboard access (5). It does not import tags, branch /
changes / ahead-behind / issue counts, or folder grouping.

### Shape

- **Header summary:** real counts, for example `6 / 13 need attention · 2
  dirty · 41 flows`.
- **Filter chips:** `All`, `Needs attention`, `Favorites`, `Archive` with real
  counts. No `Tag: Any` control.
- **Sort:** `Attention first`, `Updated`, `Name`.
- **Attention:** a waiting/blocked run or a dirty working tree counts; archived
  repositories are excluded from `All`, the summary and attention.
- **Row:** the existing star, repository name and age; the second line shows
  warp-flow signals — `N waiting · N blocked · N flows`, plus a dirty marker.
  No branch, changes, ahead/behind or issue counts.
- **Bands:** keep `Favorites` and `Repositories`; no folder grouping or solo.
- **Archive:** a persisted `archived` list in settings. Archived repositories
  are still scanned; they leave `All` and appear only under the `Archive`
  chip. `Archive` / `Restore` is in the context menu.
- **Context menu** (right-click or Menu key): `Open in Warp Station`,
  `Open flows`, `Copy folder path`, `Archive` / `Restore`, `Remove from
  repositories`. Existing row-hover `Open in Station` / `Forget` stay as
  shortcuts for one release.
- **Keyboard:** Up/Down/Home/End cursor, Enter opens the repository's flows,
  Menu opens the context menu; chips and sort remain normal focus stops.
- **Icons:** use `warpui-kit-platform` assets wherever one exists; add the
  missing archive, branch, external and similar glyphs to the kit rather than
  drawing a second icon set. Keep app-specific glyphs only where the kit has
  no equivalent.

### Deep-link dependency

warp-station's single-instance door currently answers only `focus`. Add an
`open_repo { path }` command (or a launch argument forwarded with focus) that
selects the repository in the running window. If the path is not configured in
Station, focus the window and say so; do not silently add it. This is a
separate warp-station change from the warp-flow list work.

## Key Assumptions to Validate

- [ ] Attention = waiting/blocked run or dirty working tree is what users mean;
      a week of use should show whether dirty-only repositories matter.
- [ ] Archive as a persisted, reversible hide that still scans is better than
      removing the repository; restoring from `Archive` works in one step.
- [ ] Deep-linking can select an existing Station repository without changing
      Station's repository list; test one configured repo and one unknown path.
- [ ] Adding missing glyphs to `warpui-kit-platform` is acceptable across the
      suite; no second icon set grows in warp-flow.
- [ ] Keyboard cursor, Menu key and context menu do not collide with existing
      app shortcuts and work under Hyprland.
- [ ] Users accept the absence of branch/changes/issues; the run/flow signals
      still make the row feel rich.

## MVP Scope

- Header summary, four filter chips, three sort modes, Favorites/Repositories
  bands.
- Signal rows with attention counts, dirty marker, flows and age.
- Archive setting, Archive chip, Archive/Restore menu action.
- Context menu with the five items, Menu key and right-click.
- Keyboard cursor / Enter.
- Kit-platform icon audit and missing-icon additions.
- Probes for filters, archive, menu, deep-link and keyboard.

## Not Doing (and Why)

- **Tag system / `Tag: Any` filter** — needs a new persistent vocabulary and
  tag editing; not selected.
- **Branch, changes, ahead/behind, issue counts** — would need a new git scan;
  the user chose existing data only, and fake numbers are worse than empty
  slots.
- **Folder grouping / solo** — explicitly out; the flat configured list stays.
- **Warp Station-only verbs** (`Open in tab`, `Open Changes`, `Open on
  GitHub`) — the minimal menu is adapted to warp-flow; these belong to
  Station.
- **Clone / auto-add / bulk actions** — not part of triage.
- **Changing Warp Station's list UX** — only the deep-link verb is added.

## Open Questions

- Should sort and filter choices survive a restart, or stay session-only?
  Recommendation: session-only; only Archive is persisted.
- If the repository is not configured in Warp Station, focus only or offer to
  add it? Recommendation: focus only and say why.
- Do the existing hover shortcuts stay beside the menu, or does the menu
  replace them? Recommendation: keep them for one release, then review.
- Exact summary wording: `6 / 13 need attention` or `6 of 13`?
