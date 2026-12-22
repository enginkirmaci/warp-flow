# Capability Map: Repositories — Add, flows and flow detail (Benim)

Status: approved (2026-12-21) — all eight modules implemented
Source design: OpenDesign project `warp-flow` (id `workflow`), concept **Benim**
— Kitaplık's Add repository page, flow cards and flow detail with Raf's inline
New flow and draft; plus the round-3 repository facts, workflow diagram and
repo/flow example picker.

The existing root [`../SPEC.md`](../SPEC.md) and
[`capability-map.md`](capability-map.md) cover the Runs section redesign and
stay untouched. This map is the Phase 0 gate for the new, unrelated initiative.
The user approved this map on 2026-12-21; the refinements agreed at approval are
recorded below before any module spec was written.

## Module map

| Module id | Responsibility | Depends on |
|---|---|---|
| `flow-store` | Engine + store foundation for multiple flows per repository: legacy `.flow/workflow.toml` is the default/first flow, additional flows live at `.flow/<id>.toml`; flow enumeration, name/id rules, create-if-absent, read/validate/save per flow, per-flow revisions; default/selected-flow resolution in preparation and pinning (pinned `<issue>/workflow.toml` stays authoritative); flow summaries and cache stamping in the app store. No UI. | — |
| `repo-facts` | Repository facts provider and contract reused by the Add page and the repository view: branch, working tree, sync, remote/owner, language/build, last commit and README, with honest loading/missing/error states and caching. Offline Flow-local probes first (git, manifests, README). | — |
| `flow-run` | Make the new flow set usable by runs: flow picker on the New run page (pre-pin only), Host start/pin pass-through, CLI `--flow`, and refusal to switch an already pinned flow. | `flow-store` |
| `repos-add` | Add repository as a page in the detail pane: the list `+` and the empty state open it; folder field and validation, live repository facts preview, Add writes settings and lands on the repository view. Replaces the add popover. | `repo-facts` |
| `agent-author` | Warp Agent flow authoring backend: core prompt composition using the existing `warp-flow-example-flow` skill and the optional existing workflow as example; external protocol-4 session (the host is started only on an explicit Draft action); isolated temporary draft checkout; parse/validate the TOML artifact; background worker with progress, cancel, timeout and cleanup. The real repository is untouched until Add. No UI. | `flow-store` |
| `flow-views` | Flow-level views: the shared read-only flow body (existing `ui::graph` diagram, loops legend from `Workflow::edges()`, complete read-only step inspector, flow facts; used by the example preview) and the flow-scoped workflow editor opened directly from a flow card (load/reload/save a named flow). | `flow-store` |
| `flow-compose` | Benim's inline New flow and draft UI inside the repository view: prompt, existing-workflow example picker across repositories (`repo / flow`) with View preview, Warp Agent draft card, Add flow / Discard; writes the new flow through `flow-store`. No skill or built-in example picker. Reuses `flow-views` for the preview. | `flow-store`, `agent-author`, `flow-views` |
| `repos-flows` | Benim's Repositories surface and integration: repository facts strip, flow cards, inline compose placement, card → flow detail, routing/history/Back, search-focus handling; integrates `repos-add`, `repo-facts`, `flow-compose` and `flow-views`. Single owner of shared shell files for the landing waves. | `repos-add`, `repo-facts`, `flow-compose`, `flow-views` |

Build order:

1. `flow-store` and `repo-facts` in parallel (engine/core-flow tree vs. new
   facts-provider tree; shared `src/store` files have one integration owner).
2. After their contracts land: `repos-add`, `flow-views`, `agent-author` and
   `flow-run` in parallel.
3. `flow-compose` once `agent-author` and `flow-views` are stable.
4. `repos-flows` integration and full probes last; it may start its shell
   against the agreed contracts while the last modules land, but it owns the
   final `window.rs` / `detail.rs` / `screens/mod.rs` wiring.

## Proposed scope decisions (for review)

