# Implementation Plan: Repositories — Add, flows and flow detail (Benim)

Source specs: [`SPEC-repositories.md`](../../SPEC-repositories.md) and the module
specs under [`spec/`](../../spec/). Capability map:
[`spec/capability-map-repositories.md`](../../spec/capability-map-repositories.md).

## Overview

Implement the approved Benim Repositories surface in warp-flow with real engine
and store data: Add repository as a page with offline repository facts; multiple
named flows per repository with legacy compatibility; an inline New flow
composer where Warp Agent drafts a validated flow (optionally from an existing
repo flow as example) and only Add writes it; read-only Flow detail with the
existing diagram, loops legend and complete inspector; a flow-scoped editor;
flow choice on New run; and a Repos default view with flow cards. Work follows
the capability map's dependency order using small vertical slices, with one
integration owner for shared UI router files.

## Architecture Decisions

- **D1 — Legacy slot + named files, no manifest/schema change.** Keep
  `Workflow` schema 3 and `<issue>/workflow.toml` as the pin. Existing
  `.flow/workflow.toml` is the legacy/default flow and receives the first flow
  of an empty repo; further flows are `.flow/<id>.toml` with `Workflow.name ==
  id`, `workflow` reserved. Creation is create-if-absent at revision 1. The
  engine (`flow-store`/`flows`) owns all paths, identity and resolution.
- **D2 — Selected flow only while unpinned.** Unpinned resolution is selected →
  legacy default → sole flow → ambiguity refusal; a broken default is an error.
  An explicit selection differing from an existing pin is refused; pins are
  never rewritten. No flow id is added to `run.md`.
- **D3 — Store owns flow summaries.** The scanner exposes per-repo flow
  summaries (id/source/path/revision/graph/steps/gates/problem) and stamps the
  whole flow set. Repos list uses flow counts; gates live on cards/detail.
- **D4 — Offline repository facts.** A new app provider probes local git,
  manifests and README, caches per path with generation safety, and stays out of
  the board door snapshot. No `gh`, network, Warp Station IPC/kit or repo write.
- **D5 — Flow choice pins at New run creation.** New run preselects the
  repository default from the store and pins the chosen graph into the new issue
  folder before `spec.md` last. Host/CLI `--flow` selections work only for
  unpinned issues; the Run page never offers a switch. Created pin survives
  restart and later repository edits.
- **D6 — Authoring is an isolated external session.** Use the existing
  protocol-4 `DoorClient`/external-session sequence and the `docs/flow-example`
  skill content composed into the prompt. The session runs in a temporary draft
  checkout; Flow validates the TOML artifact (parse/validate, enabled step,
  shipped skills, catalog names) and proposes its name to `flow-store`. Only an
  explicit Generate action may `ensure_started`; no new door verb; the target
  repo is unchanged until Add flow.
- **D7 — Shared read-only presentation and flow-scoped editor.** Flow detail
  reuses `ui::graph` and derives loops from `Workflow::edges()`; one shared
  inspector/facts/legend presentation is used by detail and example preview.
  `WorkflowScreen` gains a flow-scoped path/identity; Flow detail has no edit
  controls. `based_on` remains transient.
- **D8 — Benim is the Repos default.** Repos opens the repository flow view;
  Flow detail is a new read-only screen; the editor is reached from detail or
  the Run rail Template. History captures repo, flow and Add-page identity.
  Shared router files (`window.rs`, `detail.rs`, `screens/mod.rs`) have one
  owner per task wave; feature modules build standalone entities/components
  first and integration tasks wire them.
- **D9 — No dependency or protocol growth.** No new crates, no Warp Agent
  changes and no schema change. Use existing kits/theme tokens; new logic is
  pure and unit-tested; tests use fake hosts/doors, never a live agent.

## Task List

### Phase 1 — Foundations

- [x] **Task 01 — Flow-set engine module** (`flow-store`)
  - Acceptance: `layout` provides legacy/named flow paths; a new `flows` module
    validates file-safe unique ids (`workflow` reserved), discovers legacy +
    valid named files with honest problems, resolves default/selected with
    ambiguity/broken refusals, and creates a new flow create-if-absent at
    revision 1 (legacy slot first for an empty repo). Unit tests cover legacy
    only, named only, both, invalid/broken/unrelated files, collisions and
    concurrent create. An ADR records the layout/identity/pin policy. `Workflow`
    schema 3 and existing pinned behavior are unchanged.
  - Verify: `cargo test --locked -p warp-flow-core` ; focused `flows::` tests.
  - Files: `crates/warp-flow-core/src/layout.rs`,
    `crates/warp-flow-core/src/flows.rs` (new),
    `crates/warp-flow-core/src/lib.rs`,
    `docs/adr/0028-multiple-flows-per-repository.md` (new).
  - Depends: none. Can start in parallel with Task 04.

