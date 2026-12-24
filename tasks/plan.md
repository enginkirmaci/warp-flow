# Implementation Plan: UI language and state system

Source spec: [`spec/SPEC-ui-language.md`](../spec/SPEC-ui-language.md) · Map:
[`spec/capability-map-ui-language.md`](../spec/capability-map-ui-language.md) ·
Audit: [`reports/ui-audit/00-synthesis.md`](../reports/ui-audit/00-synthesis.md)

## Overview

Make warp-flow's UI say one thing consistently. Three independent audits of the app
produced 17 P0, 22 P1 and 17 P2 findings whose common cause is that the same fact is named,
counted and worded differently on each surface: three different "need attention" numbers on
one screen, a control group that filters repositories while its lookalike filters runs, a
result gate that never names the document it asks a person to weigh, and a "Changed files"
panel whose 29 rows are 20 rows of run bookkeeping. This plan implements the approved
decisions (S1–S6) and the spec's term table: one copy module, one count helper, one diff base,
one page head, one filter, one worded attention entry.

Work follows the capability map's dependency order in small vertical slices. Every rule lands
with a probe that asserts it, and the existing guards (single action table, zero-state list
sentence, focus/Esc discipline, triage save contract) are preserved, not relaxed.

## Architecture Decisions

- **A1 — One copy module.** A new `src/ui/copy.rs` owns the approved term table, lane labels,
  state words, countables and the list-head sentence builders. Screens read it; they do not
  carry their own pluralisation or lane vocabulary. `ui::plural` moves there and is re-exported
  so existing call sites keep compiling; `run::count_word` is replaced by it.
- **A2 — One count per scope.** `ScopeCounts` (in `src/store/model.rs`) is computed once from
  the scanned runs. `need_you` is **Waiting + Blocked only** (S2); Paused and Triage are not
  attention; a dirty worktree is its own fact. The list sentence, the title-bar entry (S1), the
  rail pip and the board's repo cell all read the same struct and the same hue.
- **A3 — The task diff is the diff of the work.** `task_diff` bases the diff on the merge
  commit's first parent when the task is merged, else on `merge-base(main, branch)`; the
  recorded `**Base:**` is the fallback only when neither exists. Paths under `.scratch/` are
  not source changes: they are returned separately as run artifacts and never rendered as
  "Changed files". This fixes the verified 29-row case (20 bookkeeping, 9 real).
- **A4 — The gate names its evidence.** An approval question's primary evidence is the
  document it asks about (`plan.md` for the plan gate, `summary.md` for the result gate),
  chosen by gate kind and rendered with its name and an inline preview — never a silent
  "plan or spec" fallback. Its two sides are labelled with their consequences, and the safe
  side is the default focus.
- **A5 — One worded thing in the bar.** The title bar carries exactly one worded entry —
  `{n} waiting on you` in `CHANGES` — then the other non-empty lanes as `icon N`. The existing
  rule (the bar never restates the open run's state) stands; a lane name is not a run state.
- **A6 — One filter everywhere.** Settings gains one filter over its five groups; `Ctrl K`
  focuses it on Settings/About. The probe that asserts the field is *absent* there
  (`tests/search_probe.rs:766-800`) is rewritten in the same task, never left failing.
- **A7 — One head for the flow editor.** The flow-scoped editor has one page head
  (`Back to <repo> · flow · 15 steps · 5 gates · revision 4`); the inner heading becomes
  `Flow diagram`; `workflow` is not an on-screen word, and README/GLOSSARY are swept with it.
- **A8 — One grid for the board.** Lane header and lane cells share column widths in one
  layout so a count cannot drift from its cards; when the viewport clips lanes, the edge shows
  the next lane's header plus one card slice, and a lane index names what is off-screen.
- **A9 — Shared files, one writer.** `src/ui/window.rs`, `src/ui/mod.rs`, `src/ui/chrome.rs`,
  `src/ui/runs.rs`, `src/ui/board.rs`, `src/ui/detail.rs` and the shared probes are written by
  one task at a time; ordering below is sequential wherever two tasks touch the same file.

## Task List

### Phase 1 — Foundations

- [x] **Task 01 — Task diff on its true base** (`engine-task-diff`)
  - Acceptance: `task_diff` derives the base from the merge commit's first parent when the
    task is merged, else from `git merge-base main <branch>`; the recorded `**Base:**` is used
    only when neither is available. A core fixture with an intervening `flow: record` commit
    (touching `.scratch/`) proves the diff lists only the task's source paths (e.g. 9, never
    29). `TaskDiff.files` contains no path under `.scratch/`; excluded paths are exposed as
    run artifacts (new field or equivalent) so the UI can show them separately. Existing
    merged/legacy/unmerged fixtures still pass.
  - Verify: `cargo test --locked -p warp-flow-core` ; focused `diff::` tests.
  - Files: `crates/warp-flow-core/src/diff.rs` (and its unit tests).
  - Depends: none. Can start in parallel with Task 02.