- **Only the Benim surface** is built in the app; the other OpenDesign
  directions (Raf, Sekme, Pencere, Komut, Atölye, Sohbet, Kitaplık) stay
  prototypes.
- **Multi-flow storage:** keep the `Workflow` schema 3 and the pinned-copy
  protocol. Existing `.flow/workflow.toml` is untouched and is the default
  flow; the first flow of a fresh repo writes that same legacy path; extra
  flows use `.flow/<id>.toml` with `Workflow.name == id`. No manifest. Flow
  ids/names are validated in the engine; collisions and reserved
  `workflow.toml` are refused. An explicit flow is resolved only while an
  issue is unpinned; a pinned run always reads `<issue>/workflow.toml`.
- **Repository facts** are provided inside Warp Flow from local probes; no
  network/`gh` dependency in V1. Owner comes from the remote URL, language and
  build from root manifests, last commit from git, README from the repo; fields
  that cannot be determined are shown honestly as unknown. Using Warp Station's
  live GitHub cache/IPC or extracting a shared kit is a bigger cross-repo
  change and is not in this increment unless the user asks for it.
- **Authoring** uses the existing protocol-4 Warp Agent external-session path
  and the existing `warp-flow-example-flow` skill; no new Warp Agent verb and
  no door schema change. The skill/guide content is composed into the prompt
  from the shipped `docs/flow-example/` files so authoring works without a
  manual `~/.agents/skills` install. The session runs in an isolated temporary
  draft checkout; Flow reads and validates the resulting TOML, previews it, and
  writes to the target repository only on Add. Only an explicit Draft action
  may `ensure_started`; passive reads never start a host and no GUI is launched.
- **Existing workflows as examples:** the picker lists flows from scanned
  repositories and names both repository and flow (`repo / flow`); each row can
  preview that flow's diagram. A built-in example is never shown as a choice;
  if no example is selected Warp Agent falls back to the existing skill.
- **Editing:** The read-only preview is not a routed page; a card opens the
  flow-scoped editor directly. Editing hands off to
  the existing WorkflowScreen, now scoped to the selected flow. The existing
  editor remains the only writer for edits and keeps its revision/dirty rules.
- **`based_on`:** draft/preview shows "Based on repo / flow"; V1 does not add
  a `based_on` field to schema 3, so the relationship is transient.

## Assumptions

- The target repository is the git root resolved as today; configured subfolder
  paths remain the repository identity in settings/list.
- A new flow may be added to a repository that already has a legacy flow and to
  one with none; the draft name is validated against the flow set and the user
  can retry/revise instead of overwriting.
- README rendering can reuse the app's existing markdown reader; README facts
  are excerpt-level on the Add/repo strip and do not replace the Documents
  surface.
- The Warp Agent catalog supplies a usable default harness/model; authoring has
  no model picker in the UI in V1.
- Existing probes that assert the one-screen Repos model and `Screen::Workflow`
  routing are updated intentionally, not weakened.

## Decisions at approval (2026-12-21)

1. **Spec placement.** Root `SPEC.md` (Runs) stays untouched. The new umbrella
   is root `SPEC-repositories.md`; module specs are `spec/SPEC-<module>.md`
   alongside this map. The user approved the proposal with "Onaylıyorum".
2. **Run selection is in scope.** `flow-run` ships with the New run flow picker,
   Host selection/pinning and CLI `--flow`.
3. **Repository facts are offline and Flow-local** in V1: locally probed git,
   manifests and README; no `gh`/network and no shared Warp Station kit or IPC.
4. **`based_on` is not persisted in V1.** It appears in the draft/preview and in
   the example picker; flow files keep schema 3 unchanged.
5. **Authoring shape is approved:** existing protocol-4 external session, the
   `docs/flow-example` skill content composed into the prompt (no manual
   `~/.agents/skills` install required), an isolated temporary draft checkout,
   the catalog's default harness/model (no model picker in the UI), and no new
   Warp Agent verb or door schema change. The target repository is untouched
   until the user presses Add flow.