- [x] **Task 02 — Prepare with selected flow** (`flow-store`)
  - Acceptance: `prepare_with_flow`/equivalent resolves an explicit flow for an
    unpinned issue using Task 01; `prepare(issue)` keeps default resolution;
    existing pinned copies always win and a conflicting selection is refused;
    `Prepared` exposes the resolved source flow/path; validation/skill checks stay
    identical. Core tests cover default/selected/ambiguous/broken/pin-refusal.
  - Verify: `cargo test --locked -p warp-flow-core` ; focused prepare tests.
  - Files: `crates/warp-flow-core/src/prepare.rs`,
    `crates/warp-flow-core/src/flows.rs` (shared helpers only if needed).
  - Depends: Task 01.

- [x] **Task 03 — Store flow summaries and cache** (`flow-store`)
  - Acceptance: `RepoView`/snapshot expose flow summaries (id/source/path/
    revision/graph/steps/gates/problem) from `flow-store`; scanning covers named
    flows; cache stamps and run fallback cover the whole flow set while pinned
    reads stay pinned-first; broken flows report problems. Existing `gates`
    consumers stay compiling; the Repos list switch happens in Task 15. Tests
    prove named-file edits invalidate summaries and existing single-flow repos
    are unchanged.
  - Verify: `cargo test --locked -p warp-flow` (store unit tests and current app
    probes stay green); `cargo test --locked -p warp-flow-core`.
  - Files: `src/store/model.rs`, `src/store/scan.rs`, `src/store/reads.rs`,
    `src/store.rs`.
  - Depends: Tasks 01, 02.

- [x] **Task 04 — Repository facts model and parsers** (`repo-facts`)
  - Acceptance: a new `repo_facts` module defines the honest facts model/state
    and pure parsers/inference: remote/owner from HTTPS/SSH URLs, branch and
    sync wording inputs, manifest language/build (Cargo, CMake, package.json,
    go, MSBuild, Gradle, etc., unknown when no marker), last commit, README
    candidate selection/cap, and display-independent facts. Unit tests cover
    the pure cases.
  - Verify: `cargo test --locked -p warp-flow` (focused `repo_facts` unit
    tests); build.
  - Files: `src/repo_facts.rs` (new), `src/lib.rs`.
  - Depends: none. Can run in parallel with Tasks 01–03.

- [x] **Task 05 — Repository facts provider and cache** (`repo-facts`)
  - Acceptance: read-only provider runs local git/filesystem probes off the UI
    thread for any candidate or configured path, resolves git root via existing
    helpers, tolerates non-git folders, caches per path with bounded staleness
    and a generation guard (late results cannot overwrite a new path), reports
    errors/unknowns honestly and never runs `gh`, fetches or network. Tests use
    scratch repos for branch/dirty/ahead/detached/no-commit/README cases, cache
    races and no-write behavior.
  - Verify: `cargo test --locked -p warp-flow --test repo_facts_probe`;
    `cargo test --locked -p warp-flow`.
  - Files: `src/repo_facts.rs`, `tests/repo_facts_probe.rs` (new).
  - Depends: Task 04.

#### Checkpoint A — Foundations
- [x] Core flow-set/prepare tests and app store tests pass; both full test
  packages are green; build, clippy and both fmt checks pass. Root verifies
  before Phase 2.

### Phase 2 — Runs and authoring backend

- [x] **Task 06 — New run flow choice and create-time pin** (`flow-run`)
  - Acceptance: New run lists only the selected repository's flows from the
    store, preselects the default, resets when the repo changes, and shows an
    honest no-flow state. Creating a run with a flow uses `flow-store` to pin
    the validated graph into the new issue folder (`workflow.toml`) before
    `spec.md` last; failure creates nothing and shows an inline error; no-flow
    behavior stays unpinned. Existing sources/attachments/Back behavior stays;
    `new_run_probe` assertions are updated deliberately.
  - Verify: `cargo test --locked -p warp-flow --test new_run_probe`;
    `cargo test --locked -p warp-flow`; `-p warp-flow-core`.
  - Files: `src/ui/new_run.rs`, `src/run_create.rs`, `tests/new_run_probe.rs`.
  - Depends: Tasks 01–03.

