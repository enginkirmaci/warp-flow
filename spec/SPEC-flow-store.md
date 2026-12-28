# Spec: Flow store — multiple named flows — V1

Status: implemented  
Depends on: none  
Umbrella: [`../SPEC-repositories.md`](../SPEC-repositories.md) · Map:
[`capability-map-repositories.md`](capability-map-repositories.md)

## Objective

Give a repository a durable, validated set of named flows without breaking the
single-flow contract that existing repositories, pinned runs and the engine
rely on. This module owns flow identity, paths, discovery, creation,
default/selected resolution, preparation/pinning and the app-store flow
summaries. It renders no page.

Success: a repository with only `.flow/workflow.toml` behaves exactly as before;
a repository can add named flows; the engine, store and CLI resolve one flow
with one rule; an explicit selection can never change a pinned run; and flow
changes invalidate cached summaries.

## Current behavior

- `layout::workflow_file` is the only repository flow path
  (`<repo>/.flow/workflow.toml`); `workflow` is never a named flow.
- `Workflow` (schema 3, `#[serde(deny_unknown_fields)]`) holds `name`, `revision`,
  `max_parallel` and `steps`. `Workflow::save` increments the on-disk revision
  and refuses a stale revision. `Workflow::name` is not tied to a filename and
  is not validated for uniqueness.
- `prepare` resolves `<issue>/workflow.toml` first, then
  `<repo>/.flow/workflow.toml`; `pin_workflow` copies the resolved graph into the
  issue folder and never overwrites an existing pin.
- The app store exposes only repository `gates`, counted from the fixed legacy
  template; `template_stamp` and the editor path assume that one file.
- There is no flow list, selected-flow API, create-if-absent or cache entry for
  named flow files.

## New behavior

### Durable layout and identity

- Keep `Workflow` schema 3, its validation and its per-file revision. Do not
  add a manifest, a flow field to `Workflow`, or a new issue-folder record.
- `<repo>/.flow/workflow.toml` stays the legacy slot. A repository whose
  `.flow/` has no flow files writes its first flow to that path. Additional
  flows are `<repo>/.flow/<id>.toml`.
- A named flow has `id == Workflow.name`. A legacy flow's identity is its
  embedded `Workflow.name`. The two spaces must be unique across the whole flow
  set: adding a named flow whose name/id equals the legacy flow's name, or adding
  a legacy flow whose name equals an existing named id, is refused.
- Named ids are file-safe: one to 48 lowercase ASCII letters, digits or
  hyphens, starting with a letter; `workflow` is reserved for the legacy slot.
  Validation lives in the engine; no view or app model constructs `.flow` paths.
- Discovery reads `workflow.toml` (legacy) and `<valid-id>.toml` files in
  `.flow/` only, never subdirectories or unrelated files. Each entry reports
  its id, source (`legacy` or `named`), path, revision when readable, and a
  problem when it is unreadable/invalid; a broken file is reported, not hidden.
- New flow creation is create-if-absent and writes **revision 1** for the new
  file. It validates the graph and id/name before writing and refuses an
  existing path or duplicate name. Edits through the existing editor keep
  `Workflow::save`'s append and stale-revision rules; a first save of a missing
  legacy template keeps its current (existing probe) semantics unless the Plan
  explicitly unifies it with creation, preserving the invariant it protects.
- The legacy file is preserved byte-for-byte until edited through the normal
  editor; no migration or rewrite happens on read, add or scan.

### Default and selected resolution

- Resolution for an **unpinned** issue:
  1. If an explicit flow selection was given, read that flow and validate it.
  2. Otherwise, if the legacy flow exists, it is the default.
  3. Otherwise, if exactly one flow exists, use it.
  4. Otherwise (multiple named flows, no legacy, no selection), refuse with a
     message naming the available flows; never silently pick the first.
  A broken default/selected flow is refused with its error; do not fall back to
  another flow.
- `prepare` keeps its single preparation path and skill/validation checks.
  Add a selected-flow entry point (`prepare_with_flow` or equivalent) that
  resolves an explicit selection only while `<issue>/workflow.toml` is absent.
  Existing `prepare(issue)` uses the default rule above.
- An existing pin always wins. If `<issue>/workflow.toml` exists, an explicit
  selection naming a different flow is refused (no silent switch); resume/retry
  reads only the pin. The pin remains fixed at `<issue>/workflow.toml` for every
  source flow; `Prepared` exposes the resolved source so callers can name it.
- `run.md`'s existing `workflow`/`revision` fields and the pinned copy remain
  the durable provenance. No flow id is added to `Workflow` or `run.md`; for
  named flows the workflow name equals the id.

### Store and cache

- Add a per-repository flow list to the scanned model (for example
  `RepoView.flows`): id/name, source, path, revision, parsed graph when valid,
  step and gate counts and a problem. The Repos list and repository view read
  this snapshot; no render path reads `.flow/`.
- Flow-file cache invalidation covers the whole flow set (`workflow.toml` and
  valid named files), not only the legacy file. A change to a named flow must
  refresh its summary and any run fallback that would use it.
