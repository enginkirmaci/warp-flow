# warp-flow — UI/UX evidence base

2026-12-27 · Base: HEAD `bbea3f4` (v0.1.245); historical review snapshot of that tree.
Independent product-design review. Read from source, specs, README/GLOSSARY and
screenshots only; the app was not driven. No P0 was verified. Findings that rest on GPUI
focus semantics needing live confirmation are repeated in §5.

## 1. Top themes (ranked by impact)

1. **Keyboard access stops at the chrome and at key lists.** The board, question card and repo
   rows are keyboard-built, but primary navigation, title-bar controls, Changes' file rail,
   Documents, Settings groups, menus, suggestion chips and toasts are mouse-only or role-only.
2. **Triage at scale still means hunting.** At 1500 px the board's 1742 px minimum pushes
   Waiting on you and Blocked off-screen; lane labels sit in a bottom index. Ctrl+K filters the
   current section only; there is no cross-repo jump. Status counts are icon-only.
3. **Flow authoring is powerful but unsafe and incomplete.** No navigation guard or Ctrl+S for
   unsaved edits; Save lives in the step inspector. Flows cannot be renamed, deleted,
   duplicated, imported or exported.
4. **The first run is harder than it should be, and one path dead-ends.** New run in a repo
   with no flow lets creation proceed and promises Start resolves the default, which the
   engine refuses. Request sits below Flow and Run Setting.
5. **One thing, several names.** "flow" is the agreed term, yet UI text says "workflow" and
   "Template"; README and screenshots disagree with current code. Repo "Needs attention"
   includes dirty trees while run attention is Waiting + Blocked only.
6. **Recovery and continuity are thin.** Gate output is stored as the last 20 lines with no
   full-log path; view state dies each restart; notices vanish after 8 s unannounced.

## 2. Findings

