# Spec: Flow run selection — V1

Status: implemented  
Depends on: `flow-store`  
Umbrella: [`../SPEC-repositories.md`](../SPEC-repositories.md) · Map:
[`capability-map-repositories.md`](capability-map-repositories.md)

## Objective

Make a repository's named flows usable for runs. A person choosing New run sees
the selected repository's flows, picks one (the repository default is
preselected), and the chosen flow is resolved and pinned by the engine so the
run can never drift to another flow. Programmatic/CLI starts accept the same
selection, while already pinned runs are never switched.

Success: a run created from New run is pinned to the chosen flow before it can
start; an unpinned issue started with an explicit flow uses that flow; a pinned
issue refuses a conflicting selection; existing no-flag and pinned-run behaviour
still works.

## Current behavior

- `NewRunForm` has no flow field; `create_issue_with_sources` writes `spec.md`
  and `attachments/` only, and `create_new_run` leaves the pending run in
  Triage without a workflow pin.
- `Host::start(issue)` runs `prepare(issue)` and pins the resolved template at
  Start; resume/retry read `<issue>/workflow.toml`.
- `warp-flow-cli`'s `run` has no `--flow` option; it calls `prepare` and pins
  unless `--dry-run`.
- With one `.flow/workflow.toml`, "the repository default" and "the only flow"
  were the same thing.

## New behavior

### New run flow choice

- The New run page shows a **Flow** choice for the selected repository when
  that repository has at least one flow. It lists only that repository's flows
  from `flow-store` (legacy and named), with the default flow preselected
  (legacy when present, otherwise the sole flow). With no flows, the page shows
  an honest empty/unavailable state and does not fabricate a flow.
- Changing the repository resets the flow choice to that repository's default.
- The chosen flow is validated/resolved through `flow-store` and **pinned into
  the new issue folder** as `<issue>/workflow.toml` by the engine during
  creation, before `spec.md` is written last. A resolution/validation failure
  returns an inline error and creates nothing (partial-folder cleanup includes
  the pin). This makes the choice durable across restart and means a later
  edit/rename of the repository flow cannot change the created run.
- Creation without a selectable/selected flow keeps the existing unpinned
  behaviour; Start then resolves the repository default as before. Existing
  non-git/other creation rules are unchanged.

### Starting, pinning and refusal

- `Host`/worker start resolves only an unpinned issue; an existing
  `<issue>/workflow.toml` always wins. Provide an explicit selection entry point
  for unpinned issues (`prepare_with_flow` or equivalent through `Host`), used
  by CLI `--flow` and any programmatic start. Without an explicit selection the
  start uses the `flow-store` default rule.
- Starting with an explicit flow pins that graph at Start (unless `--dry-run`);
  once pinned, the pin is the run's only workflow source. `run.md`'s existing
  `workflow`/`revision` fields record what ran.
- An explicit selection that differs from an existing pin is refused with a
  message naming the pinned flow and the requested flow; the run is not
  modified. Resume/retry never offers or applies a flow switch.
- The Run page never shows a flow picker for a pinned run. Any picker for an
  unpinned run is pre-pin only and is not offered after the pin exists.
- No new issue-folder file or `run.md` field is introduced. The pin remains
  `<issue>/workflow.toml`.

### CLI

- `warp-flow-cli run` accepts `--flow <id>` in normal flag positions for an
  unpinned issue. Without `--flow`, behaviour and output stay backward
  compatible (legacy default resolution).
- `--flow` resolves the flow through `flow-store` and pins on a real run;
  `--dry-run` resolves, validates and prints the chosen flow/graph but never
  writes the pin. An unknown/ambiguous flow is a clear error; a conflicting
  `--flow` against a pinned issue is refused; a matching selection is a no-op.
- Keep the existing unknown-flag/usage tests and add --flow coverage.

## Tech Stack

Rust GPUI app, `warp-flow-core` preparation, app host worker, `src/run_create.rs`
pure creation path and existing `warp-flow-cli` parser. No new dependency.

## Commands