- [x] **Task 02 — Copy module and term table** (`copy-and-vocabulary`)
  - Acceptance: `src/ui/copy.rs` exists and holds the approved term table as constants and
    builders: `Countable` (`run`/`runs`, `repository`/`repositories`), lane labels and state
    words, the attention phrase, and the list-head sentence builder. `plural`/`count_word`
    move there with unchanged behaviour and are re-exported from `ui::mod`; `run::count_word`
    is deleted and callers use the shared one. `tests/copy_probe.rs` asserts the zero-state
    sentence keeps its words, singular/plural forms, and each lane label comes from `copy`.
    No rendered page changes in this task.
  - Verify: `cargo test --locked -p warp-flow --test copy_probe` ;
    `cargo test --locked -p warp-flow` (existing probes stay green).
  - Files: `src/ui/copy.rs` (new), `src/ui/mod.rs`, `src/ui/run.rs` (helper removal),
    `tests/copy_probe.rs` (new).
  - Depends: none.

- [x] **Task 03 — One scope count** (`scope-counts`)
  - Acceptance: `ScopeCounts` exists in `src/store/model.rs` with `attention` = Waiting +
    Blocked (Paused and Triage excluded), plus `waiting`, `blocked`, `running`, `landed`,
    `paused`, `triage`, `total`, `dirty`. The Runs list-head sentence is built from it via
    `copy` and no longer counts a dirty tree as attention; `need_you_count` reads the same
    predicate. A new `tests/counts_probe.rs` asserts: attention equals the lane words;
    paused/triage excluded; dirty reported separately; the sentence is stable at zero.
  - Verify: `cargo test --locked -p warp-flow --test counts_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/store/model.rs`, `src/ui/runs.rs`, `tests/counts_probe.rs` (new).
  - Depends: Tasks 01–02 (A1 for the sentence builder; Task 01 touches a disjoint tree).

### Checkpoint A — Foundations
- [x] Both test packages pass; app and core clippy pass; both fmt checks pass
- [x] `copy_probe` and `counts_probe` are green; zero-state sentence unchanged in wording

### Phase 2 — Shell, Settings, composer, editor (S1, S4, S5, S6)

- [x] **Task 04 — Worded attention entry and one hue** (`shell-and-settings`)
  - Acceptance: the title-bar group leads with `{n} waiting on you` in `CHANGES` SEMIBOLD,
    then the remaining non-empty lanes as `icon N` in workflow order; the popover heads use the
    same lane words. The rail pip uses the same `ScopeCounts`-derived attention number and
    hue as the bar (no second population). Accessible name is unchanged in meaning. The
    "no labels" line in `spec/SPEC-runs-shell.md` is rewritten to "exactly one label, on the
    attention entry". `tests/status_probe.rs` asserts the first child text and the pip/bar
    equality.
  - Verify: `cargo test --locked -p warp-flow --test status_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/status_group.rs`, `src/ui/chrome.rs`, `spec/SPEC-runs-shell.md`,
    `tests/status_probe.rs`.
  - Depends: Task 03.