- The repository-level singular gate count stops being the source of the Repos
  list summary. Per-flow gate counts live on flow summaries; repository rows
  use the flow count (and existing aggregate summaries only where a consumer
  still needs them). Update affected store tests deliberately.
- Adding or editing a flow writes outside `.scratch/`; the existing dirty-tree
  refusal for starting runs/merging still applies. UI copy and probes must not
  imply that an uncommitted new flow is runnable.

### Documentation

- Add or amend an ADR for the multi-flow layout, identity/unique rules,
  default/selection policy and legacy compatibility. Update README/GLOSSARY/
  flow-example references that say a repository has exactly one flow file.

## Tech Stack

Rust, `warp-flow-core` (no UI, no network), app store/scanner, existing git
worktree helpers. No new dependency, no schema change, no database.

## Commands

- `cargo test --locked -p warp-flow-core`
- `cargo test --locked -p warp-flow`
- `cargo clippy --locked --all-targets -- -D warnings` and the core crate's
  clippy pass; both fmt checks.

## Project Structure

```
crates/warp-flow-core/src/layout.rs     flow path helpers (legacy, named, pinned)
crates/warp-flow-core/src/flows.rs      new: flow set, identity, discovery,
                                        resolution, create-if-absent
crates/warp-flow-core/src/prepare.rs    selected/default resolve + pin
src/store/model.rs, scan.rs, reads.rs   flow summaries, stamps, fallback reads
src/ui/screens/workflow.rs              flow-scoped path/id (handover to flow-views)
tests + core tests                      flow-set and pin invariants
docs/adr/                               multi-flow decision
```

`layout` owns every path; `flows` owns flow-set policy; `prepare` consumes it;
the store shapes it into `FlowView`/`RepoView` and never reimplements default
rules. `flow-views` owns editor UI changes; `flow-run` owns the New run/CLI
surface, which calls these APIs rather than rebuilding paths.

## Code Style

- Engine policy is pure and unit-tested; path helpers are explicit; error
  strings name the flow and what to do next.
- No `.flow` path construction in views or render code; no I/O in render.
- Keep `Workflow::save` as the revision writer for edits; add a distinct
  create-if-absent operation rather than overloading save with race-prone
  behaviour.

## Testing Strategy

- Core unit tests: path helpers; id grammar; duplicate/legacy-name collisions;
  reserved `workflow`; discovery with legacy only, named only, both, unrelated
  files, broken files; first-flow legacy slot; create-if-absent and revision 1;
  default/selected resolution including the ambiguity refusal; selected flow
  refused after a pin; existing default/pin tests remain.
- App unit tests: flow summaries and step/gate counts; cache invalidation for
  named-file changes; run fallback still pinned-first; existing single-flow
  repositories unchanged.
- Core probes: `template_probe` validates every shipped flow; `door_probe` and
  run probes keep passing; add selected-flow preparation and pinned-refusal
  probes.
- Existing `workflow_probe`, `repo_refresh_probe`, `screens_probe`,
  `host_probe` expectations that assume one template path are updated
  intentionally when behaviour changes; invariants must be replaced, not
  deleted.

## Boundaries

- **Always:** preserve legacy `.flow/workflow.toml` and pinned-copy authority;
  validate flow ids/names and duplicates in the engine; write atomically; keep
  per-flow revisions; update store cache stamps; document the layout in an ADR.
- **Ask first:** changing `Workflow` schema/fields (`based_on`, manifest,
  extra metadata); changing pinned issue-folder layout; adding a new
  dependency; changing the default-resolution or reserved-id policy beyond this
  spec.
- **Never:** silently choose a flow when ambiguous; overwrite a broken flow or
  an existing pin; write a named flow as `.flow/workflow.toml` without the
  legacy rule; let UI/store code reimplement path or collision rules; migrate
  existing files on read; drop the dirty-tree/merge-barrier rules.

## Success Criteria

1. A repo with only `.flow/workflow.toml` resolves, edits and pins exactly as
   today; no bytes are rewritten by reads/scans/adds.
2. A repo can add a first flow in the legacy slot and further flows as
   `.flow/<id>.toml` at revision 1; duplicate names, `workflow`, invalid ids
   and concurrent creates are refused with a clear error.
3. Unpinned preparation follows selected → legacy default → single flow →
   ambiguity refusal; a broken default is an error; pinned runs always read the
   pin and a conflicting selection is refused.
4. The store exposes all flows and per-flow step/gate counts; a named-file
   change invalidates the cached summary; the Repos list uses flow counts; the
   app and engine suites, clippy and fmt checks pass.

## Out of Scope (Deferred)

- Flow rename/delete/duplicate/export/import were out of scope for V1 and were
  added later in the flow lifecycle; flow reorder, templates and manifests
  remain out of scope.
- `based_on` persistence or any schema field.
- New run/CLI/UI wiring (`flow-run`, `flow-views`, `repos-flows` own those).
- A flow picker inside the flow editor beyond its flow-scoped path.