| ID | Sev | Finding and evidence | Why it matters | Improvement idea |
|---|---|---|---|---|
| UI-01 | P1 | **Primary navigation/title-bar controls are mouse-only.** Rail items use kit `shell::rail_item` (role tab, no tab stop/key handler; `chrome.rs:298-341`); Back, list toggle and status-group trigger are click divs (`chrome.rs:227-272`; `status_group.rs:85-125`), as are popover rows and close (`status_group.rs:346`, `:485`). `app.rs:25-32` binds only Ctrl+\, Ctrl+/, Alt+←, Ctrl+K; nothing switches sections. Disabled Back uses opacity only (`chrome.rs:264-272`). | Keyboard/screen-reader users cannot leave Runs, open run statuses, or learn why Back is inert. | Make these true focus stops (Enter/Space, focus-visible, `aria-disabled`), add section-switch keys, and add AT-SPI probes. |
| UI-02 | P1 | **Core lists cannot be operated by keyboard.** Changes' file rows are click-only (`screens/changes.rs:1370-1420`) while only tasks get arrows (`:690-722`); Documents rows are click-only (`screens/documents.rs:704-741`); Settings group rows are click-only (`window.rs:3768-3797`); Run-rail rows are tab stops without Enter/Space activation (`run_rail.rs:1204-1245`, groups `:850-868`). | A keyboard user cannot inspect another file, switch document, change settings group, or activate a rail step — the core review loop is incomplete. | Give both file lists a roving cursor (Up/Down, Home/End, Enter) like the board; add activation to rail rows and group headers. |
| UI-03 | P1 | **Action menus and composer suggestions open by mouse only.** The run overflow (Pause, Copy id, Open folder, Archive, Delete, Explain this failure) and "More review actions" (holds Restore last good) have no focus/key handling (`run.rs:1631-1690`; `screens/changes.rs:1035-1068`); the suggestion chip and dismiss are click-only `role=Button` divs (`flow_compose.rs:2105-2140`). | Destructive and recovery actions are pointer-only; Restore last good exists nowhere else. | Focusable triggers, focus first row on open, arrow/Esc navigation, focus return; menu probes. |
| UI-04 | P1 | **Notices are unannounced, mouse-only and expire in 8 s.** `push_notice` removes after 8 s; the card has no live-region role or focus stop; Dismiss has no key handler (`window.rs:1070-1088`, `:3516-3590`). Desktop notices only fire unfocused (`notify.rs:47-55`); no history exists. | Screen-reader users are never told a run blocked/asked; keyboard users cannot dismiss/open; anyone looking away misses it. | Live status/alert region, focusable dismiss, pause timer on hover/focus (WCAG 2.2.1), and a small "Recent events" history. |
| UI-05 | P1 | **Flow-editor edits vanish silently on navigation.** Dirty state is checked only before isolation actions/Save (`screens/workflow.rs:1523`, `:1636`, `:1792`, `:1950`); Back and flow switches have no guard (`window.rs:2274-2297`, `:520-540`), and no Ctrl+S exists. Save is a small inspector button, enabled only while dirty (`screens/workflow/render.rs:360-379`). | A long graph-editing session can be lost on any card click or Back; Save is easy to miss. | Page-level Save + Ctrl+S; Save/Discard/Cancel guard wherever the working copy would be replaced; persistent "Unsaved changes" state. |
| UI-06 | P1 | **No cross-section jump or command palette.** Ctrl+K only focuses the section-local filter (`app.rs:31`; `chrome.rs:164-182`); Runs search matches title/id/repo/lane/step/task, not flows, gates or commands (`board_model.rs:310-340`). The earlier spec deferred a palette (`spec/SPEC-ui-language.md:192`). | Multi-repo users must change section (mouse-only today), scope a repo, then hunt for the run; there is no "go to run/repo/flow/action" from anywhere. | One grouped palette (runs, repos, flows, sections, actions, recents), opened by Ctrl+P; optionally share the field with the existing filter. |
| UI-07 | P1 | **Attention is hidden at the default size and icon-only in the title bar.** `MIN_BOARD_WIDTH = 160 + 7×226 = 1742` (`board.rs:48-56`, `:174`); the 360 px list stays until 1180 px (`theme.rs:86`, `window.rs:1806-1810`). `docs/screenshots/run.png` shows Waiting on you clipped, Blocked/Paused/Landed hidden. The lane index (`board.rs:1101-1165`) and status popover are the only signposts; status entries other than attention are unlabeled icons (`status_group.rs:445-470`). | The default view hides the lanes that need a person; the status group does not tell a sighted user what "2 [icon] 3" counts. | Default the board to "Needs you" when attention exists (or pin a Waiting/Blocked strip) while keeping seven lanes unfiltered; add per-lane tooltips/labels; keyboard-operable, sticky lane index. |
| UI-08 | P1 | **New run allows a run that cannot start, with false guidance.** Creation only checks request/source (`new_run.rs:1379-1418`); with no flows the page says "The run is created unpinned; Start resolves the repository default" (`new_run.rs:57-58`, `:675-681`). The engine rejects an empty flow set ("the repository has no flow files …; add a flow first", `crates/warp-flow-core/src/flows.rs:340-352`). | A newcomer creates a run, sees a normal Triage screen and Start, then hits an engine failure the composer could prevent — and learns the wrong model. | With no valid flow, show a primary "Create a flow first" action, disable Create with an explanation, and stop promising a default. |
| UI-09 | P2 | **New run leads with expert setup and offers little onboarding.** Left column order is Repository, branch, Flow, Run Setting, then Request (`new_run.rs:1576-1656`). The empty flow state is only "No flows yet." (`repo_flows.rs:1815-1838`); the shortcut sheet is the only in-app help (`Ctrl+/`), and README is the only explanation of request → issue → flow → run. | The one required human input is buried; newcomers must read external docs and may never discover what a flow or effort tier is. | Request first; collapse Flow/Run Setting into a summary row with defaults; add a first-run checklist/"How runs work" panel and a "Use the example flow" one-click start. |
| UI-10 | P2 | **"Needs attention" describes two populations.** Repository attention includes a dirty tree (`store/model.rs:1073-1083`), so the Repos scope segment counts dirty repos; run attention is Waiting + Blocked only (`runs.rs:57-61`), the board filter says "Needs you", the lane "Waiting on you". | Adjacent controls with near-identical words count different sets; users cannot reconcile the numbers. | Reserve "Needs attention" for runs; rename the repo scope (e.g. Active) or split dirty into its own segment; probe the counts. |
| UI-11 | P2 | **Naming and docs drift.** Visible "workflow"/"Template": `run_rail.rs:788` (Workflow tab), `:961` ("workflow editor" tooltip), `changes_model.rs:403-404`, `run_question.rs:1496`, `flow_compose.rs:222`, `:1651`, `:1695`, `:1814`, `screens/workflow.rs:1306`. README says search is "…gates…" and absent in Settings (`README.md:49-53`); code says "…steps…" and searches Settings (`chrome.rs:28`, `:164-182`). "Back to repositories" lands on the Runs board (`repo_flows.rs:1145-1175`; `window.rs:3333`); About has no back control (second rail press, `window.rs:1551-1565`, `:3386-3388`). Screenshots predate scope chips and the removed Repos All Repos row (`repos.rs:1-4`). | The glossary explicitly forbids "workflow" on screen; "Template" is a third name for flow. Mismatched labels and stale docs erode trust. | One sweep to flow terms, explicit Back labels/destinations and an About back; update README and regenerate screenshots; copy test for banned words. |
| UI-12 | P2 | **Flows have no lifecycle actions.** Rename/delete/reorder/import/export are out of scope (`spec/SPEC-repos-flows.md:308`; `spec/SPEC-flow-store.md:198`; `spec/SPEC-flow-views.md:222`); UI offers only New flow and per-step removal (`repo_flows.rs:590-611`; `screens/workflow/render.rs:355-379`). | Bad or abandoned AI drafts accumulate; names cannot be fixed; flows cannot be reused across repos except as a Generate example. | Flow-card/editor overflow: Rename, Duplicate, Export, Import, Delete (confirmed), respecting `.flow/<id>.toml` identity and run pins. |
| UI-13 | P2 | **The workspace forgets where you were each restart.** Section, open run, tab, scope, filter, query, selections, rail ratio and scroll are session-only (`GLOSSARY.md:44-45`); settings persist only repos, favorites, archive, sort, list width, catalog and notifications (`store.rs:39-71`). | Daily multi-repo use begins with re-navigating to the same run/tab; a restart during triage loses context. | Persist a validated last view (section, repo, run+tab, filter) in settings with fallbacks; keep per-run selection/scroll session-only. |
| UI-14 | P2 | **Gate evidence is capped with no full-log path.** The record shows `OUTPUT · last 20 lines` (`run_record.rs:1026-1042`); the engine keeps only the last 20 lines (`crates/warp-flow-core/src/gate.rs:69`, `:154`). No copy/open-full-log action exists. | Failure diagnosis is a core recovery step; the first failure and context are discarded and cannot be investigated from Flow. | Persist a full (bounded) gate log as an attempt artifact, link it from the Gate section, add Copy output/Open log. Engine + UI. |