- [x] **Task 07 — Host and CLI flow selection** (`flow-run`)
  - Acceptance: Host can start an unpinned issue with an explicit flow via
    Task 02; an existing pin wins and a conflicting selection is refused; resume/
    retry never switches. `warp-flow-cli run --flow <id>` works before/after the
    issue, pins on a real run, prints/resolves without pinning on `--dry-run`,
    refuses unknown/ambiguous/conflicting flows, and keeps no-flag behavior.
    Tests cover host and CLI.
  - Verify: `cargo test --locked -p warp-flow --test host_probe`;
    `cargo test --locked -p warp-flow`; core suite.
  - Files: `src/host.rs`, `src/bin/warp-flow-cli.rs`, `tests/host_probe.rs`.
  - Depends: Tasks 02, 03 (flow selection data).

- [x] **Task 08 — Authoring core draft module** (`agent-author`)
  - Acceptance: new `warp-flow-core::author` types compose a prompt from the
    embedded `docs/flow-example` skill/guide, target repo/flow context, optional
    example TOML label and catalog choices; an artifact parser validates TOML,
    schema/validation, at least one enabled step, shipped skills and catalog
    harness/model/effort, delegating name/id checks to `flow-store` rules and
    never trusting the model revision; a session wrapper drives the existing
    protocol-4 external session in the established order, interrupts on cancel/
    timeout, and never calls `ensure_started`, `run-prompt`, GUI or adoption
    verbs. Unit and fake-door tests cover the contract/order/failures. ADR
    records the authoring boundary.
  - Verify: `cargo test --locked -p warp-flow-core` (author unit/probe tests).
  - Files: `crates/warp-flow-core/src/author.rs` (new),
    `crates/warp-flow-core/src/lib.rs`,
    `crates/warp-flow-core/tests/author_probe.rs` (new),
    `docs/adr/0029-warp-agent-flow-authoring.md` (new).
  - Depends: Task 01 (flow id rules). Can run in parallel with Tasks 06–07.

- [x] **Task 09 — Authoring host and isolated draft worker** (`agent-author`)
  - Acceptance: a background authoring worker runs off the UI thread for an
    explicit Generate only, may call the shared `ensure_started` there (never in
    UI/render/catalog/watch paths), creates an isolated temporary draft checkout
    seeded from the repo/current `.flow/` outside the target tree, performs the
    session, returns the validated `Workflow`, and cancels/interrupts/cleans up
    on success/error/cancel/quit. Target working tree and `.flow/` hashes are
    unchanged; one draft per repo; no GUI; source-scan/forbidden-verb probes are
    updated intentionally. Tests use fake door/CLI.
  - Verify: `cargo test --locked -p warp-flow --test flow_author_probe`;
    existing `client_autostart_probe`/`host_probe`; both suites.
  - Files: `src/author_host.rs` (new), `src/app.rs`, `src/lib.rs`,
    `tests/flow_author_probe.rs` (new), and any source-scan probe that enumerates
    ensure callers.
  - Depends: Task 08.

#### Checkpoint B — Runs and authoring backend
- [x] New run pin, Host/CLI selection and authoring core/host pass with fake
  doors; target no-write/cleanup invariants proven; both full suites, clippy and
  fmt pass. Root verifies before Phase 3.

### Phase 3 — Feature components (standalone, before routing)

- [x] **Task 10 — Add repository page component** (`repos-add`)
  - Acceptance: a `repos_add` component/state renders the Add page (path input,
    validation, facts-panel loading/ready/error via `repo-facts`, non-git note,
    Enter/Cancel/Add actions, selectors/a11y). Pure validation helpers cover
    empty/missing/duplicate/non-git; the component does not mutate settings or
    touch files yet, and has no routing dependency.
  - Verify: `cargo test --locked -p warp-flow` focused unit tests; build.
  - Files: `src/ui/repos_add.rs` (new), `src/ui/mod.rs`.
  - Depends: Tasks 04, 05.