- `cargo test --locked -p warp-flow`
- `cargo test --locked -p warp-flow-core`
- Focused: `cargo test --locked -p warp-flow --test new_run_probe`,
  `--test host_probe`, the CLI tests in `src/bin/warp-flow-cli.rs`
- `cargo clippy --locked --all-targets -- -D warnings`; both fmt checks.

## Project Structure

```
crates/warp-flow-core/src/prepare.rs   selected/default resolution + pin
crates/warp-flow-core/src/flows.rs     resolution (owned by flow-store)
src/run_create.rs                      create-time resolution/pin + cleanup
src/ui/new_run.rs                      Flow choice and create failure handling
src/host.rs                            optional explicit selection for start
src/bin/warp-flow-cli.rs               run --flow parsing, dry-run and output
tests/new_run_probe.rs, host_probe.rs  create/start selection invariants
```

`flow-run` owns the selection surfaces and pass-through; it calls `flow-store`
APIs and never reimplements layout/identity/default rules.

## Code Style

- Selection is typed and resolved by the engine in the pure layer; the UI
  renders the available choices and shows engine errors verbatim.
- Keep the create path's "spec.md last" ordering and existing cleanup rules;
  pin before spec so a failure never leaves an issue that looks created.
- Do not infer the selected flow from prose, run.md or filenames in UI code.

## Testing Strategy

- Pure/unit: repository flow choice list and default preselection; resolving a
  selected flow through `flow-store`; create-time pin content/revision and
  partial-create cleanup; CLI argument parsing/order and `--dry-run` no-pin.
- Probes: New run with legacy flow, multiple named flows, and no flows; the
  selected flow is pinned before Start and appears in `run.md` when started;
  changing the repository resets the choice; creating with an invalid/broken
  flow fails inline and writes nothing; Back/history and existing New run
  source tests still pass.
- Host probes: explicit selection on an unpinned issue pins at Start; a
  conflicting selection after pin is refused; resume/retry reads the pin;
  existing `Host::start(issue)` cases unchanged.
- CLI tests and probes: `--flow` accepted before/after the issue, unknown flow
  refused, dry-run never pins, pinned mismatch refused.
- Update `new_run_probe` exact-folder expectations intentionally for the new
  pin; both suites, clippy and fmt pass.

## Boundaries

- **Always:** use engine `flow-store` resolution and pinning; keep
  `<issue>/workflow.toml` as the pin; preserve `spec.md`-last creation and
  cleanup; keep CLI no-flag backward compatible; surface engine errors.
- **Ask first:** changing the pin file location/name, adding a flow field to
  `run.md`/`spec.md`, changing start-time-vs-create-time pin policy after this
  spec, adding a flow picker to the Run page, or changing CLI's global flags.
- **Never:** switch or re-pin an existing run; silently fall back to another
  flow when the chosen/default flow is broken or ambiguous; write a second
  selection record that can disagree with the pin; simulate pinning in the UI;
  pin during `--dry-run`; fetch/start an Agent in a passive path.

## Success Criteria

1. New run for a repository with flows offers exactly those flows, preselects
   the default, and pins the chosen flow into the issue folder at creation;
   changing repo resets the choice; create failure leaves no issue folder.
2. Starting a pinned run (host or CLI) never changes its flow; a conflicting
   explicit selection is refused; resume/retry uses the pin; `run.md` records
   the flow that ran.
3. CLI with no flag keeps the existing default/no-pin-until-start behaviour;
   `--flow` resolves and pins a real run, refuses pin conflicts, and dry-run
   never pins; unknown/ambiguous flow errors are clear.
4. The Run page exposes no flow switch for pinned runs; tests for existing
   single-flow runs, New run sources and host lifecycle stay meaningful and
   pass with both suites, clippy and fmt.

## Out of Scope (Deferred)

- Changing the run page, board, scheduling or review actions.
- A flow picker when resuming/retrying a pinned run.
- Flow selection for runs created before this module without a pin (they use
  the default rule as before); New run changes beyond the Flow choice.
