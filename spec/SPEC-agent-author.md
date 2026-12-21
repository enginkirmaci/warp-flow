# Spec: Warp Agent flow authoring — V1

Status: implemented  
Depends on: `flow-store`  
Umbrella: [`../SPEC-repositories.md`](../SPEC-repositories.md) · Map:
[`capability-map-repositories.md`](capability-map-repositories.md)

## Objective

Let a person describe a flow and have Warp Agent draft a workflow for the target
repository, optionally using an existing workflow as the example. The draft is
a parsed, validated TOML artifact created in an isolated temporary checkout;
Warp Flow previews it and only writes a flow to the target repository when the
person presses Add flow.

No new Warp Agent verb is added: the existing protocol-4 external-session path
and the existing `warp-flow-example-flow` skill content are reused. The host is
started only by the explicit draft action; all passive paths stay passive.

## Current behavior

- `DoorHarness::run_step` is the only real session driver. It subscribes before
  `harness create`, learns the session id from a push, sends a prompt with the
  step skill embedded and waits for idle. Runs have an issue folder and a
  scheduler; there is no authoring request, draft workspace or artifact result.
- `warp-flow-example-flow` lives in `docs/flow-example/` (`SKILL.md`,
  `GUIDE.md`, `workflow.toml`), is manually installed under `~/.agents/skills`,
  and writes `<repo>/.flow/workflow.toml` directly.
- `ensure_started` is used by run dispatch (host/CLI); the app exposes no
  non-run agent request. Source-scan probes forbid Flow from using
  `run-prompt`, GUI launch and other durable-run/adoption verbs.

## New behavior

### Core authoring module (`warp-flow-core::author` or equivalent)

- Define draft request/result types: target repository root, flow description,
  optional example workflow (source repo/flow label + TOML), existing flow
  context from `flow-store`, catalog harness/model/effort, and the draft
  workspace path. A result carries either a validated `Workflow` plus its TOML
  artifact/session id, or a typed error.
- Compose a self-contained prompt from the shipped `docs/flow-example`
  instructions and guide (embedded at build time), the target repository
  context, existing flow names/paths, the optional example TOML clearly labelled
  as reference, and the catalog's available harness/model/effort choices. The
  prompt tells the agent to write the draft to the expected `.flow/workflow.toml`
  path **inside the draft workspace**, not the target repository, and not to ask
  interactive questions.
- Session wrapper: use a caller-provided protocol-4 `DoorClient` (never
  `ensure_started` inside core). Follow the established order — harness start,
  subscribe, external `harness create` with the draft workspace as directory,
  learn the session id, send the prompt, wait for idle/error/timeout, interrupt
  on cancel/timeout, unsubscribe/close. Do not use `run-prompt`, durable runs,
  adoption, auto-approval/auto-allow, or launch the GUI. It is a non-interactive
  session: a stall/question/permission wait fails on timeout/cancel and is
  cleaned up.
- Artifact handling: read only the expected draft TOML inside the workspace;
  parse with `Workflow::parse`, validate with `Workflow::validate`, require at
  least one enabled step, apply the same enabled-step/shipped-skill checks that
  preparation applies, and verify enabled harness/model/effort names against the
  supplied catalog (no silent substitution). Treat the model's revision/name as
  untrusted: the proposed name is a candidate flow id validated by `flow-store`
  and the saved flow is a new flow at Flow's creation revision (1).
- No target-repository write occurs in this module or its worker. `based_on`
  is not added to the schema; the example label is result metadata only.

### App authoring host/worker

- Add a background authoring worker/host beside the run host. Only an explicit
  **Generate with Warp Agent** action invokes `ensure_started` (through the
  shared platform helper, headless, no GUI); reading repositories, flow lists,
  catalogs, flow detail or previews never starts a host.
- Before starting the session, prepare an **isolated temporary draft checkout**
  outside the target working tree from the repository (HEAD/current files and
  the current `.flow/` flows) and point the session at it. The target working
  tree and `.flow/` must be byte-identical before and after drafting and
  cancelling; use a distinct workspace per draft. Authoring requires a git
  repository root; a non-git folder produces a clear refusal instead of an
  unisolated run.
- Run setup, checkout creation/cleanup, session I/O, artifact read and
  validation off the UI thread; publish loading/ready/error progress to the UI.
  Cancellation interrupts the session and cleans up; quit interrupts and cleans
  up every active draft via the existing app quit lifecycle; timeout bounds the
  wait. One active draft per repository (a second start is refused until the
  first finishes/cancels).
- Clean up the workspace on every exit path (success, error, cancel, quit),
  including when the agent never wrote a file or wrote other files.
- Add/apply the accepted draft is **not** done here: `flow-compose`/`flow-store`
  performs the create-if-absent write after the user presses Add flow.
