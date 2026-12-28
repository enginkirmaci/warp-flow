# Spec: Repositories — Add, flows and flow detail (Benim) — V1

Status: implemented  
Date: 2026-12-21  
Design source: OpenDesign project `warp-flow` (project id `workflow`) — the
**Benim** concept plus the round-3 repository facts, workflow diagram and
repo/flow example picker.

This is a new initiative, unrelated to the Runs redesign described in
[`SPEC.md`](SPEC.md), which stays unchanged and authoritative for Runs. The
approved capability map and build order are in
[`spec/capability-map-repositories.md`](spec/capability-map-repositories.md).
Each module has its own spec under `spec/`.

## Objective

Bring the Benim Repositories experience into the real warp-flow desktop app,
backed by real engine and store data rather than prototype fixtures:

- **Add repository** is a page with the repository's real facts — branch,
  working tree, sync, remote/owner, language/build, last commit and README —
  previewed before and after adding.
- A repository view lists its **flows as cards**. **New flow** opens an inline
  composer; Warp Agent drafts a flow from a description, optionally using an
  already-existing workflow from any configured repository as the example, and
  the user adds or discards the validated draft.
- A flow card opens the **flow-scoped flow editor** directly, with the
  existing flow diagram, a loops legend and a complete step inspector (the
  separate routed read-only Flow detail page was removed; its read-only body
  remains as the example preview). The editor remains the place to edit a
  flow and is opened for that flow.
- A repository can hold **multiple named flows**; runs choose a flow before
  pinning, while existing single-flow repositories, pinned runs and the
  engine's durable markdown protocol keep working.

Target user: the developer who adds repositories and authors, inspects and runs
their workflows in warp-flow.

Success is behaviour a person can use: every displayed repository fact, flow
card and diagram comes from the repository or engine; no prototype fixture data
or fake Agent response ships; the target repository is untouched while a draft
is being generated; and existing `.flow/workflow.toml` repos and pinned runs
behave as before.

## Scope Decisions (approved 2026-12-21)

- **Only the Benim surface** is implemented in the app; the other OpenDesign
  directions remain prototypes.
- **Multiple flows per repository:** keep the `Workflow` schema 3 and the
  pinned-copy protocol. Existing `.flow/workflow.toml` is untouched and is the
  default flow; the first flow of a fresh repository writes that legacy path;
  additional flows live at `.flow/<id>.toml` with `Workflow.name == id`. No
  manifest. Flow ids and names are validated in the engine; collisions and the
  reserved `workflow` id are refused. An explicit flow is resolved only while an
  issue is unpinned; a pinned `<issue>/workflow.toml` always wins.
- **Run selection is in scope.** New run offers a flow choice for the selected
  repository before pinning; Host and CLI accept a flow selection; a pinned run
  can never be switched to another flow.
- **Repository facts are offline and Flow-local:** local git probes, root
  manifest language/build detection and README reads; no `gh`, network, Warp
  Station IPC or shared Warp Station kit in this increment. Fields that cannot
  be determined are shown as unknown, never invented.
- **`based_on` is not persisted in V1.** "Based on repo / flow" appears on the
  draft/preview and in the example picker; flow files remain schema 3.
- **Authoring shape:** existing protocol-4 Warp Agent external session; the
  `docs/flow-example` skill content composed into the prompt (no manual
  `~/.agents/skills` install required); isolated temporary draft checkout; the
  catalog's default harness/model (no model picker); no new Warp Agent verb or
  door schema change. The target working tree and `.flow/` are untouched until
  the user presses **Add flow**.
- **Examples:** the picker lists flows from scanned repositories and names both
  repository and flow (`repo / flow`), with a diagram preview. The built-in
  `warp-flow-example-flow` example is never a selectable entry; it stays the
  Agent's fallback.
- **Editing:** A flow card opens the existing `WorkflowScreen` scoped to the
  selected flow, which keeps its revision, dirty and broken-file rules. The
  shared read-only body is used by the example preview, not a routed page.
- **Spec placement:** root `SPEC.md` (Runs) and its map remain; this umbrella is
  `SPEC-repositories.md`; module specs are `spec/SPEC-<module>.md`.

## Scope

Modules (dependency order; each linked spec is authoritative for its own
behaviour, boundaries and success criteria):

1. [`flow-store`](spec/SPEC-flow-store.md) — multi-flow engine and store
   foundation, resolution, pinning, store flow summaries, cache.
2. [`repo-facts`](spec/SPEC-repo-facts.md) — repository facts contract and
   offline provider.
3. [`flow-run`](spec/SPEC-flow-run.md) — New run flow picker, Host selection
   and pinning, CLI `--flow`.