- [x] **Task 11 — Flow detail presentation and screen** (`flow-views`)
  - Acceptance: shared read-only presentation (diagram via existing `ui::graph`,
    loops legend from all declared `Workflow::edges()`, complete read-only step
    facts, flow facts) plus a Flow detail entity usable in a standalone probe.
    Node selection updates the inspector; no edit/save controls; broken/missing
    flows show an honest error; preview selector prefix supported; selection
    survives an unchanged refresh. Tests cover 12-/15-step flows and all fields.
  - Verify: `cargo test --locked -p warp-flow --test flow_detail_probe` new
    probe (or unit + probe); both suites.
  - Files: `src/ui/flow_detail.rs` (new), `src/ui/flow_facts.rs` (new),
    `src/ui/mod.rs`, `tests/flow_detail_probe.rs` (new).
  - Depends: Task 03. Can run in parallel with Task 12.

- [x] **Task 12 — Flow-scoped editor** (`flow-views`)
  - Acceptance: `WorkflowScreen` has a flow-scoped show/load/save entry point
    using `flow-store` identity/path; same-open/reload guards include flow
    id/path; dirty, revision-append, external-change and broken-file rules are
    preserved; `show_repository` resolves the default flow; header/facts name
    the flow. New named-flow tests plus existing workflow tests pass.
  - Verify: `cargo test --locked -p warp-flow --test workflow_probe`; both
    suites.
  - Files: `src/ui/screens/workflow.rs`,
    `src/ui/screens/workflow/render.rs`, `tests/workflow_probe.rs`.
  - Depends: Task 03. Can run in parallel with Task 11.

- [x] **Task 13 — Example workflow picker and preview** (`flow-compose`)
  - Acceptance: inline compose module holds an optional example picker listing
    valid flows from all scanned repos grouped by repo (current first), labelled
    `repo / flow` with steps/gates, `None`, and View; View opens the read-only
    `flow-views` presentation with a preview selector prefix; Use as
    example/None updates the transient Based-on label; no skill/template or
    built-in example entry; broken flows omitted. Unit/probe tests cover the
    dataset, grouping, preview node selection and no fixture flows.
  - Verify: `cargo test --locked -p warp-flow --test flow_compose_probe`
    (focused picker cases); build.
  - Files: `src/ui/flow_compose.rs` (new), `src/ui/mod.rs`,
    `tests/flow_compose_probe.rs` (new).
  - Depends: Tasks 03, 11.

- [x] **Task 14 — Draft generation and Add flow** (`flow-compose`)
  - Acceptance: compose prompt is required; Generate invokes the authoring host
    (via injectable/fake host in tests), shows progress/cancel, accepts only a
    validated draft, renders the draft card (name, steps/gates, chain, transient
    Based on, Add flow, Discard), adds through `flow-store` create-if-absent
    (legacy slot first; named file; revision 1), closes/refreshes on success and
    keeps the draft on errors. Discard/Cancel/leave cancel the session/drop the
    draft; target repo is untouched on all non-Add paths; one draft at a time;
    no transcript/fixture shown as a flow.
  - Verify: `cargo test --locked -p warp-flow --test flow_compose_probe`;
    `cargo test --locked -p warp-flow`.
  - Files: `src/ui/flow_compose.rs`, `tests/flow_compose_probe.rs`.
  - Depends: Tasks 09, 13.

- [x] **Task 15 — Repository flow view and list counts** (`repos-flows`)
  - Acceptance: a `repo_flows` view renders repository head/facts strip
    (`repo-facts`, README expanded when no flows), flow cards from the store
    (name, steps/gates, chain, problem state, click callback), inline compose
    placement with New flow, and auto-open compose for a no-flow repo. Repos list
    header/rows use flow counts from `flow-store` instead of singular gates;
    transient composer state survives unchanged refreshes; broken/empty states
    are honest. Component-level tests; no router changes yet.
  - Verify: `cargo test --locked -p warp-flow --test repos_flows_probe`
    (component cases); both suites.
  - Files: `src/ui/repo_flows.rs` (new), `src/ui/repos.rs`, `src/ui/mod.rs`,
    `tests/repos_flows_probe.rs` (new).
  - Depends: Tasks 03, 05, 11, 13, 14.

#### Checkpoint C — Feature components
- [x] All feature components compile and their focused probes pass; existing
  app and core suites, clippy and both fmt checks pass. Root verifies before
  routing integration.

### Phase 4 — Integration

