# Spec: Add repository page — V1

Status: implemented  
Depends on: `repo-facts`  
Umbrella: [`../SPEC-repositories.md`](../SPEC-repositories.md) · Map:
[`capability-map-repositories.md`](capability-map-repositories.md)

## Objective

Replace the small add-repository popover with a real **Add repository** page in
the detail pane. A person can reach it from the Repositories list `+` and from
the empty state, enter a folder, see the repository's real facts before
confirming, add it through settings, and land on that repository's flow view.

Success: the page works with zero or more repositories; shows repository facts
from `repo-facts` while typing/checking; refuses invalid/duplicate paths with
clear inline errors; adds exactly by the existing settings rules; and keeps
history, list selection and search focus sane.

## Current behavior

- `src/ui/repos.rs` renders the Repositories list with an `+` icon
  (`flow-list-add`) that toggles `add_repo_open` and an absolute popover card
  (`flow-add-repo`): a mono path input, a primary Add button and a note. It
  shows no facts and validates only on submit.
- `src/ui/window.rs` owns `add_repo_open`, `add_repo_field`, `add_repo_note`;
  `toggle_add_repo`, `add_repository` and `remove_repository`. Add validates
  empty/path/is_dir/duplicate, resolves the git root with `Repo::open` (non-git
  folders are accepted with a note), pushes to `settings.repos`, closes the
  popover, rescans and adopts/selects the path.
- `render_repos_detail` shows `render_empty` ("No repository configured" with
  `--repo` hint) when no repositories exist; the list pane is still drawn.
- There is no add-page route or history snapshot; Ctrl-K focus is not guarded
  for an add form.

## New behavior

### Entry and page

- The list header `+` (`flow-list-add`) opens an **Add repository page** in the
  detail pane; the popover and its state are removed. The page is also reachable
  from the no-repositories empty state via a clear Add repository action.
- The page follows the New run page's detail-pane pattern: it is a route with
  its own history snapshot, leaves the repository list beside it, and Back
  returns to the prior selection/page. It must open and be usable when
  `settings.repos` is empty (do not depend on a selected repo/screen payload).
- Page content: title **Add repository**; a monospaced folder-path field focused
  on entry (empty by default, no fixture path); a primary **Add repository**
  button; Cancel/Back; an inline error area; and a **Repository details** panel
  with a loading/ready/error state. Copy says the facts are read from the
  repository; do not claim they come from Warp Station when they are local.
- Keyboard: Enter in the path field submits when valid; Escape/Back follows the
  existing page convention (no destructive surprise!). All controls have debug
  selectors and accessible names; the path field has an accessible label.

### Path validation and facts preview

- On a settled path (and at submit), if the path resolves to an existing folder,
  start `repo-facts` loading off the UI thread. A late result for an older path
  must not replace the current panel. While loading show a loading state; on a
  git repo show branch, tree, sync, remote/owner, language/build, last commit
  and README as available; on a non-git folder show the existing "not a git
  repository" note and no invented facts.
- Path rules stay the existing ones: `store::resolve_path` (including `~`),
  `is_dir`, duplicate detection with `store::same_path` against configured
  repos, and acceptance of non-git folders with a note. Missing folder, empty
  input and duplicate produce specific inline errors. No folder/file is ever
  created or modified by the page.
- Add is disabled for an empty path; invalid paths are refused on submit with
  the inline error. Facts failures do not block adding a valid folder; the
  panel reports the failure honestly and the add path proceeds on the existing
  path rules.
- Submitting valid input uses the existing settings update (`Settings::update`,
  preserving favorites/order and configured-path spelling), clears/closes the
  page, triggers a scan, adopts the new path as the selected repository and
  opens that repository's flow view. The candidate facts may seed the strip
  while the fresh snapshot loads; no duplicate setting is added.