## 3. Candidate initiatives

| Initiative | Effort | Risk / dependencies | Type |
|---|---|---|---|
| **A. Keyboard-complete shell and lists** — rail, title bar, status popover, menus, toasts, suggestion chip, Changes/Documents lists, Settings groups, run-rail activation. | M | Reconcile pane-navigation Tab model with real focus stops; kit list/rail may need changes. | Quick wins (toast, menus, aria) + structural (rail, Tab). |
| **B. Triage-first home** — attention-first default board or pinned attention strip, labelled status counts, keyboard lane index, consistent "Needs attention". | M | Touches default filter, history and seven-lane probes; must not hide triage runs unpredictably. | Structural. |
| **C. Command palette / global jump** — runs, repos, flows, sections, actions, recents; reuse `actions::Plan` for eligibility. | M | Ctrl+K conflict, ranking and focus; new surface to test. | Structural. |
| **D. Flow authoring safety + lifecycle** — dirty guard, Ctrl+S, page Save, default-flow badge; then Rename/Duplicate/Export/Import/Delete. | S for safety; L for lifecycle | History/dirty coordination; flow identity, default resolution and run pins for rename/delete. Ship in two steps. | Quick win + structural bet. |
| **E. Request-first New run + onboarding** — Request top, collapsed options, no-flow CTA, example-flow one-click, "How runs work". | M | New run probes and S4 composer contract; engine flow discovery for the CTA. | Mixed. |
| **F. Notifications that don't drop** — live-region focusable toasts, pause on hover/focus, recent-events history, "test notification", default-on attention events. | S/M | Platform desktop gating/dedup; history must stay non-record state. | Quick win (a11y/timing) + structural (history). |
| **G. Full failure evidence** — persist complete gate logs, open/copy from the Gate section and failure actions. | M | Engine evidence schema and size budget; attempt archives and tests. | Structural (engine + UI). |
| **H. Honesty sweep** — flow/workflow/Template copy, attention vocabulary, Back-label/destination, README/screenshot refresh, banned-word test. | S | Low risk; touches copy-asserting tests. | Quick win. |