- [x] **Task 16 — Benim Repos route and Flow detail hand-off** (`repos-flows`)
  - Acceptance: Repos opens the repository flow view by default (not the
    editor); selecting a repo (list/board) shows it; flow cards route to Flow
    detail and Back returns; Flow detail's "Open in workflow editor" opens the
    flow-scoped editor for the selected flow and returns correctly; Repos list
    flow counts are visible; routing CSS/probes use new selectors. Update
    `screens_probe`/`board_probe`/`repo_refresh_probe` expectations
    deliberately; existing runs/Settings unaffected.
  - Verify: `cargo test --locked -p warp-flow --test repos_flows_probe`;
    `--test screens_probe`; `--test board_probe`; both suites.
  - Files: `src/ui/window.rs`, `src/ui/detail.rs`, `src/ui/screens/mod.rs`,
    `tests/repos_flows_probe.rs`, `tests/screens_probe.rs`,
    `tests/board_probe.rs`.
  - Depends: Tasks 11, 12, 15.

- [x] **Task 17 — Add repository route and entry** (`repos-add`)
  - Acceptance: list `+` and the zero-repo empty state open the Add repository
    page; old popover/state gone; Back/Cancel/Escape history works; add uses
    existing settings/path/dedupe rules, clears/closes, selects the new repo and
    lands on the flow view (visible from Task 16); facts preview uses
    `repo-facts`; Ctrl-K cannot steal its focus; non-git note and error recovery
    work. Probes cover zero/multiple repos, add persistence and existing add
    tests; update affected history/status expectations.
  - Verify: `cargo test --locked -p warp-flow --test repos_add_probe`;
    `--test repo_refresh_probe`; both suites.
  - Files: `src/ui/window.rs`, `src/ui/repos.rs`, `src/ui/detail.rs`,
    `tests/repos_add_probe.rs` (new), `tests/repo_refresh_probe.rs`.
  - Depends: Tasks 10, 16.

- [x] **Task 18 — Template hand-off, history and refresh integration**
  (`repos-flows`)
  - Acceptance: Run rail Template opens the editor for the run's matching repo
    flow or default (legacy behavior preserved) and Back restores the run;
    ViewSnapshot/history restores Add page, repository, Flow detail and editor
    correctly (Back/Alt←); scan refresh preserves composer/draft/prompt/
    example/selected step; Ctrl-K guards composer and Add page; deleting/broken
    flow while open degrades honestly; no stale selection. Update
    `run_workspace_probe`, `history_probe`, `status_probe`, `search_probe`,
    `repos_flows_probe`; no unrelated Runs behavior changes.
  - Verify: `cargo test --locked -p warp-flow --test run_workspace_probe`;
    `--test history_probe`; `--test status_probe`; `--test search_probe`;
    `--test repos_flows_probe`; both suites.
  - Files: `src/ui/window.rs`, `src/ui/screens/mod.rs`,
    `tests/run_workspace_probe.rs`, `tests/history_probe.rs`,
    `tests/status_probe.rs`, `tests/search_probe.rs`,
    `tests/repos_flows_probe.rs`.
  - Depends: Tasks 16, 17.

- [x] **Task 19 — Regression probe sweep** (`all modules`)
  - Acceptance: every existing probe whose assumption changed is updated to the
    new contract (not weakened): board repository navigation, workflow editor
    tests, list layout, run workspace Template/Back, repo refresh, history/
    status, source-scan probes allowing authoring ensure only in the host/CLI
    and forbidden verbs; no stale `Screen::Workflow` default expectations.
    Document any intentional behavior change in the specs. Full app probe range
    run.
  - Verify: `cargo test --locked -p warp-flow`; `cargo test --locked -p
    warp-flow-core`; focused probes as needed.
  - Files: `tests/board_reveal_probe.rs` / any remaining failing probe files
    (`tests/list_layout_probe.rs`, `tests/workflow_probe.rs`, etc.);
    `tests/*` only unless a production bug is found.
  - Depends: Tasks 16–18.