- [x] **Task 05 — Settings filter and search probe** (`shell-and-settings`)
  - Acceptance: Settings and About show the title-bar field; `Ctrl K` focuses it there; typing
    filters rows/groups across all five groups (Appearance, Notifications, Engine, Files,
    About); the empty result names the query; Esc returns to the normal focus order. The
    search placeholder names what is actually searchable (no `gates` claim). The probe that
    asserts the field is *absent* on Settings (`tests/search_probe.rs:766-800`) is rewritten in
    this same task to assert the filter behaviour instead.
  - Verify: `cargo test --locked -p warp-flow --test search_probe` ;
    `cargo test --locked -p warp-flow --test settings_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/screens/settings.rs`, `src/ui/chrome.rs`, `src/ui/window.rs`,
    `tests/search_probe.rs`, `tests/settings_probe.rs`.
  - Depends: Task 04 (chrome ownership) and Task 02.

- [x] **Task 06 — Composer says what Generate does** (`shell-and-settings`)
  - Acceptance: the New-flow composer shows one sentence under the prompt: asks Warp Agent
    for a draft in a temporary copy, nothing is written to `.flow/` until **Add flow**. The
    prompt starts empty; the old prefill appears as an optional suggestion chip (dismissible),
    not as field text. After an error the primary reads `Generate again` and the error band
    says the draft survived. `spec/SPEC-flow-compose.md` carries the cost/no-write sentence.
  - Verify: `cargo test --locked -p warp-flow --test flow_compose_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/flow_compose.rs`, `spec/SPEC-flow-compose.md`, `tests/flow_compose_probe.rs`.
  - Depends: Task 02.

- [x] **Task 07 — One flow-editor head, one vocabulary** (`shell-and-settings`)
  - Acceptance: the flow-scoped editor has a single page head (`Back to <repo>` · flow name ·
    `N steps · M gates · revision R`); the inner heading reads `Flow diagram`; no on-screen
    string says `workflow` where the entity is a flow. `README.md` and `GLOSSARY.md` are
    swept (`workflow editor`/`workflow graph` → `flow editor`/`flow diagram`). A probe asserts
    there is one detail-page head and the Back destination.
  - Verify: `cargo test --locked -p warp-flow --test workflow_probe` ;
    `cargo test --locked -p warp-flow --test flow_detail_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/screens/workflow/render.rs`, `src/ui/detail.rs`, `src/ui/flow_detail.rs`,
    `README.md`, `GLOSSARY.md`.
  - Depends: Task 02.

### Checkpoint B — Shell decisions
- [x] `status_probe`, `search_probe`, `settings_probe`, `flow_compose_probe`, `workflow_probe`,
  `flow_detail_probe` green; both suites, clippy and fmt pass
- [x] Spot-check at 1500×960 and 1180 px: bar shows `n waiting on you`; Settings filter works;
  composer copy is honest; one flow-editor head (probe-verified; no screenshot tool in session)

### Phase 3 — Runs board and scope