4. [`repos-add`](spec/SPEC-repos-add.md) — Add repository page and list entry.
5. [`agent-author`](spec/SPEC-agent-author.md) — Warp Agent draft session,
   prompt, isolated checkout, artifact validation and worker lifecycle.
6. [`flow-views`](spec/SPEC-flow-views.md) — shared read-only flow body
   (example preview) and the flow-scoped editor.
7. [`flow-compose`](spec/SPEC-flow-compose.md) — inline New flow, example
   picker/preview and draft card.
8. [`repos-flows`](spec/SPEC-repos-flows.md) — Benim repository surface and
   integration.

### In scope

- Repositories list entry for adding a repository; Add repository page reachable
  with zero or more repositories; repository facts strip on the repository
  flow view (the README is read on the Add page, not painted on the flow
  view); flow cards and inline New flow/draft; repository flow count in the list.
- Multiple named flows per repository, their durable files, validation and flow
  choice for runs; legacy single-flow compatibility.
- Shared read-only flow body (diagram, loops legend, inspector, flow facts) as
  the example preview, and flow-scoped editing through the existing editor.
- Warp Agent flow drafting from a prompt with optional existing-workflow
  example, preview and Add/Discard, with no target-repository write before Add.
- Existing workflows selectable as examples; no skill/template picker and no
  built-in example entry.
- Intentional updates to existing probes/routes whose assumptions change.

### Out of Scope (Deferred)

- A shared Warp Station repository-facts kit or Station IPC; GitHub-only fields
  (`gh` owner/topics/license/created) and any network call in V1.
- Durable `based_on` metadata or a flow manifest. Flow rename, delete,
  duplicate, export and import were out of scope for V1 and were added later
  in the flow lifecycle (Repos card menu and `warp-flow-cli flow`).
- In-place editing in the read-only preview body, a flow picker on the run page, or run
  scheduling/board redesign beyond the New run flow choice.
- Authoring that answers agent questions/permission asks interactively,
  persisted drafts across restart, or multi-draft concurrency in one repo.
- The other OpenDesign concepts (Raf, Sekme, Pencere, Komut, Atölye, Sohbet,
  Kitaplık); they stay prototypes.
- A generic Warp Agent artifact/deliverable protocol or new door verbs.

## Tech Stack

Rust 2024 edition; GPUI 0.3 with `gpui-kit` 1.0; `warpui-kit-core` fields,
controls and shell primitives; `warpui-kit-markdown` for README/flow content;
existing `warp-flow-core` (no UI, no model client, no network of its own) and
`warpui-kit-platform` for app paths/agent start; the existing protocol-4
`DoorClient`/`DoorHarness` in `warp-flow-core::door`; git CLI helpers through
the existing worktree/platform code. No new crate, GitHub client, database or
HTTP service. Any new dependency is an Ask-First boundary.

## Commands

- Build: `cargo build --locked`
- App tests and probes: `cargo test --locked -p warp-flow`
- Engine tests (path dependency, always run too):
  `cargo test --locked -p warp-flow-core`
- Focused probes: `cargo test --locked -p warp-flow --test <probe>`
- Lint: `cargo clippy --locked --all-targets -- -D warnings` and the core
  crate's clippy pass (`--manifest-path crates/warp-flow-core/Cargo.toml`)
- Format: `cargo fmt --all --check` and the core crate's `cargo fmt --check`
- Run locally: `cargo run --locked -- --repo <path>` (repeat `--repo` per
  repository)

A green `cargo test --locked` alone is not enough: the engine's tests and
clippy/fmt passes are required before a module is done.

## Project Structure

```
crates/warp-flow-core/src/layout.rs       flow paths: legacy, named, pinned
crates/warp-flow-core/src/flows.rs        (new) flow-set identity, listing,
                                          default/selection, create-if-absent
crates/warp-flow-core/src/graph.rs        Workflow schema 3 + validation
crates/warp-flow-core/src/prepare.rs      selected flow resolution + pinning
crates/warp-flow-core/src/author.rs       (new) draft prompt, artifact parsing,
                                          validation and session wrapper
crates/warp-flow-core/src/door.rs         existing protocol-4 client
src/store/model.rs, scan.rs, reads.rs     flow summaries/facts caches/snapshots
src/repo_facts.rs                         (new) offline repository facts
src/host.rs                               run flow selection + authoring worker
src/run_create.rs                         create-time flow pin (with flow-run)
src/bin/warp-flow-cli.rs                  run --flow
src/ui/repos.rs                           repository list and add entry
src/ui/repos_add.rs                       (new) Add repository page
src/ui/repo_flows.rs                      (new) Benim repository/flow cards
src/ui/flow_detail.rs                     (new) shared read-only flow body
src/ui/flow_compose.rs                    (new) inline New flow/draft/example UI
src/ui/screens/workflow.rs (+render/fields) flow-scoped editor
src/ui/window.rs, detail.rs, screens/     routing, history, screen integration
src/ui/graph.rs, graph/                   existing pure diagram renderer
tests/*_probe.rs                          screen, store and lifecycle probes
docs/adr/                                 multi-flow + authoring decisions
```