- [x] **Task 20 — Final verification and close-out** (`all modules`)
  - Acceptance: both full suites, both clippy commands and both fmt checks pass;
    manual visual pass at 1500×960 and ≤1180 px covers Add page, facts strip,
    cards, compose/example preview, Flow detail and flow-scoped editor; update
    `README.md`/`AGENTS.md`/GLOSSARY and the flow-example docs where behavior
    changed (multi-flow layout, authoring ensure boundary, flow counts); mark
    `SPEC-repositories.md` and each module spec implemented (or record exact
    deviations) and keep `Out of Scope` accurate. No prototype fixtures/network/
    live-agent calls in the shipped paths.
  - Verify: `cargo build --locked`; `cargo test --locked -p warp-flow`;
    `cargo test --locked -p warp-flow-core`;
    `cargo clippy --locked --all-targets -- -D warnings`;
    `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings`;
    `cargo fmt --all --check`;
    `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check`;
    manual app pass.
  - Files: `README.md`, `AGENTS.md` (if the ensure boundary needs updating),
    `SPEC-repositories.md`, `spec/SPEC-*.md` (status/close-out),
    `spec/capability-map-repositories.md` (status notes), docs/ADR.
  - Depends: Task 19.

#### Checkpoint D — Integration
- [x] Repos default, Add page, Flow detail, editor hand-off, Template/Back,
  history/search and refresh behavior are wired and covered; both suites, clippy
  and fmt green. Manual check at 1500×960 and ≤1180 px.

#### Checkpoint Complete
- [x] All tasks checked; both test packages, both clippy commands and both fmt
  checks pass; specs/docs updated; no prototype/network/live-agent paths.

## Parallelization and ownership

- **Safe parallel starts:** Task 01 and Task 04 touch disjoint trees; after
  Task 02, Tasks 06/07 can run alongside Task 08; Tasks 10/11/12 are disjoint
  component files; Task 13 needs Task 11 only.
- **Sequential integration:** `src/ui/window.rs`, `src/ui/detail.rs`,
  `src/ui/screens/mod.rs`, `src/ui/mod.rs`, `src/store/*` and shared probes
  have one writer at a time. Feature subagents add new files and module-owned
  changes; the root (or a named integration owner) wires shared router files
  in Tasks 16–18. Do not let two agents edit the same shared file.
- **Module ownership:** each task follows its module spec; a subagent implements
  one task in its own scope and reports verification. Tasks 01–09 touch the
  engine/store/host; Tasks 10–15 build standalone feature components; Tasks
  16–20 integrate and verify.
- **TDD/incremental rule:** each task starts by adding/updating the focused test
  that describes its acceptance, then the smallest implementation, then runs
  the focused probe plus the full suites at checkpoints.

## Risks and Mitigations

| Risk | Impact | Mitigation |
|---|---|---|
| Legacy `.flow/workflow.toml` repos or pinned runs change behavior | High | Tasks 01–03 keep legacy-first resolution and pinned-first reads; explicit tests for legacy-only and pin refusal; no migration. |
| Flow collision/concurrent create corrupts a file | High | Engine create-if-absent, atomic writes, revision 1, collision tests; UI never builds paths. |
| Authoring agent writes the target repo or leaks a session | High | Isolated temp checkout, target hash assertion, interrupt/timeout/quit cleanup, explicit ensure only; fail-closed errors. |
| Authoring depends on manual skill/catalog state | Medium | Embed `docs/flow-example` in prompt; catalog validation; named errors; fake-door tests; no skill picker. |
| Repository facts slow/wrong or introduce network | Medium | Off-thread provider with bounded cache/generation guard; offline only; unknown states; tests for path races and no writes. |
| Repos routing/history regression in shared `window.rs` | High | Component work first; Tasks 16–18 single integration owner; update probes deliberately; Back/Alt←/Template tests. |
| Flow detail duplicates editor state or omits fields | Medium | Shared read-only wording, `Workflow::edges()` legend, standalone probes for every field; no editor state reuse. |
| GPUI probe brittleness/long runs | Medium | Standalone `ScreenHost`/component probes, fake host/door; focused commands during work and full suites at checkpoints. |
| Scope creep (rename/delete, `based_on`, Station/GitHub) | Medium | Out-of-scope lists in specs; ask first before schema/door/Warp Agent changes. |

## Verification commands

- Core: `cargo test --locked -p warp-flow-core`
- App: `cargo test --locked -p warp-flow`
- Focused probe: `cargo test --locked -p warp-flow --test <probe>`
- App clippy: `cargo clippy --locked --all-targets -- -D warnings`
- Core clippy: `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings`
- App fmt: `cargo fmt --all --check`
- Core fmt: `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check`
- Build: `cargo build --locked`

## Open Questions

None for the plan. The approved specs settle the user-facing decisions; any
implementation detail that would change a spec boundary goes back to the user
first.