- [x] **Task 08 — Scope chips vs run filter** (`runs-board`)
  - Acceptance: the Runs scope chips (`All`, `Favorites`, `Archive`) are labelled and located
    as a *repository* control and only change the scope; the board's run filter (`Show: All
    runs` style) sits next to the board count and only narrows cards. The board trigger and
    the list's chips use different shapes and different labels so they cannot be mistaken;
    `Sort repositories: Attention first` names what it sorts. Repos keeps its chips working
    (favorites/archive are real). Probes: chip changes scope, not cards; filter changes cards,
    not scope.
  - Verify: `cargo test --locked -p warp-flow --test repo_refresh_probe` ;
    `cargo test --locked -p warp-flow --test board_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/runs.rs`, `src/ui/board.rs`, `src/ui/repos.rs`,
    `tests/repo_refresh_probe.rs`, `tests/list_layout_probe.rs`.
  - Depends: Tasks 02–03.

- [x] **Task 09 — Board layout: one grid, visible lanes** (`runs-board`)
  - Acceptance: lane headers and lane cells share column widths in one layout; a probe asserts
    header x == cell x at 1500 px. When lanes are clipped, the edge shows the next lane header
    plus a card slice, and a lane index (footer) names every lane and scrolls to it on click.
    Card titles clamp to two lines (full text in tooltip/a11y); the meta line carries the
    current step/task when known and the age.
  - Verify: `cargo test --locked -p warp-flow --test list_layout_probe` ;
    `cargo test --locked -p warp-flow --test board_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/board.rs`, `tests/list_layout_probe.rs`, `tests/board_probe.rs`.
  - Depends: Task 08.

- [x] **Task 10 — Scope is a history step; empty states say the cause** (`runs-board`)
  - Acceptance: selecting a repository scope from the list pushes a history entry, so Back
    returns to All Repos; the board's empty sentence is derived once from scope + filter +
    query (no "No runs yet" for a scope the board cannot show). A scope matching no scanned
    path names itself instead of promising "No runs yet".
  - Verify: `cargo test --locked -p warp-flow --test history_probe` ;
    `cargo test --locked -p warp-flow --test board_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/window.rs`, `src/ui/board_model.rs`, `src/ui/board.rs`, `src/ui/runs.rs`,
    `tests/history_probe.rs`.
  - Depends: Task 09.

- [x] **Task 11 — Board copy and remembered sort** (`runs-board`)
  - Acceptance: `{matching} of {total} runs` renders in the repository cell when a filter or
    query narrows a repository's runs; the disabled/active filter names the narrowing; the
    sort choice persists across restarts in `~/.warp/flow/settings.json` beside favorites and
    archive; a probe asserts the `of` form under an active filter and persistence.
  - Verify: `cargo test --locked -p warp-flow --test board_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/board.rs`, `src/ui/board_model.rs`, `src/store.rs`, `src/ui/window.rs`,
    `tests/board_probe.rs`.
  - Depends: Task 10 (single writer on board/window).

### Checkpoint C — Runs board
- [x] `repo_refresh_probe`, `list_layout_probe`, `board_probe`, `history_probe` green; both
  suites, clippy and fmt pass
- [x] 1500 px and 1180 px: scope control and run filter are labelled differently; the
  off-screen lane is discoverable; scope Back returns to All Repos (probe-asserted)

### Phase 4 — Run head, gates, steps

- [x] **Task 12 — The run's title has a schema** (`run-head-and-gates`)
  - Acceptance: a run's title is `**Title:**` from `spec.md` when present, else the folder id;
    a `#` heading in the body no longer renames the run. One probe proves a spec whose first
    heading is `# Implementation plan` keeps its id/title; existing fixtures whose spec starts
    with a title heading still display the same text.
  - Verify: `cargo test --locked -p warp-flow --test run_probe` ;
    `cargo test --locked -p warp-flow-core`.
  - Files: `src/store/scan.rs`, `src/ui/detail.rs`, `tests/run_probe.rs`.
  - Depends: Task 02.

- [x] **Task 13 — Every run state has its action on first paint** (`run-head-and-gates`)
  - Acceptance: a Needs-triage run shows its primary action (`Start run`) before the spec has
    finished reading, not only inside the editor branch; an unsaved spec buffer cannot be
    lost via Discard/Esc/scan without confirmation; the `Editing spec` badge reflects the real
    dirty state; only the state's primary is filled. Probes cover triage first paint and the
    dirty-draft guard.
  - Verify: `cargo test --locked -p warp-flow --test run_workspace_probe` ;
    `cargo test --locked -p warp-flow --test run_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/run.rs`, `src/ui/run_triage.rs`, `tests/run_workspace_probe.rs`.
  - Depends: Task 12.