- If the user had typed an invalid path, their text remains after the error.
  Back/Cancel closes the page and discards the unsaved form state (matching New
  run's route semantics); the repository list and prior selection are restored.

### Search focus and list

- The titlebar search remains a repository-list filter. While Add repository is
  open, Ctrl-K must not steal focus from its path field or discard the form
  (mirror the New run guard); the list may remain visible/filterable behind the
  page. Add a probe for the chosen focus behaviour.
- The old popover code/selectors and its open/close note state are removed;
  `flow-list-add` remains the stable entry selector.

## Tech Stack

Rust GPUI page state/render in the existing detail-pane style; `warpui-kit-core`
fields/buttons/controls; `warpui-kit-markdown` if README is rendered;
`repo-facts` provider; existing settings and worktree helpers. No new
dependency.

## Commands

- `cargo test --locked -p warp-flow`
- `cargo test --locked -p warp-flow-core`
- Focused: a new `repos_add_probe` (and `repo_refresh_probe` for persistence)
- `cargo clippy --locked --all-targets -- -D warnings`; both fmt checks.

## Project Structure

```
src/ui/repos_add.rs        new: page state, path input, facts panel, submit
src/ui/repos.rs            header + empty-state Add entry; remove popover
src/ui/window.rs           page route/history, add lifecycle, focus guard,
                           navigation to the new repo view
src/repo_facts.rs          candidate facts provider (repo-facts)
tests/repos_add_probe.rs   page, validation, facts, history, accessibility
```

`repos-add` owns the page and its add action; it calls the existing settings
update logic and `repo-facts`. It does not own the repository/flow view after
adding (`repos-flows`), the flow cards, or the facts provider.

## Code Style

- Keep validation/copy in one place; the page renders the facts/model returned
  by `repo-facts`; no `git`/`read_to_string` calls in render.
- Use kit fields, controls and theme tokens; preserve the existing page frame
  and accessibility conventions; debug selectors `flow-add-repo-*` with stable
  names for path, submit, cancel, error, facts and loading.
- Add is routed through the existing engine/settings rules; no second
  repository registry or ad-hoc file creation.

## Testing Strategy

- Page probe: `+` opens the page; empty state opens it with zero repositories;
  list stays beside it; Back returns; path input focus and Enter/Cancel/Escape;
  Ctrl-K does not lose the form; loading/ready/error facts panel; non-git note;
  duplicate/missing/empty errors leave input intact; submit adds the repo,
  updates settings and lands on the repository flow view; extra add and forget
  behaviour still works.
- Facts provider tests are owned by `repo-facts`; this probe uses a deterministic
  stub/hook or a seeded scratch repo. No network.
- Persistence/regression: `repo_refresh_probe` still proves an added repository
  reaches the board and survives; adapt its add helper to the page or keep a
  probe-only shortcut that exercises the same settings path. `screens_probe`,
  `list_layout_probe` and history/status tests that assert Repos routing are
  updated intentionally.
- Both suites, clippy and fmt pass.

## Boundaries

- **Always:** use existing settings update and path/dedupe rules; accept
  non-git folders as before; read-only facts; keep the list visible; push/restore
  history like the New run page; show explicit inline errors.
- **Ask first:** changing the add-repository validation rules (for example
  requiring a git repository), adding folder creation/initialisation, changing
  the settings format, or introducing a new persistence registry.
- **Never:** create/move/delete folders or write `.flow` from this page; copy
  Warp Station cache as facts; block the add action on network/facts; silently
  accept duplicates; lose the path text on validation errors; leave a selected
  repo that was never added.

## Success Criteria

1. With zero or more repositories, the list `+` and empty state open the Add
   repository page; the old popover is gone; Back/Cancel behave; history
   restores the list/selection.
2. Typing a valid path shows the real facts panel (or non-git/git error state)
   off-thread, with no fixture data; invalid/duplicate/empty paths produce
   inline errors and leave the entered text.
3. Add persists the configured path, preserves favorites/order/dedupe, selects
   and opens the new repository view, and triggers a scan; a facts failure does
   not prevent adding a valid folder.
4. Ctrl-K cannot steal the page's form focus; accessibility names/selectors and
   both test suites, clippy and fmt pass.

## Out of Scope (Deferred)

- A repository picker/folder browser on this page (typing/pasting a path only).
- Creating or cloning a repository, git initialisation, GitHub details,
  Warp Station integration or a shared facts kit.
- Flow cards, flow compose or the repository facts strip (`repos-flows`).
