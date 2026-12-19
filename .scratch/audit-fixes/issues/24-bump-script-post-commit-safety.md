# 24: The bump gate cannot fail after its commit and uses a portable interpreter

**Status:** resolved
**Category:** bug
**Blocked by:** 23

## What to build

- Invoke `scripts/version.py` through `sys.executable` (not hardcoded
  `python3`) and check Python ≥3.11 with the same clear message the hook
  uses.
- Once the commit succeeds, nothing may make the step non-zero: get the short
  hash from the commit's own output or make the `rev-parse`/print best-effort
  and return 0. The version is already committed and cannot be rolled back.
- Add a probe case that runs the gate with the current interpreter and a
  minimal PATH where `python3` is unavailable but `python`/sys.executable
  works (or assert the child invocation uses the running interpreter); keep
  the existing happy/refusal probes green.

## Where it lives

- `scripts/bump.py`
- `crates/warp-flow-core/tests/bump_probe.rs`

## Done when

- [x] On success the script exits 0 even if the post-commit `rev-parse`
      output/print cannot be produced; the commit subject and files are
      unchanged.
- [x] `version.py` is called with the running interpreter; a Python < 3.11
      gives a clear failure instead of an import traceback.
- [x] `cargo test --locked -p warp-flow-core --test bump_probe` passes.

## Dependencies

- Task 23 — shares the bump probe fixture.

## Estimated scope

Small — 2 files.

## Comments

- 2026-12-19: bump.py invokes version.py via sys.executable, refuses Python
  <3.11 clearly before importing tomllib, and makes post-commit hash/output
  best-effort (always returns 0 after the commit). bump_probe covers
  interpreter, old-Python and failed post-commit rev-parse.