- [x] **Task 14 — The gate names its evidence and its sides** (`run-head-and-gates`)
  - Acceptance: an approval question's primary evidence is chosen by gate kind (`plan.md` for
    the plan gate, `summary.md` for the result gate) — not "plan or spec" — and is rendered
    with its file name and an inline preview in the card; the two sides are labelled with
    their consequences (the destructive side says it removes worktrees), the safe side is
    focused first, and the submit button states the selected side. The plan gate's prompt
    field says what it does (empty prompt means no). Changes' review bar for a result gate
    offers both approve and hold with the same words.
  - Verify: `cargo test --locked -p warp-flow --test run_question_probe` ;
    `cargo test --locked -p warp-flow --test run_workspace_probe` ;
    `cargo test --locked -p warp-flow --test changes_probe`.
  - Files: `src/ui/run_question.rs`, `src/ui/run_record.rs`, `src/ui/changes_model.rs`,
    `tests/run_question_probe.rs`, `tests/run_workspace_probe.rs`.
  - Depends: Task 13.

- [x] **Task 15 — Step record: work vs run artifacts** (`run-steps-and-evidence`)
  - Acceptance: "Changed files" shows only the task's real source paths (from Task 01) and
    carries the count in its heading; the `.scratch/` bookkeeping is a separate collapsed
    `Run artifacts · N` section; a gate step renders its command and output instead of
    repeating the task's file list. The doubled `Next step cleanup cleanup` is fixed to one
    word. Sessions/attempts are named the same way as the rail.
  - Verify: `cargo test --locked -p warp-flow --test run_record_probe` ;
    `cargo test --locked -p warp-flow --test run_probe` ;
    `cargo test --locked -p warp-flow-core`.
  - Files: `src/ui/run_record.rs`, `src/ui/run.rs`, `src/ui/run_rail.rs`,
    `tests/run_record_probe.rs`, `tests/run_probe.rs`.
  - Depends: Task 01 and Task 14.

### Checkpoint D — Run pages
- [x] `run_probe`, `run_workspace_probe`, `run_question_probe`, `run_record_probe`,
  `changes_probe` green; both suites, clippy and fmt pass
- [x] The same facts are probe-asserted (`the_result_gate_*`, `changed_files_expand_*`,
  `the_triage_band_offers_start_on_first_paint_*`); the live check used probes because no
  screenshot tool worked in this session

### Phase 5 — Repos landing and close-out

