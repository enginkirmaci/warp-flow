# 15: New-run source model

**Status:** needs-triage
**Category:** enhancement
**Blocked by:** None
**Source:** [`SPEC-new-run.md`](../../../spec/SPEC-new-run.md)

## What to build

Extract and extend the pure creation layer before the page UI uses it:

- Move the slug/title/folder/attachment/spec creation helpers from
  `src/ui/new_run.rs` into a new pure `src/run_create.rs` module, preserving
  the existing `spec.md` protocol, uniqueness, atomic write and failure cleanup
  behavior and moving/keeping the existing unit tests.
- Add a `Source` model for local files and repository Markdown documents.
  Repository documents are discovered deterministically from the repository's
  `README.md` and `docs/**/*.md`, with a title from the first H1 or file stem;
  no fixtures or hidden/ignored folders. Source identity prevents duplicates,
  and copied attachment names are unique for colliding basenames.
- Let a source alone make a New run valid: `ready(request, sources)` is true
  for a non-empty request or any source; source-only title/slug derive from the
  first source (cut at 72, unique folder fallback); its `spec.md` has a real
  heading/brief naming the sources. Every source (local file and repository
  document) is copied into `.scratch/<slug>/attachments/` and listed under
  `## Attachments` with its mime.
- Add the `warpui-kit-picker` dependency at the pinned `kits-v0.2.203` tag in
  `Cargo.toml`/`Cargo.lock` for the page picker (Task 16); no other dependency.
- Keep the current modal UI behavior unchanged in this task by delegating to
  the new pure functions. Existing `new_run_probe` must remain green.

## Acceptance criteria

- [ ] Existing slug/title/spec/attachment/error-cleanup invariants move to
      `run_create.rs` with equivalent tests; no duplication remains in the UI.
- [ ] Repository-document discovery reads only `README.md` and
      `docs/**/*.md`, sorted deterministically, with real titles and no fixture
      data.
- [ ] Source-only creation yields a real title/slug/spec and copies every
      source into `attachments/`; duplicates/colliding basenames are handled.
- [ ] `ready()` is true for prompt or source and false when both are absent.
- [ ] `warpui-kit-picker` is pinned and resolves under `--locked`; the current
      modal probe still passes.

## Verification

- [ ] `cargo test --locked -p warp-flow --lib run_create::`
- [ ] `cargo test --locked -p warp-flow --test new_run_probe`
- [ ] `cargo test --locked -p warp-flow`
- [ ] `cargo build --locked`

## Where it lives

- `src/run_create.rs` (new)
- `src/ui/new_run.rs` — delegate to the pure module, keep UI unchanged
- `Cargo.toml`, `Cargo.lock` — pinned picker dependency

## Dependencies

None. Task 16 builds the page on this layer.

## Estimated scope

Medium — 4 files, extraction + source model + tests.