Exact file names are assigned in the Plan phase; module specs list ownership.
Shared integration files (`src/ui/window.rs`, `src/ui/detail.rs`,
`src/ui/screens/mod.rs`, `src/ui/mod.rs`, `src/store/model.rs`,
`src/store/scan.rs`, `src/store.rs`, `Cargo.toml`, `Cargo.lock`) have one
integration owner per landing wave. Feature modules add new files and their own
changes; they do not race on shared router files.

## Code Style

Use existing kits and theme tokens; add a control only when no kit primitive or
existing app piece expresses it, then compose it from kit primitives. Keep pure
logic in pure, unit-tested modules; views render loaded state and call
Host/window methods. Background I/O belongs to workers or state transitions,
never to a render path.

```rust
// Engine code owns flow identity and paths; a UI view never builds `.flow` paths.
pub fn flow_path(repo_root: &Path, flow: &FlowRef) -> PathBuf {
    match flow {
        FlowRef::Legacy => layout::workflow_file(repo_root),
        FlowRef::Named(id) => layout::named_flow_file(repo_root, id),
    }
}

// A validated draft is a parsed Workflow, never prose taken from a transcript.
pub fn accept_draft(toml: &str) -> Result<Workflow, DraftError> {
    let graph = Workflow::parse(toml)?;
    graph.validate()?;
    if graph.steps.iter().all(|step| !step.enabled) {
        return Err(DraftError::NoEnabledStep);
    }
    Ok(graph)
}
```

- `pub(crate)` for app internals; small pure helpers; explicit error strings
  that say what failed and what to do next; no `unwrap`/`expect` in render.
- New source files carry the `//!` module comment explaining the contract;
  comments state invariants and reasons.
- Every interactive element is keyboard reachable, has an accessible name and a
  `flow-…` debug selector. Give the example preview, compose, add and editor states
  distinct selector prefixes so probes cannot confuse them.
- Engine decisions are documented in ADRs when they change a durable contract
  (multi-flow layout, selection/pinning, authoring artifact).
- Reuse the existing diagram renderer; do not duplicate graph layout or step
  wording in new views. Read-only inspector fields and loop legend wording have
  one shared source for detail and preview.

## Testing Strategy

- **Engine (`warp-flow-core`):** unit tests for flow-set paths/identity,
  default and selected-flow resolution, create-if-absent and collisions,
  pin precedence/refusal, and authoring prompt/artifact validation. Core probes
  with a fake protocol-4 door prove subscribe-before-create, no `run-prompt`,
  no GUI launch, interrupt/cleanup and no ensure in passive paths.
- **App model:** pure tests for repository facts (scratch git repos with Cargo,
  CMake, no remote, missing README, dirty/sync states), flow summaries and cache
  stamps, create-time flow pin, and the example-picker data set.
- **UI probes:** headless GPUI probes for Add repository (including zero
  repositories), repository facts strip, flow cards, inline New flow/draft,
  example picker and preview, Add/Discard, the shared read-only preview body
  (diagram node selection, loops legend, every inspector field, no editor
  controls), flow-scoped editor,
  New run flow choice and Back/history/search focus. Update probes whose
  assumptions change (`workflow_probe`, `screens_probe`, `repo_refresh_probe`,
  `new_run_probe`, `host_probe`, `board_probe`, `run_workspace_probe`) rather
  than weakening them.
- **Authoring:** fake-door/fake-CLI tests for explicit ensure, session ordering,
  timeout/cancel/quit cleanup, and a hash of the target working tree + `.flow/`
  before and after drafting and cancelling; Add is the only path that writes the
  selected flow. No live Warp Agent or real model is required.
- **Manual check:** run the app at 1500×960 and below 1180 px; check the Add
  page, facts strip, flow cards, inline draft, example preview and
  flow-scoped editor against the Benim screenshots.
- **Verification gate:** both test suites, both clippy commands and both fmt
  checks pass before a module is marked done. A probe must assert real engine
  files/results, not only painted labels.

## Boundaries

