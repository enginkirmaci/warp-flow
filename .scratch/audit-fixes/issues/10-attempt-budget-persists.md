# 10: The attempt budget is recorded and survives resume and retry

**Status:** resolved
**Category:** bug
**Blocked by:** 09

## What to build

- Record the effective `max_attempts` in `run.md`'s front matter when a fresh
  run writes its record (e.g. `max_attempts: 5`), preserving it across all
  later writes.
- On resume, `load_run` reads that value and applies it to the runner; an
  older record without the field keeps today's default.
- CLI: `--max-attempts N` sets the budget for a fresh record. On an existing
  record the recorded budget wins; if the flag is supplied with a different
  value, refuse with a sentence rather than silently shrinking or widening the
  budget.
- Keep the repair `of:` and the UI's displayed budget consistent with the
  effective budget.

## Where it lives

- `crates/warp-flow-core/src/run/session.rs` — `write_run`
- `crates/warp-flow-core/src/run/graph.rs` — `load_run`
- `crates/warp-flow-core/src/run/state.rs` — runner budget field if needed
- `src/bin/warp-flow-cli.rs` — `command_run` / `parse_run_args`
- `crates/warp-flow-core/src/run/state/tests.rs` or
  `crates/warp-flow-core/tests/run_probe.rs` — tests

## Done when

- [x] A run started with `max_attempts = 5` writes `max_attempts: 5` in
      `run.md`; resuming through the Host or CLI uses 5, and a repair records
      `of: 5`.
- [x] A CLI resume without `--max-attempts` keeps the recorded budget; a
      different explicit value is refused with a clear sentence.
- [x] An old record without the field behaves as before (default budget).
- [x] `cargo test --locked -p warp-flow-core` and
      `cargo test --locked -p warp-flow` pass.

## Dependencies

- Task 09 — shares `run/graph.rs` and its tests.

## Estimated scope

Medium — 4 files.

## Comments

- 2026-12-19: write_run records max_attempts; load_run reads it (old records
  keep the default); CLI --max-attempts applies to fresh records and refuses
  a conflicting flag on an existing record; store scan reads run.md's
  max_attempts with the repair `of:` fallback; comments in model/run updated.
  Core/app suites, fmt and clippy pass.
