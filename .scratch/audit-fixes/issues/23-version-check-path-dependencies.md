# 23: The version check covers path-dependency manifests

**Status:** resolved
**Category:** bug
**Blocked by:** None

## What to build

- `scripts/version.py check` must compare `version.toml` against every
  manifest the writer owns, including path-dependency manifests such as
  `crates/warp-flow-core/Cargo.toml` in a standalone checkout. Today
  `check_errors` only sees `cargo metadata` workspace members, which excludes
  path dependencies that are not workspace members.
- Keep the lock consistency check (`cargo metadata --locked --no-deps`) and
  the app.toml package check; use `manifests()`/`_own_packages()` for the
  version comparison in both nested and standalone checkouts.
- Extend `bump_probe`'s fixture with a path-dependency manifest whose version
  can be drifted, and assert `check` fails on the drift and passes when
  consistent (and that the bump gate refuses to commit a drifted tree).

## Where it lives

- `scripts/version.py` — `check_errors` / manifest discovery
- `crates/warp-flow-core/tests/bump_probe.rs` — fixture and test

## Done when

- [x] In a throwaway standalone checkout with root `1.2.3` and a path
      dependency manifest at `9.9.9`, `python3 scripts/version.py check`
      exits non-zero naming that manifest.
- [x] The same fixture with matching versions passes; `version.py bump` still
      syncs every manifest.
- [x] `cargo test --locked -p warp-flow-core --test bump_probe` passes and
      includes the path-dependency drift case.

## Dependencies

None.

## Estimated scope

Small — 2 files.

## Comments

- 2026-12-19: `check_errors` now compares every writer-owned manifest via
  `_own_packages()` (path dependencies included) before the lock check;
  bump_probe fixture has a path-dependency manifest and drift/check/gate
  refusal tests. bump_probe 13 tests pass.
