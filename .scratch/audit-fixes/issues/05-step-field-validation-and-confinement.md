# 05: Step fields are validated for their kind and gates stay inside the measured tree

**Status:** resolved
**Category:** bug
**Blocked by:** 04

## What to build

- `skill` is only meaningful on a harness step. Reject it on gate, question,
  merge and cleanup steps structurally (the cleanup check already does its
  own).
- `cwd` and `timeout_secs` belong to gate steps only; reject them on any
  other kind. A gate's `cwd` must be a relative path inside the measured tree
  — no absolute path, no `..`, no root/prefix (same rule as `produces`).
- Treat an empty `harness`/`model`/`effort` string as unset, so a hand-edited
  `harness = ""` donates the engine's choice (ADR-0017) instead of asking the
  door for a harness named `""`. Keep `effort` without a model refused.
- Reject step ids that collide with `run.md`'s table markers (`Step`, and ids
  consisting only of `-`), or make the row parser detect data rows by their
  shape instead; whichever is chosen needs a test that a resume keeps the
  row.

## Where it lives

- `crates/warp-flow-core/src/graph.rs` — structural/content validation,
  inline tests
- `crates/warp-flow-core/src/door.rs` — `choose` treats empty fields as unset
- `crates/warp-flow-core/src/run/state.rs` — only if the row-parser option is
  chosen

## Done when

- [x] A gate/question carrying `skill`, or a non-gate carrying `cwd` or
      `timeout_secs`, is refused before a run; `cwd = "../.."` or an absolute
      `cwd` is refused.
- [x] `harness = ""`/`model = ""`/`effort = ""` behaves like an omitted field
      in dispatch.
- [x] A workflow using `id = "Step"` or `id = "---"` either fails validation or
      resumes with its rows intact; a test pins the choice.
- [x] `cargo test --locked -p warp-flow-core` passes.

## Dependencies

- Task 04 — shares `graph.rs` validation code and tests.

## Estimated scope

Medium — 2–3 files.

## Comments

- 2026-12-19: non-harness `skill`, non-gate `cwd`/`timeout_secs`, absolute or
  escaping gate `cwd`, reserved ids (`Step`, all-dash) and empty choice
  fields are handled at validation/`choose`; tests added. Core suite, app
  suite, fmt and clippy pass.