- Update the lifecycle/ADR/AGENTS-level documentation and the source-scan probes
  to permit `ensure_started` only in the explicit authoring-host path (never in
  UI/render/catalog/watch paths), while keeping the existing no-GUI and
  forbidden-verb probes.

## Tech Stack

Rust, `warp-flow-core::author` + existing `door` client, app host/background
executor, shared platform agent-start helper, existing workflow parser and
skills. No new crate or Warp Agent change; no new door verb.

## Commands

- `cargo test --locked -p warp-flow-core`
- `cargo test --locked -p warp-flow`
- Focused: core author tests, `cargo test --locked -p warp-flow --test
  flow_author_probe` (new) and existing `client_autostart_probe`, `host_probe`,
  `door_probe`
- Both clippy and fmt passes.

## Project Structure

```
crates/warp-flow-core/src/author.rs      new: draft request/result, prompt,
                                         artifact validation, session wrapper
crates/warp-flow-core/src/door.rs        existing protocol-4 client
src/host.rs (or new authoring module)    authoring worker, ensure, checkout
                                         lifecycle, progress, cancel, quit
docs/flow-example/                       embedded skill/guide source (unchanged
                                         unless its contract is approved)
tests/flow_author_probe.rs               fake-door/CLI lifecycle and no-write
                                         probes; source-scan allow-list updates
```

`agent-author` owns the core authoring contract and host worker; `flow-compose`
owns the UI that calls it. It does not own flow cards, flow-create writing,
flow-scoped editing or diagram rendering.

## Code Style

- Pure prompt/validation helpers are unit-tested without a door; the session
  wrapper takes an already-connected client and never starts the host itself.
- Reuse the established subscribe-before-create sequence and timeout patterns;
  state invariants and failure cleanup in `//!` comments.
- Never parse assistant prose to discover a flow; the artifact is the truth.

## Testing Strategy

- Core unit tests: prompt includes skill/guide, target context, example TOML
  label and output path; draft TOML parse/validation/no-enabled-step/invalid
  skill/unknown catalog names; name/id normalization and revision ignored from
  model; error strings are actionable.
- Fake-door probe: exact session ordering (`start`, subscribe, create external
  with draft directory, send_prompt, wait, interrupt on cancel), no
  `run-prompt`/GUI/adoption verbs, timeout and cancellation cleanup, no
  `ensure_started` in core/passive paths. Extend existing forbidden-verb probes
  intentionally.
- App probe: explicit Generate starts the authoring host; passive reads do not;
  progress/cancel/quit lifecycle; fake CLI/door no GUI; target working tree and
  `.flow/` hashes unchanged before/after drafting and cancelling; workspace
  cleanup even on errors; one active draft per repo.
- No live Warp Agent or real model in tests. Both suites, clippy and fmt pass.

## Boundaries

- **Always:** isolate the session in a temporary checkout; validate a TOML
  artifact with engine rules; keep the target repo untouched until Add flow;
  start the host only on explicit Generate and headlessly; cancel/interrupt and
  clean up on every path; keep external-session ownership and the no-GUI rule;
  embed the skill content so a clean machine works.
- **Ask first:** adding/changing a Warp Agent verb or door schema; modifying the
  published `warp-flow-example-flow` skill contract or Warp Agent repo; adding a
  new dependency; persisting drafts or `based_on`; answering agent questions
  automatically or adding auto-approval; allowing authoring without a git root.
- **Never:** let the agent write the target working tree or `.flow/` before Add;
  trust transcript prose or model-provided revision/name without validation;
  run a durable/`run-prompt` session, adopt sessions or launch the GUI; put
  `ensure_started` in a UI/render/catalog/watch path; ignore timeout/cancel/
  cleanup failures; silently substitute unavailable catalog names.

## Success Criteria

1. Generating a draft starts a protocol-4 external session in an isolated
   workspace with embedded skill/guide + target context + optional example;
   the target tree/`.flow/` hash is unchanged after success, error, cancel or
   quit; the workspace is removed.
2. The result is accepted only when the TOML parses, validates, has an enabled
   step, uses shipped skills and catalog-supported harness choices; the proposed
   name is validated by `flow-store`; revision/name from the model can never
   bypass Flow's rules.
3. Only explicit Generate can start Warp Agent; passive reads and render paths
   never start it, no GUI is launched, and forbidden durable-run verbs never
   appear in source or captured requests.
4. Existing run/CLI/door probes, both suites, clippy and fmt pass with the
   authoring host included in quit/cancel cleanup.

## Out of Scope (Deferred)

- New Warp Agent skills/verbs, interactive questions, multiple drafts, saved
  drafts across restart, or model/harness pickers.
- Writing or applying the accepted flow to the repo (owned by `flow-compose` /
  `flow-store`), and any flow preview UI (owned by `flow-views` /
  `flow-compose`).
