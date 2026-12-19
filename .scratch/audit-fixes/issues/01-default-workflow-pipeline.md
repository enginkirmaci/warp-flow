# 01: Make the new-repository default workflow a real gated pipeline

**Status:** resolved
**Category:** bug
**Blocked by:** None

## What to build

The graph the editor offers a repository with no `.flow/workflow.toml` must be
the same pipeline shape the shipped template describes, not a set of roots.

- `new_step` must distinguish omitted `depends_on` (`None`, "wait for every
  step above") from an explicit root (`Some(vec![])`). Chained default steps
  write `None`; only a deliberate root writes `Some(vec![])`.
- Build the 14-step document in template order: `analyze`, `approve-plan`,
  `code`, `fmt`, `clippy`, `test`, `review`, `bump`, `merge`,
  `resolve-conflict`, `fix-gates`, `summary`, `approve-result`, `cleanup`.
  All steps arrive disabled (the existing menu semantics).
- Dependencies: `fmt` names `code`, `clippy` names `fmt`, `test` names
  `clippy`, `review` names `test`, `resolve-conflict`/`fix-gates` name
  `merge`, `summary` names `merge`, `approve-result` names `summary`,
  `cleanup` names `approve-result`; the remaining steps omit `depends_on` so
  the file reads downwards.
- Add the missing `approve-result` question step (no edge) and make `cleanup`
  wait for it, never for `merge` directly.
- Give `review` `produces = "review.md"` and a `verdict_changes` edge back to
  `code` with `max = 3`, matching the shipped template.
- Keep the gate commands repository-agnostic (`cargo fmt --all --check`,
  `cargo clippy --locked --all-targets -- -D warnings`,
  `cargo test --locked`); do not copy this repository's core-crate commands.
  Keep `merge` naming no repair step while all steps are disabled.

## Where it lives

- `src/ui/screens/workflow/helpers.rs` — `new_step` / `new_graph`
- `tests/workflow_probe.rs` — the default-document probe

## Done when

- [x] A fresh repository's editor loads 14 steps in template order, all
      disabled, with both human gates present and the cleanup chain
      `summary → approve-result → cleanup`.
- [x] `Workflow::dependencies` for the default graph matches the template's
      resolved dependency chain; no unintended `Some([])` roots remain.
- [x] `review` writes `review.md` and carries the `verdict_changes → code`
      edge.
- [x] The probe asserts the resolved dependencies, the two gates, the cleanup
      chain and the review edge (not only a step count), and still passes the
      existing editor probes.
- [x] Verification: `cargo test --locked -p warp-flow --test workflow_probe`
      and `cargo test --locked -p warp-flow-core --test template_probe` pass.

## Dependencies

None.

## Estimated scope

Small — 2 files.

## Comments

- 2026-12-19: implemented `new_step(Option<&[&str]>)`, the 14-step template-order
  default graph (both human gates, cleanup chain, review artifact/edge), and
  probe assertions on resolved dependencies. `workflow_probe` (23 tests),
  `template_probe` (12 tests), full app/core tests, fmt and clippy pass.
