# 30: Remove stale user-visible claims and the retired suite-template probe

**Status:** resolved
**Category:** bug
**Blocked by:** 25

## What to build

- Replace user-visible references to the removed `split` step:
  - `src/bin/warp-flow-cli.rs`: "a split step writes them" → analyze;
  - `src/store/reads.rs`: "No tasks yet — the split step writes them." →
    analyze;
  - `src/ui/screens/artifacts.rs`: "the task, as split" → the plan/analyze
    wording.
- Remove the false auto-pickup claim in `src/ui/run.rs` ("the queue also picks
  a ready run up on its own"): no queue exists.
- Update the stale S3b comment in `Cargo.toml` and the CLI module header
  ("the app cannot drive a run until its run screen hosts the engine"); the
  app's Host drives runs today.
- Make the CLI dry-run plan print the step's `harness` alongside model and
  effort (the first catalog choice was missing), with a CLI/unit assertion.
- Remove `crates/warp-flow-core/tests/suite_template_probe.rs`: warp-suite
  retired `.flow/workflow.toml` and the probe now silently returns, providing
  false coverage. If a suite integration check is still wanted, replace it
  with an explicit test that looks only where the file is expected and fails
  clearly when it is absent.

## Where it lives

- `src/bin/warp-flow-cli.rs`
- `src/store/reads.rs`
- `src/ui/screens/artifacts.rs`
- `src/ui/run.rs`
- `Cargo.toml`
- `crates/warp-flow-core/tests/suite_template_probe.rs` (delete or rewrite)

## Done when

- [x] No source or user-facing string claims a `split` step or an automatic
      queue pick-up exists.
- [x] The Cargo/CLI comments describe the current Host-driven architecture.
- [x] `warp-flow-cli run --dry-run` prints harness, model and effort for a
      harness step.
- [x] The retired suite-template probe is gone or explicitly checks a real
      invariant without silently skipping; the test suite still passes.
- [x] Verification: `cargo test --locked -p warp-flow-core` and
      `cargo test --locked -p warp-flow` pass.

## Dependencies

- Task 25 — keeps the final editor/CLI phase coherent.

## Estimated scope

Small/Medium — 6 files.

## Comments

- 2026-12-19: replaced split-step copy (CLI/store/artifacts), removed the
  automatic queue pickup claim, updated S3b comments in Cargo.toml and the
  CLI header, added harness to the CLI dry-run plan with a unit test, deleted
  the silently-skipping suite_template_probe.rs, and cleaned the remaining
  split/queue comments in model/helpers/diff/run_probe. Full suites green.
