# 11: Declared artifacts and verdicts are enforced before a step advances

**Status:** resolved
**Category:** bug
**Blocked by:** 10

## What to build

- After a harness step reports `Done`, require the artifact named by
  `produces` (through `artifact_name`, so per-task numbering is respected) to
  exist and be readable, whether or not the step declares a verdict edge. A
  missing/unreadable `spec.md`, `review-NN.md` or `summary.md` becomes a
  failed attempt with a repair naming the expected file.
- For a step with a `verdict_changes`/`verdict_ready` edge, a missing or blank
  `verdict:` field is refused (D2) — only the exact words `ready` and
  `changes` are accepted. Update the test that currently expects a missing
  verdict to finish the run.
- Keep the artifact/finding paths used by edge prompts consistent with
  `artifact_name`.
- Fix `latest_repair` to order repair files numerically (`100.md` after
  `99.md`) rather than lexicographically; add a test with 100+ repairs.

## Where it lives

- `crates/warp-flow-core/src/run/graph.rs` — `verdict_decision`, `verdict`,
  `latest_repair`
- `crates/warp-flow-core/src/run/steps.rs` — `apply_report` / inline Done path
- `crates/warp-flow-core/src/run/graph/tests.rs` — artifact/verdict tests
- `crates/warp-flow-core/src/run/session/tests.rs` — update the lenient test
  if it lives there

## Done when

- [x] `analyze` returning `Done` without `spec.md`, `summary` without
      `summary.md`, or per-task `review` without `review-NN.md` writes a
      repair naming the file and blocks after the attempt budget.
- [x] Missing and empty `verdict:` on a review-like step are both refused
      with a repair naming the field/file; existing tests are updated.
- [x] A step without a verdict edge but with `produces` is still checked for
      the artifact's existence.
- [x] `latest_repair` picks `repairs/100.md` as newer than `repairs/99.md`.
- [x] `cargo test --locked -p warp-flow-core` passes.

## Dependencies

- Task 10 — shares `run/graph.rs` and its tests.

## Estimated scope

Medium — 4 files.

## Comments

- 2026-12-19: harness `Done` now checks declared `produces` artifacts even
  without a verdict edge; missing/blank `verdict:` is refused; `latest_repair`
  sorts numerically. Tests cover analyze/summary/review artifacts, missing and
  blank verdicts, and 100+ repairs. Core suite (318 lib + probes) green.
