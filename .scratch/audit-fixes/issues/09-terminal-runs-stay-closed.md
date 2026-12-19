# 09: Terminal run records cannot be resumed or restarted through another surface

**Status:** resolved
**Category:** bug
**Blocked by:** 03

## What to build

- Treat `done`, `merged`, `abandoned` and `wontfix` as closed in every
  resume/start path:
  - `Host::begin` (Fresh and Resume), `Host::resume`, `Host::retry` and
    `Host::abandon` refuse a closed record with a sentence naming its status;
  - the Door's `resume`/`abandon` verbs inherit that refusal;
  - the CLI's `run` refuses to drive a closed record (exit non-zero / the
    documented blocked code) instead of silently running remaining steps.
- Engine defence: `Runner::load_run` restores the record's status or marks a
  terminal record so that calling `Runner::run` directly does not execute
  steps. A direct resume of a `done`/`abandoned` record must not run a step
  and must not rewrite `run.md` as running.
- Do not change the UI's existing terminal handling (it already offers no
  verbs); align the other surfaces with it.

## Where it lives

- `src/host.rs` — `begin`, `resume`, `retry`, `abandon`
- `src/bin/warp-flow-cli.rs` — `command_run` terminal check
- `crates/warp-flow-core/src/run/graph.rs` — `load_run`
- `crates/warp-flow-core/src/run/state.rs` — run status/terminal guard
- `tests/host_probe.rs`, `crates/warp-flow-core/src/run/graph/tests.rs` —
  tests (Door covered through `Host::resume`)

## Done when

- [x] `Host::resume`/`retry` and Door `RESUME`/`ABANDON` on an
      `abandoned`/`wontfix` record return the refusal sentence and start no
      worker.
- [x] `warp-flow-cli run` on a closed record exits with a non-zero code and
      leaves `run.md` untouched.
- [x] A direct `Runner::resume(...).run()` on a closed record runs no step
      and does not record a new row.
- [x] `cargo test --locked -p warp-flow-core` and
      `cargo test --locked -p warp-flow` pass.

## Dependencies

- Task 03 — shares `run/graph.rs` and its tests.

## Estimated scope

Medium — 5 files.

## Comments

- 2026-12-19: core `is_closed_status`/`closed_record_refusal`; Host
  begin/resume/retry/abandon refuse done/merged/abandoned/wontfix; CLI
  refuses closed records with EXIT_BLOCKED and leaves run.md untouched;
  load_run marks closed records so a direct Runner::resume().run() drives no
  step and writes nothing. new host_probe/CLI/engine tests pass.