Suggested order: H + F (with a small last-view persistence) → A → E → C → B → D → G.

## 4. Preserve

- **The record and the honesty.** Markdown under `.scratch/<slug>/` is the only durable state; the UI reads engine artifacts, never inventing ages, durations, PRs or "done". Skip vs not-run, held results, wait-for-door warnings and missing-artifact lines are exemplary.
- **One action table.** `actions::Plan` feeds head, menu and state cards; refused actions are not offered; the verb follows what failed. Keep this for every new surface.
- **The run workspace.** Pinned-flow Steps/Workflow rail, phase groups, per-task lanes, scoped real sections, resizable rail with separator ARIA, inline diffs and evidence.
- **Explicit editing contracts.** Triage band's whole-file `spec.md` with dirty-blocked Start and atomic Save; Documents' per-file drafts and guarded Edit/Save; flow editor's validation/revision/pin model.
- **The accessibility work that exists.** Question-card focus transfer, radio roles, open-brief focus, board roving cursor, reduced motion, text-size scaling and the all-palette contrast test — extend it.
- **History and view restoration.** Back restoring section/run/tab/scope/filter/query/selection/scroll, overlay entries consumed, filters pushing none.
- **Passive vs active host split.** Catalog/editor reads never start a host; only explicit Generate/Edit with Agent/run dispatch do. The composer's cost sentence is the right pattern.

## 5. Unverified / needs live check

- **GPUI keyboard semantics** behind UI-01/02/03: confirm with the real window and AT-SPI that role-only divs cannot be tabbed/activated. The source pattern is strong but not a substitute for the probe.
- **Which navigation paths actually lose dirty flow edits** (UI-05): Back, card switch, Template hand-off, section switch, window close.
- **Widths below 1180 px**: no minimum window size is set (`app.rs:213-216`); measure the fixed 360 px search (`chrome.rs:201`), family links, status group and window buttons at 900–1100 px and every text size. Confirm the 1500 px board clip and that the lane index is visible in the current build.
- **Contrast beyond the token test**: state hues on tinted surfaces (`tint(CHANGES)`, `tint(DANGER)`, `run_question_bg`), the 2 px attention edges and micro text are not covered by `theme.rs`'s fixed matrix; verify rendered combinations.
- **New run with no flow end to end** (UI-08): confirm the Start failure copy and that no unpinned run can start without a flow.
- **Full gate output** (UI-14): confirm whether the complete log exists elsewhere before investing in persistence.
- **Toast/notification behaviour** (UI-04): screen-reader announcement, 8 s expiry under focus, dedup and desktop routing on this desktop.
- **Current screenshots are stale**; visual judgments about density and spacing should be re-taken from the live build.