- [x] **Task 16 — Repo landing: Needs you → Open in → Status → Flows** (`repos-landing`)
  - Acceptance: a repository's page shows a `Needs you` card above the flow cards — one row
    per waiting/blocked run (title · step · age, opens the run) plus an `uncommitted changes`
    row, or the same-words "Nothing needs attention" when clean; then Open in (Station,
    folder) and Status facts; then the flow list. The list row's `1 waiting · 1 blocked` is
    now answered by the page. `Open in Station` is one name everywhere (menu row too).
  - Verify: `cargo test --locked -p warp-flow --test repos_flows_probe` ;
    `cargo test --locked -p warp-flow --test repo_refresh_probe` ;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/repo_flows.rs`, `src/ui/repos.rs`, `tests/repos_flows_probe.rs`,
    `tests/repo_refresh_probe.rs`.
  - Depends: Tasks 03, 04.

- [x] **Task 17 — Final sweep and verification** (`all modules`)
  - Acceptance: all five suite-level checks pass; the spec's Success Criteria are each tied to
    a named passing probe/test; `spec/SPEC-ui-language.md` and
    `spec/capability-map-ui-language.md` carry the implemented status; no "workflow editor"
    copy remains in README/GLOSSARY; `tasks/todo.md` fully checked.
  - Verify: `cargo test --locked -p warp-flow` ; `cargo test --locked -p warp-flow-core` ;
    `cargo clippy --locked --all-targets -- -D warnings` ;
    `cargo fmt --all --check` ; `cargo fmt --all --manifest-path
    crates/warp-flow-core/Cargo.toml --check` ; `cargo build --locked`.
  - Files: `spec/SPEC-ui-language.md`, `spec/capability-map-ui-language.md`, `tasks/todo.md`.
  - Depends: Tasks 01–16.

### Checkpoint Complete
- [x] Every Success Criterion has a named passing probe; both test packages, both clippy
  commands and both fmt checks pass
- [x] The approved decisions S1–S6 are each probe-asserted; no existing P0 guard was relaxed
  to make a test pass

## Parallelization and ownership

- **Safe parallel starts:** Task 01 (core `diff.rs`) and Task 02 (`copy.rs`, `ui/mod.rs`) touch
  disjoint trees. After Task 02, Task 06 and Task 07 can start while Phase 3 is open (different
  files), but Task 05 needs `chrome.rs` free.
- **Sequential by shared files:** `chrome.rs` (Tasks 04 → 05), `runs.rs`/`board.rs` (Tasks 08
  → 09 → 10 → 11), `run.rs` (Tasks 13 → 15). One writer at a time; a subagent claims one task,
  edits only its Files list, and reports verification before the next task on the same file.
- **Module ownership:** each task follows the module spec it belongs to and the term table in
  `SPEC-ui-language.md`; a task may not add a new user-visible word that is not in the table.
- **TDD/incremental rule:** each task first adds or updates the focused probe describing its
  acceptance, then the smallest implementation, then the focused probe plus both full suites
  at checkpoints.

## Risks and Mitigations

| Risk | Impact | Mitigation |
|---|---|---|
| The copy sweep renames a term the user relied on | Medium | Term table is approved; any new row goes back to the user first (Boundaries: Ask first). |
| `ScopeCounts` changes a count a probe hard-codes | Medium | Task 03 updates the probe in the same change; equality between surfaces is the new assertion. |
| The `.scratch/` exclusion hides a real source path under `.scratch` | Low | Exclusion is prefix-based on the issue-folder paths, asserted by a core test that a `.scratch` file with code-like content is still excluded and listed as an artifact. |
| The search probe inversion leaves CI red between tasks | High | Task 05 rewrites `search_probe.rs` in the same change as the filter (approved D6 note). |
| Board layout rewrite regresses the 1500 px four-lane probe | Medium | Task 09 keeps the existing probe's intent and adds header-x == cell-x; captures at 1500 and 1180 px. |
| Gate card changes break the held-result path | Medium | Task 14 covers both approve and hold on Run and Changes; `run_question_probe` and `changes_probe` gate the change. |
| The engine diff change alters old runs' displayed diffs | Medium | Task 01 keeps recorded `Base:` as the fallback when no merge base exists; legacy fixtures are tested. |
| Shared-file ordering slips in parallel work | Medium | Ownership list above; only one task per file at a time; integration sweep is Task 17. |

## Verification commands

- Core: `cargo test --locked -p warp-flow-core`
- App: `cargo test --locked -p warp-flow`
- Focused probe: `cargo test --locked -p warp-flow --test <probe>`
- App clippy: `cargo clippy --locked --all-targets -- -D warnings`
- Core clippy: `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings`
- App fmt: `cargo fmt --all --check`
- Core fmt: `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check`
- Build: `cargo build --locked`

(`cargo` is not on the default PATH in the agent shell; prefix with
`PATH="$HOME/.cargo/bin:$PATH"`.)

## Open Questions

None for the plan. The six spec questions were approved as recommended (2026-12-24); any
implementation detail that would change a spec boundary goes back to the user first.