- **Always:** preserve the engine's durable markdown protocol and pinned-copy
  authority; keep legacy `.flow/workflow.toml` repos byte-compatible; route
  flow creation/edit/write through the engine (no direct `.flow` writes from a
  view); keep the target repository untouched until Add flow; keep passive
  reads passive and background I/O off the UI thread; use kits/theme tokens and
  accessible debug selectors; update probe expectations when behaviour changes;
  document durable decisions in ADRs.
- **Ask first:** adding dependencies beyond existing kits; changing the
  `Workflow` schema or door protocol/wire schema; adding a Warp Agent verb or
  modifying the `warp-flow-example-flow` skill contract or Warp Agent repo;
  persisting `based_on`, a manifest or a new issue-folder record; changing the
  default-flow or pinning policy beyond this spec; touching Runs/Settings/About
  surfaces other than the New run flow choice and existing Open flow hand-off.
- **Never:** let an Agent draft write the target working tree or `.flow/` before
  Add; let a model's prose decide flow validity (parse and validate a TOML
  artifact); start Warp Agent in a passive path, render path or GUI; use
  `run-prompt`, durable runs, adoption, auto-approval or auto-allow for Flow
  sessions; simulate engine transitions in a view; remove a flow/pin or switch
  an already pinned flow; relax the dirty-tree refusal, merge barrier, cleanup
  order or yes/no approval rules; fabricate repository facts, commit SHAs,
  flow contents, durations or Agent results; commit secrets; add a database.

## Success Criteria

1. The Repositories list `+` and the empty state open an **Add repository**
   page even with zero repositories. It validates the folder, previews real
   repository facts, adds through settings, and lands on the repository view;
   the old add popover is gone. Non-git folders keep the existing note/accept
   behaviour and no folder is created or modified.
2. The repository view shows its facts strip and its **flow cards** from the
   store. `New flow` opens the inline composer above the cards; the draft is a
   validated Warp Agent TOML artifact shown with its graph; `Add flow` writes
   exactly one new flow (first flow in `.flow/workflow.toml`, then
   `.flow/<id>.toml`), `Discard`/cancel leaves the target untouched. The target
   working tree and `.flow/` hash the same before and after drafting/cancelling.
3. The example picker lists workflows from every configured repository as
   `repo / flow`, with a diagram preview; selecting one is shown on the draft as
   "Based on repo / flow"; no skill/template picker, no built-in
   `warp-flow-example-flow` entry, and no `based_on` field is written to a flow.
4. A flow card opens the existing editor on that flow and saves it to the
   right file with existing revision/dirty/broken-file rules. The shared
   read-only body (example preview) draws the flow diagram, matches every
   declared edge in the Loops legend, shows the complete read-only step
   inspector and flow facts, has no edit/save controls, and handles
   missing/broken flows with an honest error.
5. New run offers only the selected repository's flows and preselects the
   default; the chosen flow is validated and pinned into the new issue folder
   during creation (before `spec.md` last), so the run cannot drift; a pinned
   run is never offered a switch; CLI `--flow` resolves and pins an unpinned
   run without breaking the no-flag legacy behaviour; `--dry-run` never pins.
6. Existing single-flow repositories keep loading, editing and running
   `.flow/workflow.toml`; old pinned runs read only their pinned copy; both
   test suites, both clippy and both fmt checks pass; no prototype fixtures,
   live model calls or network calls are in the shipped path.

## Capability Map and Module Specs

Map: [`spec/capability-map-repositories.md`](spec/capability-map-repositories.md)
(approved 2026-12-21). Build order:
`flow-store` ∥ `repo-facts` → `flow-run`, `repos-add`, `agent-author`,
`flow-views` → `flow-compose` → `repos-flows`.

1. [`spec/SPEC-flow-store.md`](spec/SPEC-flow-store.md)
2. [`spec/SPEC-repo-facts.md`](spec/SPEC-repo-facts.md)
3. [`spec/SPEC-flow-run.md`](spec/SPEC-flow-run.md)
4. [`spec/SPEC-repos-add.md`](spec/SPEC-repos-add.md)
5. [`spec/SPEC-agent-author.md`](spec/SPEC-agent-author.md)
6. [`spec/SPEC-flow-views.md`](spec/SPEC-flow-views.md)
7. [`spec/SPEC-flow-compose.md`](spec/SPEC-flow-compose.md)
8. [`spec/SPEC-repos-flows.md`](spec/SPEC-repos-flows.md)

## Open Questions

None at the umbrella level. The five questions from the capability map were
resolved on approval (spec placement, `flow-run` in scope, offline local facts,
transient `based_on`, authoring isolation and skill embedding). Module specs
record their implementation decisions; anything not required there is out of
scope for V1.
